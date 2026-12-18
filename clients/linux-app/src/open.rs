//! `open "name"` on Linux: which installed app, website or folder a name
//! means, and opening it. The rules shared with the Windows app are in
//! [`freefall_app_core::names`]; the apps are the desktop's application
//! entries ([`crate::desktop`]).
//!
//! In this order: a web address (`https://…`), a folder's path (`/…`,
//! `~/…`), an app by one of its exact names (its name in the user's
//! language or in English, what it is: "Text Editor", "Navegador web"), a
//! website by its name (`youtube.com`), the settings app, the file manager,
//! the terminal or the browser, a folder every user has (Downloads,
//! Documentos, Área de Trabalho…), a well-known website (YouTube, Gmail…),
//! then an app whose name has the words. Nothing else opens: no files, no
//! programs by path, no other kinds of address.

use freefall_app_core::names::{
    App, Known, NOT_FOUND, best_match, domain, fold, known_folder, known_site, same_name, site, with_aliases,
};
use freefall_client_core::backend::Opened;

const BAD_ADDRESS: &str = "bad_command: open takes web addresses (http, https) only";

/// An app from a desktop entry, where its file is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxApp {
    /// The desktop file id (`org.gnome.Nautilus.desktop`).
    pub id: String,
    /// The file's absolute path: what opens it.
    pub path: String,
    pub name: String,
    pub other_names: Vec<String>,
}

/// What the resolver may ask of the computer.
pub trait Env {
    /// The desktop's apps, a file id once.
    fn apps(&mut self) -> Vec<LinuxApp>;
    fn is_dir(&self, path: &str) -> bool;
    fn home(&self) -> String;
    /// A user directory from `user-dirs.dirs` (`DOWNLOAD`, `DOCUMENTS`…).
    fn user_dir(&self, name: &str) -> Option<String>;
    /// The desktop file id that opens a MIME type (`inode/directory`), or
    /// the default browser for `x-scheme-handler/https`.
    fn default_app(&self, mime: &str) -> Option<String>;
}

/// Names that mean the same app, in English and Portuguese, folded. Most
/// are what the app is (its GenericName), which every desktop's own app
/// has: "Text Editor" is gedit, GNOME Text Editor, Kate or Mousepad.
const ALIASES: &[&[&str]] = &[
    &[
        "notepad",
        "bloco de notas",
        "text editor",
        "editor de texto",
        "editor de textos",
    ],
    &["calculator", "calculadora"],
    &[
        "settings",
        "system settings",
        "configuracoes",
        "configuracao",
        "configuracoes do sistema",
        "ajustes",
        "definicoes",
        "control panel",
        "painel de controle",
        "painel de controlo",
    ],
    &[
        "file manager",
        "files",
        "arquivos",
        "ficheiros",
        "gerenciador de arquivos",
        "gestor de ficheiros",
        "file explorer",
        "explorer",
        "explorador de arquivos",
        "explorador",
    ],
    &[
        "terminal",
        "terminal emulator",
        "emulador de terminal",
        "console",
        "command prompt",
        "cmd",
        "prompt de comando",
        "linha de comandos",
    ],
    &[
        "task manager",
        "gerenciador de tarefas",
        "gestor de tarefas",
        "system monitor",
        "monitor do sistema",
    ],
    &[
        "web browser",
        "browser",
        "navegador",
        "navegador web",
        "navegador de internet",
    ],
    &["image viewer", "visualizador de imagens", "photos", "fotos"],
    &["calendar", "calendario"],
    &[
        "software",
        "app store",
        "loja de aplicativos",
        "central de programas",
        "store",
        "loja",
    ],
    &[
        "screenshot",
        "captura de tela",
        "snipping tool",
        "ferramenta de captura",
    ],
    &["visual studio code", "vscode", "vs code"],
    &["whatsapp", "zap", "zapzap", "whats"],
    &["chrome", "google chrome"],
    &["firefox", "mozilla firefox"],
    &["edge", "microsoft edge"],
    &["word", "microsoft word", "libreoffice writer", "writer"],
    &["excel", "microsoft excel", "libreoffice calc", "planilha"],
    &[
        "powerpoint",
        "microsoft powerpoint",
        "power point",
        "libreoffice impress",
        "impress",
    ],
];

