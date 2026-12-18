//! Starting the brain, the Python process that talks to the model. The app
//! starts its own, hidden, on a free local port, and stops it when it quits
//! or when the model or key changes. Where the brain comes from:
//!
//! 1. the Freefall folder named in the settings, or a Freefall checkout
//!    above the app's own folder, with its `.venv` (a developer's setup);
//! 2. a Python shipped with the app with the brain already installed in it
//!    ([`Launcher::bundled`]: the Linux AppImage's);
//! 3. otherwise the brain packed inside the app at build time (the Windows
//!    exe): its Python source is unpacked to
//!    `%LOCALAPPDATA%\Freefall\brain\<version>`, and its packages go to
//!    `%LOCALAPPDATA%\Freefall\venv`, installed once with the Python found on
//!    this computer (3.11 or newer).
//!
//! The model's key reaches only that process, in its environment.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::settings::Settings;
use super::text::{Text, fill};
use freefall_client_core::owner;

use super::worker::{Brain, BrainAt};

const PACK_MAGIC: &[u8] = b"FFPK1\n";
/// How long a started brain may take to listen (the first start imports a lot).
const READY_TIMEOUT: Duration = Duration::from_secs(60);
const VERSION_TIMEOUT: Duration = Duration::from_secs(20);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// The files of a brain pack: `src/freefall/...` and `pyproject.toml`.
pub fn unpack_list(pack: &[u8]) -> Result<Vec<(&str, &[u8])>, String> {
    fn line(b: &[u8]) -> Result<(&str, &[u8]), String> {
        let at = b.iter().position(|&c| c == b'\n').ok_or("truncated brain pack")?;
        let text = std::str::from_utf8(&b[..at]).map_err(|_| "bad name in the brain pack")?;
        Ok((text, &b[at + 1..]))
    }
    let mut rest = pack.strip_prefix(PACK_MAGIC).ok_or("not a brain pack")?;
    let mut files = Vec::new();
    while !rest.is_empty() {
        let (name, r) = line(rest)?;
        let (len, r) = line(r)?;
        let len: usize = len.parse().map_err(|_| "bad size in the brain pack")?;
        if r.len() < len {
            return Err("truncated brain pack".into());
        }
        if !safe_name(name) {
            return Err(format!("unexpected file {name:?} in the brain pack"));
        }
        files.push((name, &r[..len]));
        rest = &r[len..];
    }
    Ok(files)
}

/// Only the brain's own files, relative, with plain names.
fn safe_name(name: &str) -> bool {
    let plain = |s: &str| {
        !s.is_empty() && s != "." && s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
    };
    (name == "pyproject.toml" || name.starts_with("src/freefall/")) && name.split('/').all(plain)
}

/// The `dependencies = [...]` of a pyproject.toml, one requirement each
/// (markers included: pip skips what is not for this OS).
pub fn requirements(pyproject: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in pyproject.lines() {
        let l = line.trim();
        if !inside {
            inside = l.starts_with("dependencies") && l.trim_end().ends_with('[');
            continue;
        }
        if l.starts_with(']') {
            break;
        }
        if let Some(start) = l.find('"')
            && !l[..start].contains('#')
            && let Some(len) = l[start + 1..].find('"')
        {
            out.push(l[start + 1..start + 1 + len].to_string());
        }
    }
    out
}

/// FNV-1a, 64 bits: a version stamp for the pack, and a fingerprint of the
/// settings a running brain was started with.
pub fn fnv64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
    })
}

/// `3.12` from a Python's answer to the version probe.
pub fn parse_version(out: &str) -> Option<(u32, u32)> {
    let (a, b) = out.trim().split_once('.')?;
    Some((a.parse().ok()?, b.trim().parse().ok()?))
}

/// Which Python to install with, best first: the versions every pinned
/// package has wheels for, then newer ones. None: too old.
pub fn python_rank(v: (u32, u32)) -> Option<u32> {
    match v {
        (3, 13) => Some(0),
        (3, 12) => Some(1),
        (3, 14) => Some(2),
        (3, 11) => Some(3),
        (3, m) if m > 14 => Some(4 + m),
        _ => None,
    }
}

