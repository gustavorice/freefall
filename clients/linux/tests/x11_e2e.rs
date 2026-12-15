//! The Linux client on a real X server: Xvfb, a private session bus, the
//! AT-SPI bus, and GTK fixture apps (linux/fixture/fixture_app.py). Checks
//! what Private mode may show (no compositor, a reparenting window manager,
//! a compositing manager), the element table, background-mode actions,
//! Esc twice, and whole sessions against the brain.
//!
//! Runs when FREEFALL_LINUX_E2E=1 (`make test-linux-e2e`); skipped
//! otherwise. Needs Xvfb, dbus-daemon, at-spi2-core and a Python with
//! PyGObject and GTK 3 (FREEFALL_GTK_PYTHON, default python3). Uses xdotool,
//! openbox and xcompmgr when installed. With FREEFALL_PYTHON (a Python with
//! the brain installed) it also runs sessions against the brain's scripted
//! fake model. Nothing outside the private X server and buses is touched.

#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use freefall_client_core::backend::{Accessibility, AxAction, Capture, Input, Monitor};
use freefall_client_core::lines::parse;
use freefall_client_core::plan::{Mapping, plan};
use freefall_client_core::privacy::{CapturePlan, CaptureScope, TargetBinding, element_table, plan_capture};
use freefall_client_core::protocol::{AxElement, Mode};
use freefall_client_core::safety::UserEventKind;
use freefall_linux::a11y::{Atspi, AtspiAx, AtspiInput};
use freefall_client_core::image::Rect;
use freefall_linux::x11::{InputMonitor, TopLevel, X11};

const WAIT: Duration = Duration::from_secs(10);

fn which(tool: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")?.to_str()?.split(':').map(|d| Path::new(d).join(tool)).find(|p| p.is_file())
}

/// Poll `f` until it returns Some, or panic after WAIT.
fn eventually<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + WAIT;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The lines a child prints, read on a thread.
fn lines(out: impl Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    rx
}