/// Settings apps of the desktops, by their file ids.
const SETTINGS_APPS: &[&str] = &[
    "org.gnome.Settings.desktop",
    "gnome-control-center.desktop",
    "systemsettings.desktop",
    "kdesystemsettings.desktop",
    "xfce-settings-manager.desktop",
    "cinnamon-settings.desktop",
    "mate-control-center.desktop",
    "budgie-control-center.desktop",
    "lxqt-config.desktop",
];

const TERMINAL_APPS: &[&str] = &[
    "org.gnome.Console.desktop",
    "org.gnome.Terminal.desktop",
    "org.kde.konsole.desktop",
    "xfce4-terminal.desktop",
    "org.gnome.Ptyxis.desktop",
    "com.mitchellh.ghostty.desktop",
    "org.wezfurlong.wezterm.desktop",
    "kitty.desktop",
    "Alacritty.desktop",
    "mate-terminal.desktop",
    "lxterminal.desktop",
    "qterminal.desktop",
    "terminator.desktop",
    "tilix.desktop",
    "xterm.desktop",
];

/// What `name` stands for, or `open_not_found`.
pub fn resolve(name: &str, env: &mut dyn Env) -> Result<Opened, String> {
    let name = name.trim().trim_matches(['"', '\'']).trim();
    if name.is_empty() {
        return Err(NOT_FOUND.into());
    }
    if let Some(r) = address(name) {
        return r;
    }
    if let Some(r) = folder_path(name, env) {
        return r;
    }
    let query = fold(name.strip_suffix(".desktop").unwrap_or(name));
    let wanted = with_aliases(&query, ALIASES);
    let apps = env.apps();
    // Its own name first (Text Editor is gedit), then the other names
    // (English, what it is, its keywords). Before the website test:
    // `Paint.NET` is an app when it is installed.
    let main: Vec<App> = apps.iter().map(|a| app(a, &a.name)).collect();
    let other: Vec<App> = apps
        .iter()
        .flat_map(|a| a.other_names.iter().map(move |n| app(a, n)))
        .collect();
    for list in [&main, &other] {
        if let Some(a) = list.iter().find(|a| wanted.iter().any(|w| same_name(w, &a.name))) {
            return Ok(opened(a, &apps));
        }
    }
    // A desktop file id (`code.desktop`) names an app, never a website.
    let is_id = name.to_ascii_lowercase().ends_with(".desktop");
    if is_id && let Some(a) = apps.iter().find(|a| a.id.eq_ignore_ascii_case(name)) {
        return Ok(Opened {
            kind: "app",
            target: a.path.clone(),
            label: a.name.clone(),
        });
    }
    if !is_id && let Some(url) = domain(name) {
        return Ok(site(url));
    }
    if query.is_empty() {
        return Err(NOT_FOUND.into());
    }
    if let Some(o) = builtin(&wanted, &apps, env) {
        return Ok(o);
    }
    if let Some(k) = known_folder(&query)
        && let Some(target) = known(k, env)
    {
        return Ok(Opened {
            kind: "folder",
            target,
            label: k.label().into(),
        });
    }
    if let Some(url) = known_site(&query) {
        return Ok(site(url.into()));
    }
    for list in [&main, &other] {
        if let Some(a) = best_match(list, &wanted) {
            return Ok(opened(a, &apps));
        }
    }
    Err(NOT_FOUND.into())
}

/// One of an app's names, opened by its file.
fn app(a: &LinuxApp, name: &str) -> App {
    App {
        name: name.to_string(),
        launch: a.path.clone(),
    }
}

/// An app to open, under its own name.
fn opened(a: &App, apps: &[LinuxApp]) -> Opened {
    let label = apps
        .iter()
        .find(|x| x.path == a.launch)
        .map(|x| x.name.clone())
        .unwrap_or_else(|| a.name.clone());
    Opened {
        kind: "app",
        target: a.launch.clone(),
        label,
    }
}

/// A full address: http and https open in the browser; any other kind is
/// refused. None: not an address.
fn address(s: &str) -> Option<Result<Opened, String>> {
    let lower = s.to_ascii_lowercase();
    let (scheme, rest) = lower.split_once(':')?;
    // `localhost:8080` is a host with a port and "Minecraft: Java Edition"
    // a name, not addresses.
    let is_scheme = scheme.len() > 1
        && scheme.starts_with(|c: char| c.is_ascii_lowercase())
        && scheme
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '-' | '.'))
        && !rest.starts_with(|c: char| c.is_ascii_digit() || c.is_whitespace());
    if !is_scheme {
        return None;
    }
    let clean = !s
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | '`' | '\\' | '^'));
    Some(match scheme {
        "http" | "https" => {
            let host = rest.trim_start_matches('/').split(['/', '?', '#']).next().unwrap_or("");
            if clean && rest.starts_with("//") && !host.is_empty() {
                Ok(site(s.to_string()))
            } else {
                Err(BAD_ADDRESS.into())
            }
        }
        _ => Err(BAD_ADDRESS.into()),
    })
}