/// Why a brain stopped, from the end of its log.
pub fn explain(t: &Text, log: &str, venv: &Path) -> String {
    let last = |pred: &dyn Fn(&str) -> bool| {
        log.lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty() && pred(l))
            .map(|l| l.chars().take(200).collect::<String>())
    };
    if let Some(l) = last(&|l| l.contains("No module named")) {
        return fill(t.brain_incomplete, &[&l, &venv.display().to_string()]);
    }
    if log.contains("already in use") || log.contains("10048") {
        return t.port_busy.into();
    }
    if log.contains("requires a different Python") || log.contains("SyntaxError") {
        return t.need_python.into();
    }
    fill(t.brain_stopped, &[&last(&|_| true).unwrap_or_default()])
}

fn venv_python(venv: &Path) -> PathBuf {
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    }
}

/// A Freefall checkout: the brain's source and a `.venv` that runs it.
fn checkout(dir: &Path) -> bool {
    dir.join("src/freefall/cli.py").is_file()
        && fs::read_to_string(dir.join("pyproject.toml")).is_ok_and(|t| t.contains("name = \"freefall\""))
}

fn hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Wait for `child`, giving up when `cancel` is set or time runs out.
fn wait(child: &mut Child, timeout: Duration, cancel: &AtomicBool) -> Result<ExitStatus, &'static str> {
    let end = Instant::now() + timeout;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Ok(status);
        }
        if cancel.load(Ordering::SeqCst) || Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if cancel.load(Ordering::SeqCst) {
                "cancelled"
            } else {
                "timed out"
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The last lines of a log file, at most `max` bytes.
fn tail(path: &Path, max: u64) -> String {
    let Ok(mut f) = File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(max)));
    let mut bytes = Vec::new();
    let _ = f.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// How to run the brain: the interpreter, where, and where its source is.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub python: PathBuf,
    pub cwd: PathBuf,
    /// None: the brain is installed in `python` itself, which then runs
    /// isolated (`-I`: no PYTHON* variables, no user site, nothing from the
    /// working folder).
    pub source: Option<PathBuf>,
}

struct Running {
    child: Child,
    url: String,
    /// The owner token this app gave it (`FREEFALL_OWNER_TOKEN`).
    owner_token: String,
    fingerprint: u64,
}

impl Running {
    fn at(&self, generation: u64) -> BrainAt {
        BrainAt {
            url: self.url.clone(),
            owner_token: Some(self.owner_token.clone()),
            generation,
        }
    }
}

/// Reads a key by its environment variable's name (the app's saved keys).
pub type Keys = Box<dyn Fn(&str) -> Option<String> + Send>;

pub struct Launcher {
    pub text: &'static Text,
    /// The key saved for an environment variable name.
    pub key: Keys,
    /// The brain packed into the app; empty when there is none.
    pub pack: &'static [u8],
    /// The app's own folder (a checkout above it is used first).
    pub exe_dir: PathBuf,
    /// `%LOCALAPPDATA%\Freefall`: the unpacked brain, its venv, its logs.
    pub data: PathBuf,
    /// Does a brain answer at this URL?
    pub probe: fn(&str) -> bool,
    /// A Python shipped with the app, the brain and its packages installed
    /// in it: used before the pack, with nothing to install.
    pub bundled: Option<PathBuf>,
    running: Option<Running>,
    generation: u64,
}

impl Launcher {
    pub fn new(
        text: &'static Text,
        key: Keys,
        pack: &'static [u8],
        exe_dir: PathBuf,
        data: PathBuf,
        probe: fn(&str) -> bool,
    ) -> Launcher {
        Launcher {
            text,
            key,
            pack,
            exe_dir,
            data,
            probe,
            bundled: None,
            running: None,
            generation: 0,
        }
    }

    pub fn log_path(&self) -> PathBuf {
        self.data.join("brain.log")
    }

    fn stop(&mut self) {
        if let Some(mut r) = self.running.take() {
            // Closing its stdin ends a brain started with FREEFALL_EXIT_WITH_APP,
            // even past the venv's launcher process that kill() ends.
            drop(r.child.stdin.take());
            let _ = r.child.kill();
            let _ = r.child.wait();
        }
    }