/// Every helper runs in one process group, ended when this drops.
struct Desktop {
    group: i32,
    display: String,
    bus: String,
    dir: PathBuf,
    children: Vec<Child>,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = Command::new("kill").arg("-TERM").arg("--").arg(format!("-{}", self.group)).status();
        for c in &mut self.children {
            let end = Instant::now() + Duration::from_secs(3);
            while Instant::now() < end && matches!(c.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

struct App {
    pid: u32,
    out: Receiver<String>,
}

impl App {
    /// Wait for a line the fixture prints.
    fn said(&self, line: &str) -> bool {
        let end = Instant::now() + WAIT;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match self.out.recv_timeout(left) {
                Ok(l) if l == line => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        false
    }
    /// Lines printed so far, without waiting.
    fn drain(&self) -> Vec<String> {
        self.out.try_iter().collect()
    }
}

impl Desktop {
    fn start() -> Desktop {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("x11-e2e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut xvfb = Command::new("Xvfb")
            .args(["-displayfd", "1", "-screen", "0", "1280x800x24", "-nolisten", "tcp", "-noreset"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("start Xvfb");
        let group = xvfb.id() as i32;
        let mut number = String::new();
        BufReader::new(xvfb.stdout.take().unwrap()).read_line(&mut number).unwrap();
        let display = format!(":{}", number.trim());
        let mut d = Desktop { group, display, bus: String::new(), dir, children: vec![xvfb] };
        let mut bus = d.command("dbus-daemon").args(["--session", "--nofork", "--print-address=1"]).stdout(Stdio::piped()).spawn().unwrap();
        let mut address = String::new();
        BufReader::new(bus.stdout.take().unwrap()).read_line(&mut address).unwrap();
        d.bus = address.trim().to_string();
        d.children.push(bus);
        let launcher = ["/usr/libexec/at-spi-bus-launcher", "/usr/lib/at-spi2-core/at-spi-bus-launcher", "/usr/lib/at-spi-bus-launcher"]
            .into_iter()
            .find(|p| Path::new(p).exists());
        // Without the launcher at a known path, the session bus starts it when GTK asks.
        if let Some(launcher) = launcher {
            let child = d.command(launcher).arg("--launch-immediately").stdout(Stdio::null()).spawn().unwrap();
            d.children.push(child);
        }
        d
    }

    /// A command in the group, on this desktop only.
    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut c = Command::new(program);
        c.process_group(self.group)
            .env("DISPLAY", &self.display)
            .env("DBUS_SESSION_BUS_ADDRESS", &self.bus)
            .env("XDG_RUNTIME_DIR", &self.dir)
            .env("GDK_BACKEND", "x11")
            .env("GSETTINGS_BACKEND", "memory")
            .env_remove("NO_AT_BRIDGE")
            .env_remove("AT_SPI_BUS_ADDRESS")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("XDG_SESSION_TYPE")
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        c
    }

    fn fixture(&mut self, app: &str, at: (i32, i32), bg: &str) -> App {
        let python = std::env::var("FREEFALL_GTK_PYTHON").unwrap_or("python3".into());
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixture/fixture_app.py");
        let mut c = self.command(python);
        c.arg(script).args(["--app", app, "--at", &format!("{},{}", at.0, at.1)]).stdout(Stdio::piped()).stderr(Stdio::inherit());
        if !bg.is_empty() {
            c.args(["--bg", bg]);
        }
        let mut child = c.spawn().expect("start the GTK fixture (FREEFALL_GTK_PYTHON)");
        let out = lines(child.stdout.take().unwrap());
        let pid = child.id();
        self.children.push(child);
        let ready = out.recv_timeout(WAIT).unwrap_or_else(|_| panic!("{app} did not start: is PyGObject with GTK 3 installed?"));
        assert_eq!(ready, format!("ready {pid}"));
        App { pid, out }
    }

    /// Start an optional helper; false when it is not installed.
    fn helper(&mut self, tool: &str) -> bool {
        let Some(path) = which(tool) else {
            eprintln!("note: {tool} not installed, that part is skipped");
            return false;
        };
        let child = self.command(path).stdout(Stdio::null()).spawn().unwrap();
        self.children.push(child);
        true
    }

    fn xdotool(&self, args: &[&str]) -> bool {
        let Some(path) = which("xdotool") else {
            eprintln!("note: xdotool not installed, Esc twice is not pressed");
            return false;
        };
        self.command(path).args(args).status().unwrap().success()
    }
}

fn is_red(p: [u8; 3]) -> bool {
    p[0] > 150 && p[1] < 90 && p[2] < 90
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let (x0, y0) = (a[0].max(b[0]), a[1].max(b[1]));
    let (x1, y1) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

/// The app's main window and its place in the stack (bottom first).
fn top(x: &X11, pid: u32) -> Option<(usize, TopLevel)> {
    let tops = x.top_levels().unwrap();
    let i = tops.iter().position(|t| t.owner.is_some_and(|o| o.pid == pid) && t.viewable && t.rect[2] > 50)?;
    Some((i, tops[i].clone()))
}

fn private_plan(x: &X11, target: TargetBinding) -> CapturePlan {
    let d = x.displays()[0].clone();
    let scope = CaptureScope::Private { display: d.id, binding: target, name: "FixtureApp".into() };
    plan_capture(&scope, [d.origin[0], d.origin[1], d.width_pt, d.height_pt], &x.windows()).unwrap()
}

/// Private mode with the red app's window over the target: the red app never
/// shows; where it covers the target, the target's own pixels (`own`, with
/// a compositing manager) or black.
fn check_private(x: &mut X11, target: TargetBinding, red: u32, own: bool) {
    let (ia, a) = top(x, target.pid).expect("the target's window");
    let (ib, b) = top(x, red).expect("the red window");
    let overlap = intersect(a.rect, b.frame_rect).expect("the windows overlap");
    let clear = [a.rect[0], a.rect[1], overlap[0] - a.rect[0], a.rect[3]];
    assert!(clear[2] > 50, "part of the target is not covered");
    let plan = private_plan(x, target);
    let (rx, ry) = (plan.region[0] as i64, plan.region[1] as i64);
    // Share of black and of light pixels in `r` (global pixels).
    let shares = |c: &freefall_client_core::image::Rgb, r: Rect| {
        let (mut black, mut light, mut all) = (0, 0, 0);
        for y in r[1]..r[1] + r[3] {
            for x in r[0]..r[0] + r[2] {
                let p = c.pixel((x - rx) as u32, (y - ry) as u32);
                black += (p == [0, 0, 0]) as u32;
                light += p.iter().all(|&v| v > 150) as u32;
                all += 1;
            }
        }
        (black as f64 / all as f64, light as f64 / all as f64)
    };
    let covered_shows_target = own || ia > ib;
    let mut last = None;
    let ok = (0..30).any(|_| {
        let (canvas, shown) = x.grab_private(&plan, target).unwrap();
        assert_eq!(shown, 1);
        assert!(!canvas.data.chunks(3).any(|p| is_red([p[0], p[1], p[2]])), "a pixel of the other app leaked");
        let (clear_black, clear_light) = shares(&canvas, clear);
        let (covered_black, covered_light) = shares(&canvas, overlap);
        last = Some((clear_light, covered_black, covered_light));
        let done = clear_black < 0.05
            && clear_light > 0.5
            && if covered_shows_target { covered_light > 0.5 } else { covered_black == 1.0 };
        if !done {
            std::thread::sleep(Duration::from_millis(150));
        }
        done
    });
    assert!(ok, "private frame (clear light, covered black, covered light) = {last:?}; own pixmap {own}, target above {}", ia > ib);
    // The screen itself shows the red app there when it is on top (its
    // margin, inside the target's window).
    let (mx, my) = (b.rect[0] + 4, b.rect[1] + 4);
    assert!(mx < a.rect[0] + a.rect[2] && my < a.rect[1] + a.rect[3]);
    assert_eq!(is_red(x.grab_root([mx, my, 1, 1]).unwrap().pixel(0, 0)), ib > ia);
    let frame = x.grab(1, &plan).unwrap();
    assert_eq!(frame.owner, Some(target));
    assert_eq!(&frame.jpeg[..2], &[0xff, 0xd8]);
}

/// What a session sees of the target right now: the frame mapping of a
/// fresh Private-mode capture, and the element table on it.
struct View {
    x: X11,
    ax: AtspiAx,
    input: AtspiInput,
}

impl View {
    fn map(&mut self, target: TargetBinding) -> Mapping {
        let capture = private_plan(&self.x, target);
        let frame = self.x.grab(1, &capture).unwrap();
        Mapping { region: capture.region, frame: [frame.width, frame.height] }
    }
    fn table(&mut self, target: TargetBinding) -> (Vec<AxElement>, Mapping) {
        let map = self.map(target);
        let tree = self.ax.tree(target, map.region, map.frame).unwrap();
        (element_table(&tree, target, map.frame).0, map)
    }
    fn element(&mut self, target: TargetBinding, id: &str) -> Option<AxElement> {
        by_id(&self.table(target).0, id)
    }
    /// A pixel line in background mode, on the current frame.
    fn run(&mut self, target: TargetBinding, line: &str) -> Result<&'static str, String> {
        let (_, map) = self.table(target);
        self.input.post(&plan(&parse(line).unwrap(), &map).unwrap(), Mode::Background, Some(target))
    }
    /// A pixel line at the centre of an element.
    fn click(&mut self, target: TargetBinding, id: &str) -> Result<&'static str, String> {
        let (x, y) = center(&self.element(target, id).unwrap_or_else(|| panic!("{id} listed")));
        self.run(target, &format!("click {x} {y}"))
    }
}

fn by_id(t: &[AxElement], id: &str) -> Option<AxElement> {
    t.iter().find(|e| e.id.as_deref() == Some(id)).cloned()
}

fn center(e: &AxElement) -> (i64, i64) {
    (e.x + e.w / 2, e.y + e.h / 2)
}

#[test]
fn linux_client_on_a_real_x_server() {
    if std::env::var("FREEFALL_LINUX_E2E").as_deref() != Ok("1") {
        eprintln!("skipped: set FREEFALL_LINUX_E2E=1 (needs Xvfb, dbus, at-spi2-core, PyGObject with GTK 3)");
        return;
    }
    let mut desk = Desktop::start();
    let fixture = desk.fixture("FixtureApp", (40, 40), "");
    let red = desk.fixture("Other", (300, 150), "#cc2222");
    let mut x = X11::connect_to(Some(&desk.display)).unwrap();
    assert!(x.owners_from_server(), "Xvfb has XRes");

    // Finding the target: by WM_CLASS, by pid, never a missing name.
    let target = x.find("fixtureapp").unwrap();
    assert_eq!(target.pid, fixture.pid);
    assert_eq!(x.find(&format!("pid:{}", fixture.pid)).unwrap(), target);
    assert!(x.find("NoSuchApp").is_err());
    let d = x.displays();
    assert_eq!((d.len(), d[0].width_pt, d[0].height_pt), (1, 1280.0, 800.0));

    // Private mode, no window manager, no compositor: covered parts are black.
    check_private(&mut x, target, red.pid, false);
    // A reparenting window manager: the app window is inside a frame.
    if desk.helper("openbox") {
        eventually("openbox to frame the fixture", || top(&x, fixture.pid).filter(|(_, t)| t.frame != t.client));
        assert_eq!(x.find("FixtureApp").unwrap(), target);
        check_private(&mut x, target, red.pid, false);
    }

    // Accessibility: the target's elements only, never the password field.
    let address = eventually("the AT-SPI bus", || x.root_string("AT_SPI_BUS"));
    let atspi = std::rc::Rc::new(std::cell::RefCell::new(Atspi::new(Some(address))));
    let mut v = View { x, ax: AtspiAx(atspi.clone()), input: AtspiInput(atspi) };
    let t = eventually("the fixture's elements", || {
        let (t, _) = v.table(target);
        by_id(&t, "search-field").map(|_| t)
    });
    for id in ["search-field", "search-button", "send-button", "result-label", "send-state"] {
        assert!(by_id(&t, id).is_some(), "{id} listed: {t:?}");
    }
    assert!(by_id(&t, "password-field").is_none() && !t.iter().any(|e| e.title.as_deref() == Some("Password")));
    assert!(by_id(&t, "confirm-send").is_none(), "hidden elements are not listed");
    assert_eq!(by_id(&t, "search-field").unwrap().value.as_deref(), Some(""));

    // Element lines.
    let field = by_id(&t, "search-field").unwrap();
    assert_eq!(v.ax.act(target, &field, &AxAction::Insert("hello".into())), Ok("ax-insert"));
    let button = v.element(target, "search-button").unwrap();
    assert_eq!(v.ax.act(target, &button, &AxAction::Press), Ok("ax-press"));
    assert!(fixture.said("search hello"));
    eventually("the result label", || v.element(target, "result-label").filter(|e| e.title.as_deref() == Some("Results for hello")));
    let mut stale = v.element(target, "search-field").unwrap();
    stale.y += 40;
    assert_eq!(v.ax.act(target, &stale, &AxAction::Press), Err("stale_target".into()));

    // Background pixel lines, through the same elements.
    assert_eq!(v.click(target, "search-field"), Ok("ax-focus"));
    assert_eq!(v.run(target, r#"type " world""#), Ok("ax-insert"));
    assert_eq!(v.run(target, "press return"), Ok("ax-confirm"));
    assert!(fixture.said("search hello world"));
    assert_eq!(v.run(target, "move 5 5"), Ok("noop"));
    for refused in ["scroll 10 10 0 -3", "double 10 10", "press ctrl+a"] {
        assert!(v.run(target, refused).unwrap_err().starts_with("bad_command"), "{refused}");
    }
    // The password field sits between the search row and the result label:
    // a click there is refused, so nothing can be typed into it.
    let (t, _) = v.table(target);
    let (fx, fy) = center(&by_id(&t, "search-field").unwrap());
    let below = fy + (by_id(&t, "result-label").unwrap().y - fy) / 2;
    assert!(v.run(target, &format!("click {fx} {below}")).unwrap_err().contains("password field"));
    assert_eq!(v.click(target, "send-button"), Ok("ax-press"));
    eventually("the confirm button", || v.element(target, "confirm-send"));
    assert_eq!(v.click(target, "confirm-send"), Ok("ax-press"));
    assert!(fixture.said("send Sent"));
    assert!(v.input.post(&[], Mode::Drive, Some(target)).is_err(), "only background mode acts");

    // A compositing manager: windows have their own pixmaps, read whole.
    if desk.helper("xcompmgr") {
        check_private(&mut v.x, target, red.pid, true);
    }

    // Esc twice, seen whichever window has the focus.
    let mut monitor = InputMonitor::start_on(Some(&desk.display)).unwrap();
    if desk.xdotool(&["key", "Escape", "Escape"]) {
        let mut escapes = 0;
        eventually("two Esc presses", || {
            escapes += monitor.poll().iter().filter(|e| e.kind == UserEventKind::KeyDown { escape: true }).count();
            (escapes >= 2).then_some(())
        });
    }

    // Whole sessions against the brain with the scripted fake model.
    let Ok(python) = std::env::var("FREEFALL_PYTHON") else {
        eprintln!("note: set FREEFALL_PYTHON to a Python with the brain installed to run sessions too");
        return;
    };
    let fresh = desk.fixture("Fresh", (520, 380), "");
    let script = desk.dir.join("script.txt");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut brain = desk
        .command(python)
        .arg(repo.join("clients/scripts/fake_brain.py"))
        .args(["--provider", "fake:file", "--data-dir"])
        .arg(desk.dir.join("brain"))
        .current_dir(&repo)
        .env("FREEFALL_FAKE_SCRIPT_FILE", &script)
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let port = lines(brain.stdout.take().unwrap()).recv_timeout(WAIT).unwrap();
    let url = format!("ws://127.0.0.1:{}/v1/session", port.strip_prefix("PORT ").unwrap());
    let keep_stdin = brain.stdin.take();
    desk.children.push(brain);
    let client = |mode: &str| {
        let mut c = desk.command(env!("CARGO_BIN_EXE_freefall-linux"));
        c.args(["--brain", &url, "--text", "search for linux", "--private", "Fresh", "--seconds", "20", "--mode", mode])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        c
    };
    let session = |mode: &str, reply: &str| {
        std::fs::write(&script, reply).unwrap();
        let out = client(mode).output().unwrap();
        assert!(out.status.success(), "client failed: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };

    // Dry run (the default): everything planned, nothing done.
    let out = session("dry-run", "type #1 \"dry\"\npress #2\n---\ndone \"planned\"\n");
    assert!(out.contains("ok=true") && !out.contains("ok=false"), "{out}");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(fresh.drain(), Vec::<String>::new(), "the dry run touched nothing");
    // Background: typed and pressed through accessibility.
    let out = session("background", "type #1 \"linux\"\npress #2\n---\ndone \"searched\"\n");
    assert!(out.contains("ok=true") && !out.contains("ok=false"), "{out}");
    assert!(fresh.said("search linux"), "background session searched");

    // Esc twice stops a session mid-wait: nothing after it runs.
    if which("xdotool").is_some() {
        std::fs::write(&script, "wait 8000\ntype #1 \"never\"\n---\ndone \"x\"\n").unwrap();
        let mut c = client("background").spawn().unwrap();
        std::thread::sleep(Duration::from_millis(2500));
        assert!(desk.xdotool(&["key", "Escape", "Escape"]));
        let pressed = Instant::now();
        eventually("the stopped client", || c.try_wait().unwrap());
        assert!(pressed.elapsed() < Duration::from_secs(4), "stopped quickly");
        let mut text = String::new();
        c.stdout.take().unwrap().read_to_string(&mut text).unwrap();
        assert!(text.contains("stopped: Esc pressed twice"), "{text}");
        let fresh_target = v.x.find("Fresh").unwrap();
        let field = v.element(fresh_target, "search-field").unwrap();
        assert_eq!(field.value.as_deref(), Some("linux"), "nothing typed after Esc twice");
    }
    drop(keep_stdin);
}