/// A folder by its path (`/home/ana/Projetos`, `~/Downloads`). Only folders
/// open: a file's path is not found. None: not a path.
fn folder_path(s: &str, env: &dyn Env) -> Option<Result<Opened, String>> {
    let path = if s == "~" {
        env.home()
    } else if let Some(rest) = s.strip_prefix("~/") {
        format!("{}/{rest}", env.home().trim_end_matches('/'))
    } else if s.starts_with('/') {
        s.to_string()
    } else {
        return None;
    };
    let trimmed = path.trim_end_matches('/');
    let path = if trimmed.is_empty() { "/" } else { trimmed };
    if path.split('/').any(|part| part == "..") || !env.is_dir(path) {
        return Some(Err(NOT_FOUND.into()));
    }
    let label = match path.rsplit('/').next() {
        Some(last) if !last.is_empty() => last.to_string(),
        _ => "/".to_string(),
    };
    Some(Ok(Opened {
        kind: "folder",
        target: path.to_string(),
        label,
    }))
}

/// A known folder's path; the computer and the trash by their addresses.
fn known(k: Known, env: &dyn Env) -> Option<String> {
    let dir = |name: &str| env.user_dir(name).filter(|p| env.is_dir(p));
    match k {
        Known::Downloads => dir("DOWNLOAD"),
        Known::Documents => dir("DOCUMENTS"),
        Known::Desktop => dir("DESKTOP"),
        Known::Pictures => dir("PICTURES"),
        Known::Music => dir("MUSIC"),
        Known::Videos => dir("VIDEOS"),
        Known::Profile => Some(env.home()).filter(|h| env.is_dir(h)),
        Known::ThisPc => Some("/".into()),
        Known::RecycleBin => Some("trash:///".into()),
    }
}

/// Parts of the desktop found the same way whatever they are called:
/// its settings app, its file manager, a terminal, the browser.
fn builtin(wanted: &[String], apps: &[LinuxApp], env: &dyn Env) -> Option<Opened> {
    let is = |name: &str| wanted.iter().any(|w| w == name);
    let by_id = |id: &str| apps.iter().find(|a| a.id == id);
    let found = if is("settings") {
        SETTINGS_APPS.iter().find_map(|id| by_id(id))
    } else if is("file manager") {
        env.default_app("inode/directory").and_then(|id| by_id(&id))
    } else if is("terminal") {
        TERMINAL_APPS.iter().find_map(|id| by_id(id))
    } else if is("web browser") {
        env.default_app("x-scheme-handler/https").and_then(|id| by_id(&id))
    } else {
        None
    }?;
    Some(Opened {
        kind: "app",
        target: found.path.clone(),
        label: found.name.clone(),
    })
}

/// The real computer: the desktop's entries, its folders and defaults.
#[cfg(unix)]
pub mod real {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use freefall_client_core::backend::{Opened, Opener};

    use super::{Env, LinuxApp};
    use crate::{desktop, xdg};

    /// The apps are read again at most this often.
    const KEEP_APPS: Duration = Duration::from_secs(60);
    const MAX_APPS: usize = 3000;
    /// A launcher that exits within this long says whether it worked;
    /// one still running by then has started the app.
    const LAUNCH_WAIT: Duration = Duration::from_secs(4);

    static APPS: Mutex<Option<(Instant, Vec<LinuxApp>)>> = Mutex::new(None);

    fn env(k: &str) -> Option<String> {
        std::env::var(k).ok()
    }