    /// Where the brain is, installing the packed one when needed.
    pub fn locate(&self, s: &Settings, status: &mut dyn FnMut(&str), cancel: &AtomicBool) -> Result<Run, String> {
        let t = self.text;
        let folder = s.brain_folder.trim();
        if !folder.is_empty() {
            let dir = PathBuf::from(folder);
            let python = venv_python(&dir.join(".venv"));
            if !python.is_file() || !checkout(&dir) {
                return Err(fill(t.folder_no_venv, &[folder]));
            }
            return Ok(Run {
                python,
                cwd: dir.clone(),
                source: Some(dir.join("src")),
            });
        }
        if let Some(dir) = self
            .exe_dir
            .ancestors()
            .find(|d| checkout(d) && venv_python(&d.join(".venv")).is_file())
        {
            return Ok(Run {
                python: venv_python(&dir.join(".venv")),
                cwd: dir.into(),
                source: Some(dir.join("src")),
            });
        }
        if let Some(python) = self.bundled.as_ref().filter(|p| p.is_file()) {
            return Ok(Run {
                python: python.clone(),
                cwd: self.data.clone(),
                source: None,
            });
        }
        if self.pack.is_empty() {
            return Err(t.no_brain.into());
        }
        self.install(status, cancel)
    }

    fn install(&self, status: &mut dyn FnMut(&str), cancel: &AtomicBool) -> Result<Run, String> {
        let t = self.text;
        let io = |e: std::io::Error| fill(t.install_failed, &[&e.to_string(), &self.data.display().to_string()]);
        let files = unpack_list(self.pack)?;
        let version = format!("{:016x}", fnv64(self.pack));
        let brains = self.data.join("brain");
        let root = brains.join(&version);
        if !root.join("src/freefall/cli.py").is_file() {
            let part = brains.join(format!("{version}.part"));
            let _ = fs::remove_dir_all(&part);
            for (name, bytes) in &files {
                let path = part.join(name);
                fs::create_dir_all(path.parent().unwrap_or(&part)).map_err(io)?;
                fs::write(&path, bytes).map_err(io)?;
            }
            fs::rename(&part, &root).map_err(io)?;
            // Older brains this app unpacked before.
            for old in fs::read_dir(&brains).into_iter().flatten().flatten() {
                if old.file_name() != version.as_str() {
                    let _ = fs::remove_dir_all(old.path());
                }
            }
        }
        let pyproject = files
            .iter()
            .find(|(n, _)| *n == "pyproject.toml")
            .map(|(_, b)| String::from_utf8_lossy(b));
        let reqs: String = requirements(&pyproject.unwrap_or_default())
            .iter()
            .map(|r| format!("{r}\n"))
            .collect();
        let venv = self.data.join("venv");
        let python = venv_python(&venv);
        let marker = venv.join("freefall-requirements.txt");
        let run = Run {
            python: python.clone(),
            cwd: self.data.clone(),
            source: Some(root.join("src")),
        };
        if python.is_file() && fs::read_to_string(&marker).is_ok_and(|m| m == reqs) {
            return Ok(run);
        }
        status(t.installing_brain);
        let log_path = self.data.join("install.log");
        let log = File::create(&log_path).map_err(io)?;
        let failed = |why: &str| fill(t.install_failed, &[why, &log_path.display().to_string()]);
        let step = |cmd: &mut Command, timeout: Duration| -> Result<(), String> {
            let out = log.try_clone().map_err(io)?;
            let err = log.try_clone().map_err(io)?;
            let mut child = hidden(cmd.stdin(Stdio::null()).stdout(out).stderr(err))
                .spawn()
                .map_err(|e| failed(&e.to_string()))?;
            match wait(&mut child, timeout, cancel) {
                Ok(s) if s.success() => Ok(()),
                Ok(_) => Err(failed(
                    tail(&log_path, 4000)
                        .lines()
                        .rev()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .unwrap_or("?"),
                )),
                Err(why) => Err(failed(why)),
            }
        };
        if !python.is_file() {
            let base = find_python(cancel).ok_or(t.no_python)?;
            let _ = fs::remove_dir_all(&venv);
            let mut cmd = Command::new(&base[0]);
            step(
                cmd.args(&base[1..]).arg("-m").arg("venv").arg(&venv),
                Duration::from_secs(180),
            )?;
        }
        let list = root.join("requirements.txt");
        fs::write(&list, &reqs).map_err(io)?;
        let mut pip = Command::new(&python);
        pip.args([
            "-m",
            "pip",
            "install",
            "--disable-pip-version-check",
            "--no-input",
            "--prefer-binary",
            "-r",
        ])
        .arg(&list);
        step(&mut pip, INSTALL_TIMEOUT)?;
        fs::write(&marker, &reqs).map_err(io)?;
        Ok(run)
    }

    fn spawn(
        &mut self,
        run: &Run,
        s: &Settings,
        env: &[(String, String)],
        stt: Option<&str>,
        fingerprint: u64,
    ) -> Result<(), String> {
        let t = self.text;
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
            .map_err(|e| fill(t.brain_stopped, &[&e.to_string()]))?;
        fs::create_dir_all(&self.data).map_err(|e| fill(t.brain_stopped, &[&e.to_string()]))?;
        let log = File::create(self.log_path()).map_err(|e| fill(t.brain_stopped, &[&e.to_string()]))?;
        let err = log.try_clone().map_err(|e| fill(t.brain_stopped, &[&e.to_string()]))?;
        let mut cmd = Command::new(&run.python);
        match &run.source {
            Some(source) => {
                cmd.env("PYTHONPATH", source)
                    .env("PYTHONUNBUFFERED", "1")
                    .env("PYTHONUTF8", "1");
            }
            // Installed in this Python: isolated, the same in flags.
            None => {
                cmd.args(["-I", "-u", "-X", "utf8"]);
            }
        }
        cmd.args(["-m", "freefall.cli", "serve", "--host", "127.0.0.1", "--port"])
            .arg(port.to_string())
            .arg("--provider")
            .arg(s.spec())
            .current_dir(&run.cwd)
            .stdin(Stdio::piped())
            .stdout(log)
            .stderr(err)
            .env("FREEFALL_EXIT_WITH_APP", "1");
        if let Some(stt) = stt {
            cmd.arg("--stt").arg(stt);
        }
        // It keeps this app's environment, so a key the user exported for
        // something else must not send anything by itself (public #1250):
        // the safety check and speech-to-text use a hosted service only when
        // named, as the voice is above.
        cmd.arg("--only-named-hosted");
        // The names (never the values) of the keys it got: the app started it.
        let mut names: Vec<&str> = env
            .iter()
            .map(|(k, _)| k.as_str())
            .filter(|k| k.ends_with("_API_KEY"))
            .collect();
        names.sort_unstable();
        cmd.env("FREEFALL_APP_KEYS", names.join(","));
        for (k, v) in env {
            cmd.env(k, v);
        }
        // A fresh token per brain: only this app's sessions can prove it, so
        // only they get Drive and may answer confirmations themselves.
        let owner_token = owner::random_hex().map_err(|e| fill(t.brain_stopped, &[&e]))?;
        cmd.env(owner::TOKEN_ENV, &owner_token);
        let child = hidden(&mut cmd)
            .spawn()
            .map_err(|e| fill(t.brain_stopped, &[&e.to_string()]))?;
        let url = format!("ws://127.0.0.1:{port}/v1/session");
        self.running = Some(Running {
            child,
            url,
            owner_token,
            fingerprint,
        });
        Ok(())
    }
}

/// The best Python 3.11+ on this computer, as the command that runs it.
fn find_python(cancel: &AtomicBool) -> Option<Vec<OsString>> {
    let mut candidates: Vec<Vec<OsString>> = Vec::new();
    if cfg!(windows) {
        for v in ["-3.13", "-3.12", "-3.14", "-3.11", "-3"] {
            candidates.push(vec!["py".into(), v.into()]);
        }
        for var in ["LOCALAPPDATA", "ProgramFiles"] {
            let Some(base) = std::env::var_os(var) else { continue };
            let base = PathBuf::from(base);
            let dirs = [base.join("Programs").join("Python"), base.clone()];
            for dir in dirs.iter().filter_map(|d| fs::read_dir(d).ok()).flatten().flatten() {
                if dir.file_name().to_string_lossy().starts_with("Python3") {
                    candidates.push(vec![dir.path().join("python.exe").into()]);
                }
            }
        }
    }
    let exe = if cfg!(windows) { "python.exe" } else { "python3" };
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        // The Microsoft Store's stand-in only opens the Store.
        if dir.join(exe).is_file() && !dir.to_string_lossy().to_lowercase().contains("windowsapps") {
            candidates.push(vec![dir.join(exe).into()]);
        }
    }
    let mut best: Option<(u32, Vec<OsString>)> = None;
    for c in candidates {
        if cancel.load(Ordering::SeqCst) {
            return None;
        }
        let mut cmd = Command::new(&c[0]);
        cmd.args(&c[1..])
            .args(["-c", "import sys; print('%d.%d' % sys.version_info[:2])"]);
        let Ok(mut child) = hidden(cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())).spawn()
        else {
            continue;
        };
        if !wait(&mut child, VERSION_TIMEOUT, cancel).is_ok_and(|s| s.success()) {
            continue;
        }
        let mut out = String::new();
        let _ = child.stdout.take().map(|mut o| o.read_to_string(&mut out));
        if let Some(rank) = parse_version(&out).and_then(python_rank)
            && best.as_ref().is_none_or(|(b, _)| rank < *b)
        {
            best = Some((rank, c));
        }
    }
    best.map(|(_, c)| c)
}