    /// Every app the desktop lists, a file id once (the first folder wins).
    fn read_apps() -> Vec<LinuxApp> {
        let locale = xdg::locale(&env);
        let current = env("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let mut seen: HashMap<String, ()> = HashMap::new();
        let mut out = Vec::new();
        for dir in xdg::application_dirs(&env) {
            let mut files = Vec::new();
            walk(&dir, &dir, &mut files, 0);
            files.sort();
            for (rel, path) in files {
                let id = desktop::file_id(&rel);
                if seen.insert(id.clone(), ()).is_some() {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                if let Some(e) = desktop::entry(&id, &text, &locale, &current) {
                    out.push(LinuxApp {
                        id,
                        path: path.to_string_lossy().into_owned(),
                        name: e.name,
                        other_names: e.other_names,
                    });
                }
                if out.len() >= MAX_APPS {
                    return out;
                }
            }
        }
        out
    }

    /// The `.desktop` files under `dir`, with their paths relative to `root`.
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>, depth: u32) {
        if depth > 3 {
            return;
        }
        let Ok(list) = std::fs::read_dir(dir) else { return };
        for item in list.flatten() {
            let path = item.path();
            let Ok(kind) = item.file_type() else { continue };
            if kind.is_dir() {
                walk(root, &path, out, depth + 1);
            } else if path.extension().is_some_and(|e| e == "desktop")
                && let Ok(rel) = path.strip_prefix(root)
            {
                out.push((rel.to_string_lossy().into_owned(), path));
            }
        }
    }

    pub fn apps() -> Vec<LinuxApp> {
        let mut cache = APPS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, list)) = cache.as_ref()
            && at.elapsed() < KEEP_APPS
        {
            return list.clone();
        }
        let list = read_apps();
        *cache = Some((Instant::now(), list.clone()));
        list
    }

    pub struct RealEnv;

    impl Env for RealEnv {
        fn apps(&mut self) -> Vec<LinuxApp> {
            apps()
        }
        fn is_dir(&self, path: &str) -> bool {
            Path::new(path).is_dir()
        }
        fn home(&self) -> String {
            env("HOME").unwrap_or_else(|| "/".into())
        }
        fn user_dir(&self, name: &str) -> Option<String> {
            let home = self.home();
            let file = xdg::config_home(&env).join("user-dirs.dirs");
            let text = std::fs::read_to_string(file).unwrap_or_default();
            xdg::user_dirs(&text, &home)
                .into_iter()
                .find(|(n, _)| n == name)
                .map(|(_, p)| p)
                .or_else(|| {
                    // Not set: the English folder, when it is there.
                    let english = match name {
                        "DOWNLOAD" => "Downloads",
                        "DOCUMENTS" => "Documents",
                        "DESKTOP" => "Desktop",
                        "PICTURES" => "Pictures",
                        "MUSIC" => "Music",
                        "VIDEOS" => "Videos",
                        _ => return None,
                    };
                    Some(format!("{}/{english}", home.trim_end_matches('/')))
                })
        }
        fn default_app(&self, mime: &str) -> Option<String> {
            let out = quiet(Command::new("xdg-mime").args(["query", "default", mime]))
                .output()
                .ok()?;
            let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
            (out.status.success() && id.ends_with(".desktop")).then_some(id)
        }
    }

    /// Without the AppImage's own variables, which would make another
    /// AppImage started from here think it is this one; output to nowhere.
    pub fn quiet(cmd: &mut Command) -> &mut Command {
        for k in ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "PYTHONHOME", "PYTHONPATH"] {
            cmd.env_remove(k);
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
    }

    pub fn found(program: &str) -> bool {
        std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
    }

    /// Start `program` apart from the app (its own process group, so it
    /// outlives a stop of the app's), and tell whether it failed at once.
    fn start(program: &str, args: &[&str]) -> Result<(), String> {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new(program);
        quiet(cmd.args(args)).stdout(Stdio::null()).process_group(0);
        let mut child = cmd.spawn().map_err(|e| format!("{program}: {e}"))?;
        let end = Instant::now() + LAUNCH_WAIT;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => return Err(format!("{program}: {status}")),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(30)),
                // Still running: the app (or the browser) is up. Reaped
                // whenever it ends.
                Ok(None) => {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Ok(());
                }
                Err(e) => return Err(format!("{program}: {e}")),
            }
        }
    }

    /// Start an app from its desktop file: `gio launch` (GLib 2.72+), else
    /// `gtk-launch` by its id, else its Exec line.
    fn launch_app(path: &str) -> Result<&'static str, String> {
        let mut why = Vec::new();
        if found("gio") {
            match start("gio", &["launch", path]) {
                Ok(()) => return Ok("gio"),
                Err(e) => why.push(e),
            }
        }
        let id = Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if found("gtk-launch") && !id.is_empty() {
            match start("gtk-launch", &[&id]) {
                Ok(()) => return Ok("gtk-launch"),
                Err(e) => why.push(e),
            }
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("open_failed: {path}: {e}"))?;
        let keys = desktop::keys(&text);
        if keys.get("Terminal").is_some_and(|v| v.trim() == "true") {
            why.push("it runs in a terminal".into());
            return Err(format!("open_failed: {}", why.join("; ")));
        }
        let name = keys.get("Name").cloned().unwrap_or_default();
        let args = desktop::exec_args(keys.get("Exec").map(String::as_str).unwrap_or(""), &name, path)
            .map_err(|e| format!("open_failed: {e}"))?;
        let rest: Vec<&str> = args[1..].iter().map(String::as_str).collect();
        start(&args[0], &rest).map(|()| "exec").map_err(|e| {
            format!(
                "open_failed: {}",
                why.into_iter().chain([e]).collect::<Vec<_>>().join("; ")
            )
        })
    }

    /// A website or a folder: the desktop's default app for it.
    pub fn launch_uri(target: &str) -> Result<&'static str, String> {
        // The trash and other GVfs places: gio knows them, xdg-open may not.
        let gio_first = !target.starts_with('/') && !target.starts_with("http");
        let order: [(&str, &[&str], &'static str); 2] = if gio_first {
            [("gio", &["open"], "gio"), ("xdg-open", &[], "xdg-open")]
        } else {
            [("xdg-open", &[], "xdg-open"), ("gio", &["open"], "gio")]
        };
        let mut why = Vec::new();
        for (program, first, via) in order {
            if !found(program) {
                continue;
            }
            let mut args: Vec<&str> = first.to_vec();
            args.push(target);
            match start(program, &args) {
                Ok(()) => return Ok(via),
                Err(e) => why.push(e),
            }
        }
        if why.is_empty() {
            why.push("neither xdg-open nor gio is installed".into());
        }
        Err(format!("open_failed: {}", why.join("; ")))
    }

    pub struct LinuxOpener;

    impl LinuxOpener {
        /// Reads the desktop's apps meanwhile, so the first `open` is quick.
        pub fn new() -> LinuxOpener {
            std::thread::spawn(|| drop(apps()));
            LinuxOpener
        }
    }

    impl Default for LinuxOpener {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Opener for LinuxOpener {
        fn resolve(&mut self, name: &str) -> Result<Opened, String> {
            super::resolve(name, &mut RealEnv)
        }
        fn launch(&mut self, what: &Opened) -> Result<&'static str, String> {
            match what.kind {
                "app" => launch_app(&what.target),
                _ => launch_uri(&what.target),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeEnv {
        apps: Vec<LinuxApp>,
        dirs: Vec<&'static str>,
    }

    impl Env for FakeEnv {
        fn apps(&mut self) -> Vec<LinuxApp> {
            self.apps.clone()
        }
        fn is_dir(&self, path: &str) -> bool {
            self.dirs.contains(&path)
        }
        fn home(&self) -> String {
            "/home/ana".into()
        }
        fn user_dir(&self, name: &str) -> Option<String> {
            match name {
                "DOWNLOAD" => Some("/home/ana/Downloads".into()),
                "DESKTOP" => Some("/home/ana/Área de Trabalho".into()),
                _ => None,
            }
        }
        fn default_app(&self, mime: &str) -> Option<String> {
            match mime {
                "inode/directory" => Some("org.gnome.Nautilus.desktop".into()),
                "x-scheme-handler/https" => Some("firefox.desktop".into()),
                _ => None,
            }
        }
    }

    fn la(id: &str, name: &str, other: &[&str]) -> LinuxApp {
        LinuxApp {
            id: id.into(),
            path: format!("/usr/share/applications/{id}"),
            name: name.into(),
            other_names: other.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn env() -> FakeEnv {
        FakeEnv {
            apps: vec![
                la(
                    "firefox.desktop",
                    "Navegador Web Firefox",
                    &["Firefox Web Browser", "Navegador web", "Web Browser", "internet"],
                ),
                la("org.gnome.TextEditor.desktop", "Editor de texto", &["Text Editor"]),
                la(
                    "org.gnome.Nautilus.desktop",
                    "Arquivos",
                    &["Files", "Gerenciador de arquivos"],
                ),
                la("org.gnome.Settings.desktop", "Configurações", &["Settings"]),
                la("org.gnome.Console.desktop", "Console", &["Terminal"]),
                la("code.desktop", "Visual Studio Code", &["Text Editor"]),
                la("org.gnome.Calculator.desktop", "Calculadora", &["Calculator"]),
                la("spotify.desktop", "Spotify", &["Music Player"]),
            ],
            dirs: vec![
                "/home/ana",
                "/home/ana/Downloads",
                "/home/ana/Área de Trabalho",
                "/srv/fotos",
            ],
        }
    }

    fn open(name: &str) -> Result<(&'static str, String, String), String> {
        resolve(name, &mut env()).map(|o| (o.kind, o.target, o.label))
    }

    fn target(name: &str) -> String {
        open(name).unwrap_or_else(|e| panic!("{name}: {e}")).1
    }

    #[test]
    fn apps_open_by_their_names_in_either_language_and_by_what_they_are() {
        let firefox = "/usr/share/applications/firefox.desktop";
        assert_eq!(
            open("Firefox").unwrap(),
            ("app", firefox.into(), "Navegador Web Firefox".into())
        );
        assert_eq!(target("navegador"), firefox, "what it is");
        assert_eq!(target("navegador de internet"), firefox, "an alias of what it is");
        assert_eq!(
            target("bloco de notas"),
            "/usr/share/applications/org.gnome.TextEditor.desktop"
        );
        assert_eq!(
            target("notepad"),
            "/usr/share/applications/org.gnome.TextEditor.desktop"
        );
        assert_eq!(
            target("calculator"),
            "/usr/share/applications/org.gnome.Calculator.desktop"
        );
        assert_eq!(target("vscode"), "/usr/share/applications/code.desktop");
        assert_eq!(target("code.desktop"), "/usr/share/applications/code.desktop");
        // An installed app before its website.
        assert_eq!(target("spotify"), "/usr/share/applications/spotify.desktop");
    }

    #[test]
    fn the_desktops_own_parts_open_whatever_they_are_called() {
        assert_eq!(
            target("configurações"),
            "/usr/share/applications/org.gnome.Settings.desktop"
        );
        assert_eq!(
            target("painel de controle"),
            "/usr/share/applications/org.gnome.Settings.desktop"
        );
        assert_eq!(
            target("explorador de arquivos"),
            "/usr/share/applications/org.gnome.Nautilus.desktop"
        );
        assert_eq!(
            target("prompt de comando"),
            "/usr/share/applications/org.gnome.Console.desktop"
        );
    }

    #[test]
    fn websites_folders_and_addresses() {
        assert_eq!(
            open("youtube").unwrap(),
            ("site", "https://www.youtube.com/".into(), "youtube.com".into())
        );
        assert_eq!(target("whatsapp"), "https://web.whatsapp.com/");
        assert_eq!(target("g1.globo.com"), "https://g1.globo.com");
        assert_eq!(
            open("https://example.com/a?b").unwrap(),
            ("site", "https://example.com/a?b".into(), "example.com".into())
        );
        assert_eq!(
            open("downloads").unwrap(),
            ("folder", "/home/ana/Downloads".into(), "Downloads".into())
        );
        assert_eq!(target("área de trabalho"), "/home/ana/Área de Trabalho");
        assert_eq!(target("lixeira"), "trash:///");
        assert_eq!(open("~/Downloads").unwrap().1, "/home/ana/Downloads");
        assert_eq!(
            open("/srv/fotos/").unwrap(),
            ("folder", "/srv/fotos".into(), "fotos".into())
        );
        assert_eq!(open("~").unwrap().1, "/home/ana");
    }

    #[test]
    fn nothing_else_opens() {
        for refused in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://x.org",
            "https://",
            "http:x",
        ] {
            assert!(open(refused).unwrap_err().starts_with("bad_command"), "{refused}");
        }
        for missing in [
            "",
            "  ",
            "/etc/passwd",
            "/no/such/dir",
            "/srv/fotos/../..",
            "frobnicator 3000",
        ] {
            assert_eq!(open(missing).unwrap_err(), NOT_FOUND, "{missing}");
        }
        // A host with a port and a name with a colon are not addresses.
        assert_ne!(open("Minecraft: Java Edition").unwrap_err(), BAD_ADDRESS);
    }
}