impl Brain for Launcher {
    fn ensure(&mut self, s: &Settings, status: &mut dyn FnMut(&str), cancel: &AtomicBool) -> Result<BrainAt, String> {
        let t = self.text;
        let url = s.brain_url.trim();
        if !url.is_empty() {
            // Started by someone else: no token, so that brain's own settings
            // decide about Drive.
            return Ok(BrainAt {
                url: url.to_string(),
                owner_token: None,
                generation: 0,
            });
        }
        let v = s.vendor();
        let read: &dyn Fn(&str) -> Option<String> = &*self.key;
        let key = v.key_env.and_then(read).filter(|k| !k.trim().is_empty());
        // An OpenAI-compatible server on this computer may need no key.
        if v.key_env.is_some() && key.is_none() && !v.endpoint {
            return Err(fill(t.no_key, &[t.vendor_name(v)]));
        }
        let env = s.brain_env(read);
        let stt = s.voice_for(read).map(|v| v.stt);
        let fingerprint = fnv64(format!("{}\n{env:?}\n{}\n{stt:?}", s.spec(), s.brain_folder).as_bytes());
        if let Some(r) = self.running.as_mut()
            && r.fingerprint == fingerprint
            && matches!(r.child.try_wait(), Ok(None))
        {
            return Ok(r.at(self.generation));
        }
        self.stop();
        let run = self.locate(s, status, cancel)?;
        status(t.starting_brain);
        self.spawn(&run, s, &env, stt, fingerprint)?;
        self.generation += 1;
        let end = Instant::now() + READY_TIMEOUT;
        loop {
            let Some(r) = self.running.as_mut() else {
                return Err(t.cancelled.into());
            };
            if let Ok(Some(_)) = r.child.try_wait() {
                self.running = None;
                std::thread::sleep(Duration::from_millis(100)); // the last lines reach the log
                return Err(explain(t, &tail(&self.log_path(), 8000), &self.data.join("venv")));
            }
            if (self.probe)(&r.url) {
                return Ok(r.at(self.generation));
            }
            if cancel.load(Ordering::SeqCst) {
                self.stop();
                return Err(t.cancelled.into());
            }
            if Instant::now() > end {
                self.stop();
                let secs = READY_TIMEOUT.as_secs().to_string();
                return Err(fill(t.brain_slow, &[&secs, &self.log_path().display().to_string()]));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn shutdown(&mut self) {
        self.stop();
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{EN, PT};

    fn pack(files: &[(&str, &str)]) -> Vec<u8> {
        let mut p = PACK_MAGIC.to_vec();
        for (name, body) in files {
            p.extend_from_slice(format!("{name}\n{}\n{body}", body.len()).as_bytes());
        }
        p
    }

    #[test]
    fn packs_hold_only_the_brain() {
        let p = pack(&[("src/freefall/cli.py", "print(1)\n"), ("pyproject.toml", "x")]);
        assert_eq!(
            unpack_list(&p).unwrap(),
            vec![
                ("src/freefall/cli.py", &b"print(1)\n"[..]),
                ("pyproject.toml", &b"x"[..])
            ]
        );
        for bad in [
            "../evil.py",
            "src/freefall/../../x",
            "/etc/passwd",
            "src/other/x.py",
            "src/freefall/a b.py",
            "src/freefall//x",
        ] {
            assert!(unpack_list(&pack(&[(bad, "")])).is_err(), "{bad}");
        }
        let mut cut = pack(&[("pyproject.toml", "abcdef")]);
        cut.truncate(cut.len() - 2);
        assert!(unpack_list(&cut).is_err());
        assert!(unpack_list(b"nope").is_err());
        assert_eq!(unpack_list(PACK_MAGIC).unwrap(), vec![]);
    }

    #[test]
    fn requirements_come_from_the_pinned_list() {
        let toml = "[project]\nname = \"freefall\"\ndependencies = [\n  # why\n  \"mcp==1.30.0\",\n  \"pyobjc-core==13.1; sys_platform == 'darwin'\",\n\n  \"httpx==0.29.0\",\n]\n\n[project.optional-dependencies]\nvoice = [\"sounddevice==0.5.6\"]\n";
        assert_eq!(
            requirements(toml),
            vec![
                "mcp==1.30.0",
                "pyobjc-core==13.1; sys_platform == 'darwin'",
                "httpx==0.29.0"
            ]
        );
        // The real list: every pin is exact.
        let real = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../pyproject.toml")).unwrap();
        let reqs = requirements(&real);
        assert!(reqs.len() > 20 && reqs.iter().all(|r| r.contains("==")), "{reqs:?}");
        assert!(reqs.iter().any(|r| r.starts_with("websockets==")));
    }

    #[test]
    fn versions_and_reasons() {
        assert_eq!(parse_version("3.12\r\n"), Some((3, 12)));
        assert_eq!(parse_version("Python"), None);
        assert_eq!(
            [(3, 10), (3, 11), (3, 12), (3, 13), (3, 14), (3, 15)].map(python_rank),
            [None, Some(3), Some(1), Some(0), Some(2), Some(19)]
        );
        let venv = Path::new("C:/data/venv");
        assert_eq!(
            explain(&EN, "Traceback\nModuleNotFoundError: No module named 'httpx'\n", venv),
            fill(
                EN.brain_incomplete,
                &["ModuleNotFoundError: No module named 'httpx'", "C:/data/venv"]
            )
        );
        assert_eq!(
            explain(&PT, "OSError: [WinError 10048] address already in use", venv),
            PT.port_busy
        );
        assert_eq!(
            explain(&PT, "error: boom\n\n", venv),
            fill(PT.brain_stopped, &["error: boom"])
        );
        assert_ne!(fnv64(b"a"), fnv64(b"b"));
    }

    fn launcher(exe_dir: PathBuf, data: PathBuf, pack: &'static [u8]) -> Launcher {
        Launcher::new(&EN, Box::new(|_| None), pack, exe_dir, data, |_| false)
    }

    #[test]
    fn keys_and_folders_are_checked_before_anything_starts() {
        let tmp = std::env::temp_dir().join(format!("freefall-brain-test-{}", std::process::id()));
        let mut l = launcher(tmp.join("app"), tmp.join("data"), b"");
        let cancel = AtomicBool::new(false);
        let s = Settings::default(); // Gemini, no key saved
        assert_eq!(
            l.ensure(&s, &mut |_| {}, &cancel),
            Err(fill(EN.no_key, &["Google Gemini"]))
        );
        let ollama = Settings {
            vendor: "ollama".into(),
            ..Settings::default()
        };
        assert_eq!(l.ensure(&ollama, &mut |_| {}, &cancel), Err(EN.no_brain.into()));
        let folder = Settings {
            vendor: "ollama".into(),
            brain_folder: tmp.display().to_string(),
            ..Settings::default()
        };
        assert_eq!(
            l.ensure(&folder, &mut |_| {}, &cancel),
            Err(fill(EN.folder_no_venv, &[&tmp.display().to_string()]))
        );
        let external = Settings {
            brain_url: "ws://127.0.0.1:9/v1/session".into(),
            ..Settings::default()
        };
        let at = BrainAt {
            url: "ws://127.0.0.1:9/v1/session".into(),
            owner_token: None,
            generation: 0,
        };
        assert_eq!(l.ensure(&external, &mut |_| {}, &cancel), Ok(at));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_bundled_python_runs_the_brain_installed_in_it() {
        let tmp = std::env::temp_dir().join(format!("freefall-brain-bundled-{}", std::process::id()));
        let python = tmp.join("python/bin/python3");
        fs::create_dir_all(python.parent().unwrap()).unwrap();
        fs::write(&python, "").unwrap();
        let mut l = launcher(tmp.join("app"), tmp.join("data"), b"");
        let ollama = Settings {
            vendor: "ollama".into(),
            ..Settings::default()
        };
        let cancel = AtomicBool::new(false);
        // Not shipped: nothing to run.
        assert_eq!(l.locate(&ollama, &mut |_| {}, &cancel), Err(EN.no_brain.into()));
        l.bundled = Some(tmp.join("python/bin/missing"));
        assert_eq!(l.locate(&ollama, &mut |_| {}, &cancel), Err(EN.no_brain.into()));
        // Shipped: used as is, isolated, nothing installed.
        l.bundled = Some(python.clone());
        assert_eq!(
            l.locate(&ollama, &mut |_| {}, &cancel),
            Ok(Run {
                python,
                cwd: tmp.join("data"),
                source: None,
            })
        );
        // A folder named in the settings still comes first.
        let folder = Settings {
            brain_folder: tmp.display().to_string(),
            ..ollama
        };
        assert_eq!(
            l.locate(&folder, &mut |_| {}, &cancel),
            Err(fill(EN.folder_no_venv, &[&tmp.display().to_string()]))
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    /// The checkout's `.venv` Python as if it were shipped with the app: it
    /// has the brain installed, so it runs isolated (`-I`), from no checkout.
    #[test]
    fn starts_a_bundled_brain_isolated() {
        let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
        let python = venv_python(&root.join(".venv"));
        if !python.is_file() {
            eprintln!("no .venv in the checkout: skipped");
            return;
        }
        let data = std::env::temp_dir().join(format!("freefall-brain-iso-{}", std::process::id()));
        let mut l = launcher(data.join("app"), data.clone(), b"");
        l.bundled = Some(python);
        l.probe = |url| freefall_client_core::transport::WsTransport::connect(url, Duration::from_millis(300)).is_ok();
        let demo = Settings {
            vendor: "demo".into(),
            ..Settings::default()
        };
        let cancel = AtomicBool::new(false);
        let at = l.ensure(&demo, &mut |_| {}, &cancel);
        let log = fs::read_to_string(l.log_path()).unwrap_or_default();
        let at = at.unwrap_or_else(|e| panic!("{e}\n{log}"));
        assert!(at.url.starts_with("ws://127.0.0.1:"), "{}", at.url);
        assert!(log.contains("brain listening on"), "{log}");
        l.shutdown();
        assert!(!(l.probe)(&at.url), "the brain outlived shutdown");
        let _ = fs::remove_dir_all(&data);
    }

    /// The real brain from this checkout's `.venv`, when there is one: the
    /// launcher finds it above the app's folder, starts it, and stops it.
    #[test]
    fn starts_and_stops_the_brain_of_a_checkout() {
        let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
        if !venv_python(&root.join(".venv")).is_file() {
            eprintln!("no .venv in the checkout: skipped");
            return;
        }
        let data = std::env::temp_dir().join(format!("freefall-brain-run-{}", std::process::id()));
        let mut l = launcher(root.join("clients/target"), data.clone(), b"");
        l.probe = |url| freefall_client_core::transport::WsTransport::connect(url, Duration::from_millis(300)).is_ok();
        let demo = Settings {
            vendor: "demo".into(),
            ..Settings::default()
        };
        let mut said = Vec::new();
        let cancel = AtomicBool::new(false);
        let at = l.ensure(&demo, &mut |m| said.push(m.to_string()), &cancel).unwrap();
        let url = at.url.clone();
        assert!(url.starts_with("ws://127.0.0.1:") && at.generation == 1, "{url}");
        let token = at.owner_token.clone().unwrap_or_default();
        assert!(
            token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()),
            "{token}"
        );
        assert_eq!(said, vec![EN.starting_brain]);
        // Same settings: the same brain.
        assert_eq!(l.ensure(&demo, &mut |_| {}, &cancel).unwrap(), at);
        let log = fs::read_to_string(l.log_path()).unwrap();
        assert!(log.contains("brain listening on"), "{log}");
        l.shutdown();
        assert!(!(l.probe)(&url), "the brain outlived shutdown");
        let _ = fs::remove_dir_all(&data);
    }
}
