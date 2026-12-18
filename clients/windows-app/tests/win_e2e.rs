//! The Windows client on a real desktop: Win32 fixture apps
//! (windows/fixture/main.rs), GDI capture, UI Automation, low-level hooks.
//! Checks what Private mode may show, the element table, background-mode
//! actions, Esc twice, drive mode (the real pointer and keyboard), and whole
//! sessions against the brain.
//!
//! Runs when FREEFALL_WINDOWS_E2E=1, built with the fixture:
//!
//!     cargo test --locked -p freefall-windows-app --features e2e-fixture --test win_e2e
//!
//! It opens windows, moves the pointer, clicks and types through SendInput
//! on this desktop, so run it where nobody is using the desktop (CI). Sessions run too against the
//! brain's scripted fake model: one the test starts with FREEFALL_PYTHON (a
//! Python with the brain installed), or one already running at
//! FREEFALL_E2E_BRAIN whose fake model reads the file FREEFALL_E2E_SCRIPT
//! (how a run under Wine reaches a brain outside Wine). Under Wine, the
//! checks Wine's own UI Automation and PrintWindow do not meet are said on
//! stderr instead of failing.

#![cfg(all(windows, feature = "e2e-fixture"))]

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::{CStr, c_char};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use freefall_client_core::backend::{Accessibility, AxAction, Capture, Input, Opener};
use freefall_client_core::image::Rgb;
use freefall_client_core::lines::{Button, parse};
use freefall_client_core::plan::{Mapping, PlannedEvent, plan};
use freefall_client_core::privacy::{CapturePlan, CaptureScope, TargetBinding, element_table, plan_capture};
use freefall_client_core::protocol::{AxElement, Mode};
use freefall_client_core::safety::{EVENT_TAG, UserEventKind};
use freefall_windows_app::keys;
use freefall_windows_app::win;
use freefall_windows_app::win::automation::{Automation, UiaAx, UiaInput};
use freefall_windows_app::win::clip;
use freefall_windows_app::win::drive::{self, Drive};
use freefall_windows_app::win::hooks::{self, InputMonitor};
use freefall_windows_app::win::open::WinOpener;
use freefall_windows_app::win::screen::{self, Screen, TopLevel, top_levels};
use windows::Win32::Foundation::{HANDLE, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CloseEnhMetaFile, CreateEnhMetaFileW};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
    OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY, VK_ESCAPE, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetCursorPos, GetDlgItem, GetWindowRect, HWND_MESSAGE, PostMessageW,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE,
};
use windows::core::{s, w};

const WAIT: Duration = Duration::from_secs(10);

/// The fixture's AutomationIds (its control ids).
const SEARCH_FIELD: &str = "102";
const SEARCH_BUTTON: &str = "1";
const PASSWORD_FIELD: &str = "104";
const RESULT_LABEL: &str = "105";
const SEND_STATE: &str = "106";
const SEND_BUTTON: &str = "107";
const CONFIRM_BUTTON: &str = "108";

/// Wine's version, when the test runs under Wine.
fn wine() -> Option<String> {
    unsafe {
        let ntdll = GetModuleHandleW(w!("ntdll.dll")).ok()?;
        let f = GetProcAddress(ntdll, s!("wine_get_version"))?;
        let f: extern "C" fn() -> *const c_char = std::mem::transmute(f);
        Some(CStr::from_ptr(f()).to_string_lossy().into_owned())
    }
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

/// Esc pressed twice, as the user's keyboard would.
fn press_escape_twice() {
    press(VK_ESCAPE, 2);
}

/// Key presses as a user's: SendInput without the agent's tag.
fn press(vk: VIRTUAL_KEY, times: usize) {
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let keys: Vec<INPUT> = (0..times)
        .flat_map(|_| [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)])
        .collect();
    let sent = unsafe { SendInput(&keys, size_of::<INPUT>() as i32) };
    assert_eq!(sent as usize, keys.len(), "SendInput");
}

/// A control of the app's window, by control id: global pixels.
fn control_rect(pid: u32, id: i32) -> [i32; 4] {
    let window = top(pid).expect("the app's window");
    let mut r = RECT::default();
    unsafe {
        let control = GetDlgItem(Some(window.hwnd), id).expect("the control");
        GetWindowRect(control, &mut r).unwrap();
    }
    [r.left, r.top, r.right - r.left, r.bottom - r.top]
}

/// Drive mode: the real pointer and keyboard. The agent's input is tagged,
/// so the hooks never take it for the user's; the user's input stops a
/// batch at once; a held key is let go.
fn drive_mode(apps: &mut Apps) {
    let app = apps.fixture("Driven", (760, 40), &[]);
    let mut monitor = InputMonitor::start().unwrap(); // the takeover count comes from the hooks
    std::thread::sleep(Duration::from_millis(200));
    monitor.poll();
    let at = |r: [i32; 4]| PlannedEvent::MouseMove {
        x: (r[0] + r[2] / 2) as f64,
        y: (r[1] + r[3] / 2) as f64,
    };
    let click = |r| {
        vec![
            at(r),
            PlannedEvent::MouseDown { button: Button::Left },
            PlannedEvent::MouseUp { button: Button::Left },
        ]
    };
    let (field, search) = (control_rect(app.pid, 102), control_rect(app.pid, 1));
    let mut typed = click(field);
    typed.push(PlannedEvent::Unicode { text: "drive".into() });
    let mut d = Drive::new();
    let takeovers = hooks::takeovers();
    assert_eq!(d.post(&typed), Ok("sendinput"));
    assert_eq!(d.post(&click(search)), Ok("sendinput"));
    assert!(
        app.said("search drive"),
        "drive mode clicked the field, typed and pressed Search"
    );
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.unwrap();
    assert!(
        intersect([p.x, p.y, 1, 1], search).is_some(),
        "the pointer is on Search: {p:?} {search:?}"
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        hooks::takeovers(),
        takeovers,
        "the agent's input never counts as the user taking over"
    );
    // Every key and button event is tagged as the agent's. (Wine adds an
    // untagged pointer move after a click; a lone move is not a takeover.)
    let seen = monitor.poll();
    assert!(seen.iter().any(|e| e.kind == UserEventKind::MouseDown), "{seen:?}");
    assert!(
        seen.iter()
            .filter(|e| e.kind != UserEventKind::MouseMove)
            .all(|e| e.tag == EVENT_TAG),
        "{seen:?}"
    );

    // Text goes in with one paste, and whatever the user had copied (text,
    // files, a picture, an app's own forms) is put back after. While another
    // app holds the clipboard, it goes key by key instead.
    clip::set_text(&keys::clipboard_units("copiado pelo usuário")).unwrap();
    let retype = |text: &str| {
        let mut events = click(field);
        for (key, up) in [
            ("home", false),
            ("home", true),
            ("shift", false),
            ("end", false),
            ("end", true),
            ("shift", true),
        ] {
            let key = key.to_string();
            events.push(if up {
                PlannedEvent::KeyUp { key }
            } else {
                PlannedEvent::KeyDown { key }
            });
        }
        events.push(PlannedEvent::Unicode { text: text.into() });
        events.extend(click(search));
        events
    };
    let changes = || unsafe { GetClipboardSequenceNumber() };
    let (t0, before) = (Instant::now(), changes());
    assert_eq!(d.post(&retype("modo ação ✓, sem pressa")), Ok("sendinput"));
    assert!(app.said("search modo ação ✓, sem pressa"), "pasted over the selection");
    assert!(changes() >= before + 2, "it went through the clipboard and back");
    assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    assert_eq!(
        clipboard_text().as_deref(),
        Some("copiado pelo usuário"),
        "the user's text is back"
    );

    let (png, files, dib) = (register("PNG"), dropfiles(), tiny_dib());
    copy_files_and_picture(&files, &dib, png);
    let saved = clip::save().unwrap().formats();
    assert!(
        saved.contains(&15) && saved.contains(&png) && saved.contains(&14),
        "{saved:?}"
    );
    assert!(
        saved.contains(&8) || saved.contains(&17),
        "the picture, once: {saved:?}"
    );
    let before = changes();
    assert_eq!(
        d.post(&retype("colado com arquivos e imagem copiados")),
        Ok("sendinput")
    );
    assert!(
        app.said("search colado com arquivos e imagem copiados"),
        "pasted, though files were copied"
    );
    assert!(changes() > before, "through the clipboard");
    assert!(
        clipboard(15).is_some_and(|b| b.starts_with(&files)),
        "the copied file is back"
    );
    assert!(
        clipboard(png).is_some_and(|b| b.starts_with(b"\x89PNG fake")),
        "and the app's own form"
    );
    let has = |f: u32| unsafe { IsClipboardFormatAvailable(f) }.is_ok();
    assert!(has(8) && has(14), "and the picture, as a DIB and as a metafile");
    assert_eq!(clipboard_text(), None, "the pasted text is gone from the clipboard");

    // Key by key, a character goes by its own key on the layout (US here),
    // with Shift when it needs it; dead keys and letters with no key of
    // their own go as Unicode packets.
    assert_eq!(drive::key_for('a'), Some((0x41, false)));
    assert_eq!(drive::key_for('A'), Some((0x41, true)));
    assert_eq!(drive::key_for('"'), Some((0xDE, true)), "VK_OEM_7 with Shift");
    assert_eq!(drive::key_for('ã'), None);
    assert_eq!(
        drive::key_for('\n'),
        None,
        "a new line is Shift+Return, from keys::char_records"
    );
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (holding, held) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || unsafe {
        // Opened by a window: Wine, unlike Windows, lets two threads open
        // the clipboard at once when neither names a window.
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("another app"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .unwrap();
        OpenClipboard(Some(window)).unwrap();
        holding.send(()).unwrap();
        let _ = released.recv_timeout(Duration::from_secs(30));
        let _ = CloseClipboard();
        let _ = DestroyWindow(window);
    });
    held.recv().unwrap();
    let before = changes();
    let typed = "Tecla a tecla: ação, 100% \"certo\"!";
    let result = d.post(&retype(typed));
    release.send(()).unwrap();
    holder.join().unwrap();
    assert_eq!(result, Ok("sendinput"));
    assert!(
        app.said(&format!("search {typed}")),
        "typed key by key, accents as packets"
    );
    assert_eq!(changes(), before, "the clipboard another app held is untouched");

    // `hold shift` stays down until it is released, or everything is let go.
    assert_eq!(
        d.post(&[PlannedEvent::KeyDown { key: "shift".into() }]),
        Ok("sendinput")
    );
    let shift_down = || unsafe { GetAsyncKeyState(VK_SHIFT.0 as i32) } as u16 & 0x8000 != 0;
    assert!(shift_down());
    assert_eq!(d.release_all(), vec!["shift".to_string()]);
    assert!(!shift_down(), "released");

    // The user's key press in the middle of a batch stops it.
    let user = std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(300));
        press(VIRTUAL_KEY(0x87), 1); // F24: no app acts on it
    });
    let t0 = Instant::now();
    assert_eq!(
        d.post(&[PlannedEvent::Sleep { ms: 5000 }]),
        Err(drive::INTERRUPTED.to_string())
    );
    assert!(t0.elapsed() < Duration::from_secs(3), "stopped at once");
    user.join().unwrap();
    drop(monitor);
}

/// One copied file (CF_HDROP), as Explorer leaves it: DROPFILES, the file
/// list at byte 20, wide characters.
fn dropfiles() -> Vec<u8> {
    let mut bytes = vec![20u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
    bytes.extend("C:\\a.txt\0\0".encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

/// A 2x2 picture (CF_DIB): BITMAPINFOHEADER, 24 bits, rows of 8 bytes.
fn tiny_dib() -> Vec<u8> {
    let mut dib = Vec::new();
    for v in [40u32, 2, 2] {
        dib.extend(v.to_le_bytes());
    }
    dib.extend(1u16.to_le_bytes());
    dib.extend(24u16.to_le_bytes());
    dib.extend([0u8; 24]);
    dib.extend([0, 0, 255, 0, 255, 0, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0]);
    dib
}

fn register(name: &str) -> u32 {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    unsafe { RegisterClipboardFormatW(windows::core::PCWSTR(wide.as_ptr())) }
}

/// Copied files and a picture, as a DIB, an enhanced metafile and an app's
/// own PNG form, on the clipboard together.
fn copy_files_and_picture(files: &[u8], dib: &[u8], png: u32) {
    let global = |bytes: &[u8]| unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).unwrap();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(g) as *mut u8, bytes.len());
        let _ = GlobalUnlock(g);
        Some(HANDLE(g.0))
    };
    unsafe {
        OpenClipboard(None).unwrap();
        EmptyClipboard().unwrap();
        SetClipboardData(15, global(files)).unwrap();
        SetClipboardData(8, global(dib)).unwrap();
        SetClipboardData(png, global(b"\x89PNG fake")).unwrap();
        let dc = CreateEnhMetaFileW(None, windows::core::PCWSTR::null(), None, windows::core::PCWSTR::null());
        let emf = CloseEnhMetaFile(dc);
        SetClipboardData(14, Some(HANDLE(emf.0))).unwrap();
        CloseClipboard().unwrap();
    }
}

/// The bytes of `format` on the clipboard.
fn clipboard(format: u32) -> Option<Vec<u8>> {
    unsafe {
        OpenClipboard(None).ok()?;
        let bytes = GetClipboardData(format).ok().and_then(|h| {
            let g = windows::Win32::Foundation::HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u8;
            (!p.is_null()).then(|| {
                let b = std::slice::from_raw_parts(p, GlobalSize(g)).to_vec();
                let _ = GlobalUnlock(g);
                b
            })
        });
        let _ = CloseClipboard();
        bytes
    }
}

/// The clipboard's Unicode text, up to its closing NUL.
fn clipboard_text() -> Option<String> {
    let bytes = clipboard(13)?;
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|u| *u != 0)
        .collect();
    String::from_utf16(&units).ok()
}

/// Every process the test starts, ended when this drops.
#[derive(Default)]
struct Apps {
    children: Vec<Child>,
}

impl Drop for Apps {
    fn drop(&mut self) {
        for c in &mut self.children {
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

impl Apps {
    fn fixture(&mut self, title: &str, at: (i32, i32), extra: &[&str]) -> App {
        let mut child = Command::new(env!("CARGO_BIN_EXE_freefall-app-fixture"))
            .args(["--title", title, "--at", &format!("{},{}", at.0, at.1)])
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start the fixture");
        let out = lines(child.stdout.take().unwrap());
        let pid = child.id();
        self.children.push(child);
        let ready = out
            .recv_timeout(WAIT)
            .unwrap_or_else(|_| panic!("{title} did not start"));
        assert_eq!(ready, format!("ready {pid}"));
        App { pid, out }
    }
}

fn is_red(p: [u8; 3]) -> bool {
    p[0] > 150 && p[1] < 90 && p[2] < 90
}

fn intersect(a: [i32; 4], b: [i32; 4]) -> Option<[i32; 4]> {
    let (x0, y0) = (a[0].max(b[0]), a[1].max(b[1]));
    let (x1, y1) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

/// The app's largest window on screen.
fn top(pid: u32) -> Option<TopLevel> {
    screen::top_levels()
        .into_iter()
        .filter(|t| t.pid == pid && t.on_screen)
        .max_by_key(|t| t.rect[2] as i64 * t.rect[3] as i64)
}

fn private_plan(s: &Screen, target: TargetBinding) -> CapturePlan {
    let d = s.displays()[0].clone();
    let scope = CaptureScope::Private {
        display: d.id,
        binding: target,
        name: "FixtureApp".into(),
    };
    plan_capture(
        &scope,
        [d.origin[0], d.origin[1], d.width_pt, d.height_pt],
        &s.windows(),
    )
    .unwrap()
}

/// Private mode with the red app's window over the target: the red app
/// never shows, and where it covers the target the target's own pixels do
/// (each window draws itself). Under Wine, which draws less of a window in
/// PrintWindow, only the leak check holds.
fn check_private(s: &mut Screen, target: TargetBinding, red: u32, wine: bool) {
    let a = top(target.pid).expect("the target's window");
    let b = top(red).expect("the red window");
    let overlap = intersect(a.rect, b.rect).expect("the windows overlap");
    let clear = [a.rect[0], a.rect[1], overlap[0] - a.rect[0], a.rect[3]];
    assert!(clear[2] > 50, "part of the target is not covered");
    let plan = private_plan(s, target);
    let region = plan.region.map(|v| v.round() as i32);
    // Share of black and of light pixels in `r` (global pixels).
    let shares = |c: &Rgb, r: [i32; 4]| {
        let (mut black, mut light, mut all) = (0, 0, 0);
        for y in r[1]..r[1] + r[3] {
            for x in r[0]..r[0] + r[2] {
                let p = c.pixel((x - region[0]) as u32, (y - region[1]) as u32);
                black += (p == [0, 0, 0]) as u32;
                light += p.iter().all(|&v| v > 150) as u32;
                all += 1;
            }
        }
        (black as f64 / all as f64, light as f64 / all as f64)
    };
    let mut last = None;
    let ok = (0..30).any(|_| {
        let (canvas, drawn) = screen::grab_private(region, target, plan.keep.as_deref()).unwrap();
        assert!(drawn >= 1);
        assert!(
            !canvas.data.chunks(3).any(|p| is_red([p[0], p[1], p[2]])),
            "a pixel of the other app leaked"
        );
        let (clear_black, clear_light) = shares(&canvas, clear);
        let (covered_black, covered_light) = shares(&canvas, overlap);
        last = Some((clear_black, clear_light, covered_black, covered_light));
        let done = clear_black < 0.05 && clear_light > 0.5 && covered_light > 0.5;
        if !done {
            std::thread::sleep(Duration::from_millis(150));
        }
        done
    });
    let shares = format!("private frame (clear black, clear light, covered black, covered light) = {last:?}");
    if wine && !ok {
        eprintln!("note (Wine): {shares}");
    } else {
        assert!(ok, "{shares}");
    }
    // The screen itself shows the red app there: it is on top.
    let (mx, my) = (overlap[0] + overlap[2] / 2, overlap[1] + overlap[3] / 2);
    assert!(
        is_red(screen::grab_screen([mx, my, 1, 1]).unwrap().pixel(0, 0)),
        "the red window is on top"
    );
    s.bind(target);
    let frame = s.grab(1, &plan).unwrap();
    assert_eq!(frame.owner, Some(target));
    assert_eq!(&frame.jpeg[..2], &[0xff, 0xd8]);
}

/// What a session sees of the target right now: the frame mapping of a
/// fresh Private-mode capture, and the element table on it.
struct View {
    screen: Screen,
    ax: UiaAx,
    input: UiaInput,
}

impl View {
    fn map(&mut self, target: TargetBinding) -> Mapping {
        let capture = private_plan(&self.screen, target);
        self.screen.bind(target);
        let frame = self.screen.grab(1, &capture).unwrap();
        Mapping {
            region: capture.region,
            frame: [frame.width, frame.height],
        }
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
        self.input.post(
            &plan(&parse(line).unwrap(), &map).unwrap(),
            Mode::Background,
            Some(target),
        )
    }
    /// A pixel line at the centre of an element.
    fn click(&mut self, target: TargetBinding, id: &str) -> Result<&'static str, String> {
        let (x, y) = center(&self.element(target, id).unwrap_or_else(|| panic!("{id} listed")));
        self.run(target, &format!("click {x} {y}"))
    }
}

/// `open "name"`: what names mean on this computer, and the Downloads
/// folder opened for real in a window, which is closed again.
fn open_by_name(wine: bool) {
    let mut o = WinOpener::new();
    // Sites, by name or address: no shell needed to know them.
    let site = o.resolve("youtube").unwrap();
    assert_eq!((site.kind, site.target.as_str()), ("site", "https://www.youtube.com/"));
    assert_eq!(o.resolve("zap").unwrap().target, "https://web.whatsapp.com/");
    assert_eq!(o.resolve("https://example.com/a?b=1").unwrap().kind, "site");
    assert!(o.resolve("file:///C:/Windows").unwrap_err().starts_with("bad_command"));
    // The user's folders, from the shell, by English and Portuguese names.
    for name in ["Downloads", "documentos", "área de trabalho"] {
        let found = o.resolve(name).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(found.kind, "folder", "{name}: {found:?}");
    }
    // A folder by its path; never a file by its path, never a network path.
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    assert_eq!(o.resolve(&windir).unwrap().kind, "folder");
    assert_eq!(
        o.resolve(&format!(r"{windir}\notepad.exe")).unwrap_err(),
        "open_not_found"
    );
    assert!(o.resolve(r"\\server\share").unwrap_err().starts_with("bad_command"));
    // The Start menu was read (Wine's may list nothing): no such app.
    assert_eq!(o.resolve("Zzyzx Nonexistent Tool").unwrap_err(), "open_not_found");

    let before: HashSet<isize> = top_levels().iter().map(|w| w.hwnd.0 as isize).collect();
    let downloads = o.resolve("Downloads").unwrap();
    assert_eq!(o.launch(&downloads), Ok("shell"));
    let end = Instant::now() + WAIT;
    let new = loop {
        let new: Vec<TopLevel> = top_levels()
            .into_iter()
            .filter(|w| w.on_screen && !before.contains(&(w.hwnd.0 as isize)))
            .collect();
        if !new.is_empty() || Instant::now() > end {
            break new;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    if new.is_empty() {
        assert!(!wine, "Wine's explorer showed no window for {downloads:?}");
        eprintln!("note: no new window seen for the Downloads folder (an Explorer window may have been reused)");
    }
    for w in &new {
        unsafe {
            let _ = PostMessageW(Some(w.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

fn by_id(t: &[AxElement], id: &str) -> Option<AxElement> {
    t.iter().find(|e| e.id.as_deref() == Some(id)).cloned()
}

fn center(e: &AxElement) -> (i64, i64) {
    (e.x + e.w / 2, e.y + e.h / 2)
}

fn escapes(m: &mut InputMonitor) -> usize {
    m.poll()
        .iter()
        .filter(|e| e.kind == UserEventKind::KeyDown { escape: true })
        .count()
}

/// Where sessions find the brain, and the file its fake model reads.
struct Brain {
    url: String,
    script: PathBuf,
}

/// The brain: the one at FREEFALL_E2E_BRAIN, or one started with
/// FREEFALL_PYTHON. None when neither is set.
fn brain(apps: &mut Apps, dir: &Path) -> Option<(Brain, Option<std::process::ChildStdin>)> {
    if let (Ok(url), Ok(script)) = (
        std::env::var("FREEFALL_E2E_BRAIN"),
        std::env::var("FREEFALL_E2E_SCRIPT"),
    ) {
        return Some((
            Brain {
                url,
                script: script.into(),
            },
            None,
        ));
    }
    let python = std::env::var("FREEFALL_PYTHON").ok()?;
    let script = dir.join("script.txt");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut child = Command::new(python)
        .arg(repo.join("clients/scripts/fake_brain.py"))
        .args(["--provider", "fake:file", "--data-dir"])
        .arg(dir.join("brain"))
        .current_dir(&repo)
        .env("FREEFALL_FAKE_SCRIPT_FILE", &script)
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the brain (FREEFALL_PYTHON)");
    let port = lines(child.stdout.take().unwrap())
        .recv_timeout(Duration::from_secs(30))
        .expect("the brain's port");
    let url = format!("ws://127.0.0.1:{}/v1/session", port.strip_prefix("PORT ").unwrap());
    let stdin = child.stdin.take();
    apps.children.push(child);
    Some((Brain { url, script }, stdin))
}

/// The element table, element lines and background pixel lines on the
/// fixture, with the red app's window over part of it.
fn elements_and_actions(v: &mut View, target: TargetBinding, fixture: &App) {
    let t = eventually("the fixture's elements", || {
        let (t, _) = v.table(target);
        by_id(&t, SEARCH_FIELD).map(|_| t)
    });
    for id in [SEARCH_FIELD, SEARCH_BUTTON, SEND_BUTTON, RESULT_LABEL, SEND_STATE] {
        assert!(by_id(&t, id).is_some(), "{id} listed: {t:#?}");
    }
    assert!(by_id(&t, PASSWORD_FIELD).is_none(), "{t:#?}");
    assert!(
        !format!("{t:?}").contains("hunter2"),
        "the password never shows: {t:#?}"
    );
    assert!(by_id(&t, CONFIRM_BUTTON).is_none(), "hidden elements are not listed");
    assert_eq!(by_id(&t, SEARCH_FIELD).unwrap().value.as_deref(), Some(""));

    // Element lines.
    let field = by_id(&t, SEARCH_FIELD).unwrap();
    assert_eq!(
        v.ax.act(target, &field, &AxAction::Insert("hello".into())),
        Ok("ax-value")
    );
    let button = v.element(target, SEARCH_BUTTON).unwrap();
    assert_eq!(v.ax.act(target, &button, &AxAction::Press), Ok("ax-press"));
    assert!(fixture.said("search hello"));
    eventually("the result label", || {
        v.element(target, RESULT_LABEL)
            .filter(|e| e.title.as_deref() == Some("Results for hello"))
    });
    let mut stale = v.element(target, SEARCH_FIELD).unwrap();
    stale.y += 40;
    assert_eq!(v.ax.act(target, &stale, &AxAction::Press), Err("stale_target".into()));

    // Background pixel lines, through the same elements.
    assert_eq!(v.click(target, SEARCH_FIELD), Ok("ax-focus"));
    assert_eq!(v.run(target, r#"type " world""#), Ok("ax-value"));
    // Return presses the default button (ax-confirm), or reaches the field's
    // own window as a key press (pid-events); both search.
    let confirmed = v.run(target, "press return");
    assert!(matches!(confirmed, Ok("ax-confirm" | "pid-events")), "{confirmed:?}");
    eprintln!("note: press return went through {}", confirmed.unwrap());
    assert!(fixture.said("search hello world"));
    assert_eq!(v.run(target, "move 5 5"), Ok("noop"));
    for refused in ["scroll 10 10 0 -3", "double 10 10", "press ctrl+a", "click 10 10 right"] {
        assert!(
            v.run(target, refused).unwrap_err().starts_with("bad_command"),
            "{refused}"
        );
    }
    // The password field sits between the search row and the result label:
    // a click there is refused, so nothing can be typed into it.
    let (t, _) = v.table(target);
    let (fx, fy) = center(&by_id(&t, SEARCH_FIELD).unwrap());
    let below = fy + (by_id(&t, RESULT_LABEL).unwrap().y - fy) / 2;
    let refused = v.run(target, &format!("click {fx} {below}")).unwrap_err();
    assert!(refused.contains("password field"), "{refused}");
    assert!(v.run(target, r#"type "x""#).is_ok(), "the search field stays marked");
    // Send, then Confirm, which appears only then.
    assert_eq!(v.click(target, SEND_BUTTON), Ok("ax-press"));
    assert!(fixture.said("confirm"));
    eventually("the confirm button", || v.element(target, CONFIRM_BUTTON));
    assert_eq!(v.click(target, CONFIRM_BUTTON), Ok("ax-press"));
    assert!(fixture.said("send Sent"));
    eventually("the send state", || {
        v.element(target, SEND_STATE)
            .filter(|e| e.title.as_deref() == Some("Sent"))
    });
    assert!(
        v.input.post(&[], Mode::Drive, Some(target)).is_err(),
        "only background mode acts"
    );
    // The padding the Private frame keeps around the target's window is not
    // the target's: a click there is refused.
    assert_eq!(v.run(target, "click 2 2"), Err("off_target_window".to_string()));
}

#[test]
fn windows_client_on_a_desktop() {
    if std::env::var("FREEFALL_WINDOWS_E2E").as_deref() != Ok("1") {
        eprintln!("skipped: set FREEFALL_WINDOWS_E2E=1 (it opens windows and presses Esc on this desktop)");
        return;
    }
    let wine_version = wine();
    let wine = wine_version.is_some();
    if let Some(v) = &wine_version {
        eprintln!("note: under Wine {v}");
    }
    win::init().unwrap();
    let mut apps = Apps::default();
    let fixture = apps.fixture("FixtureApp", (40, 40), &[]);
    let mut s = Screen::new();

    // Finding the target: by executable name, by pid; never a missing name,
    // never the client itself.
    let target = s.find_target("freefall-app-fixture").unwrap();
    assert_eq!(target.pid, fixture.pid);
    assert_eq!(s.find_target("FREEFALL-APP-FIXTURE.EXE").unwrap(), target);
    assert_eq!(s.find_target(&format!("pid:{}", fixture.pid)).unwrap(), target);
    assert!(s.find_target("NoSuchApp").is_err());
    assert!(
        s.find_target(&format!("pid:{}", std::process::id())).is_err(),
        "never itself"
    );
    let d = s.displays();
    assert!(!d.is_empty() && d[0].width_pt > 0.0 && d[0].scale == 1.0, "{d:?}");
    assert!(s.windows().iter().any(|w| w.owner == target && w.on_screen));

    // Private mode: the other app's window over the target never shows.
    let red = apps.fixture("Other", (300, 150), &["--bare", "--topmost", "--bg", "cc2222"]);
    check_private(&mut s, target, red.pid, wine);

    // Accessibility: the target's elements only, never the password field.
    // Wine's UI Automation cannot read inside a window, so under Wine those
    // checks are left out.
    let ax = Rc::new(RefCell::new(Automation::new().unwrap()));
    let mut v = View {
        screen: s,
        ax: UiaAx(ax.clone()),
        input: UiaInput(ax),
    };
    let readable = !wine || {
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            if by_id(&v.table(target).0, SEARCH_FIELD).is_some() {
                break true;
            }
            if Instant::now() > end {
                break false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    if readable {
        elements_and_actions(&mut v, target, &fixture);
    } else {
        eprintln!(
            "note (Wine): its UI Automation reads no element inside a window: element and background-mode checks left out"
        );
        assert!(v.table(target).0.is_empty());
        let refused = v.run(target, r#"type "x""#).unwrap_err();
        assert!(refused.starts_with("bad_command: no text field"), "{refused}");
        assert!(v.run(target, "click 50 50").is_err());
        assert_eq!(v.run(target, "move 5 5"), Ok("noop"));
    }

    // Esc twice, seen whichever window has the focus. A monitor whose hooks
    // another one took over stops its session too.
    let mut first = InputMonitor::start().unwrap();
    let mut monitor = InputMonitor::start().unwrap();
    assert_eq!(
        escapes(&mut first),
        2,
        "a monitor that no longer hears the keyboard says Esc twice"
    );
    drop(first);
    std::thread::sleep(Duration::from_millis(200));
    escapes(&mut monitor);
    press_escape_twice();
    let mut seen = 0;
    eventually("two Esc presses", || {
        seen += escapes(&mut monitor);
        (seen >= 2).then_some(())
    });
    drop(monitor);

    drive_mode(&mut apps);
    open_by_name(wine);

    // Whole sessions against the brain with the scripted fake model.
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("win-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let Some((brain, keep_stdin)) = brain(&mut apps, &dir) else {
        eprintln!("note: set FREEFALL_PYTHON (or FREEFALL_E2E_BRAIN and FREEFALL_E2E_SCRIPT) to run sessions too");
        return;
    };
    let fresh = apps.fixture("Fresh", (520, 380), &[]);
    let fresh_target = v.screen.find_target(&format!("pid:{}", fresh.pid)).unwrap();
    // The numbers the session's element table gives the field and the
    // button; pixel lines where elements cannot be read.
    let numbers = readable.then(|| {
        eventually("the fresh fixture's elements", || {
            let (t, _) = v.table(fresh_target);
            Some((by_id(&t, SEARCH_FIELD)?.n?, by_id(&t, SEARCH_BUTTON)?.n?))
        })
    });
    let client = |mode: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_freefall-app-session"));
        c.args([
            "--brain",
            &brain.url,
            "--text",
            "search for windows",
            "--seconds",
            "20",
            "--mode",
            mode,
            "--yes",
        ])
        .args(["--private", &format!("pid:{}", fresh.pid)])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
        c
    };
    let session = |mode: &str, reply: &str| {
        std::fs::write(&brain.script, reply).unwrap();
        let out = client(mode).output().unwrap();
        assert!(out.status.success(), "client failed: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };

    // Dry run (the default): everything planned, nothing done.
    let reply = match numbers {
        Some((field_n, button_n)) => format!("type #{field_n} \"dry\"\npress #{button_n}\n---\ndone \"planned\"\n"),
        None => "click 40 40\ntype \"dry\"\n---\ndone \"planned\"\n".to_string(),
    };
    let out = session("dry-run", &reply);
    assert!(out.contains("ok=true") && !out.contains("ok=false"), "{out}");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(fresh.drain(), Vec::<String>::new(), "the dry run touched nothing");
    // Background: typed and pressed through accessibility.
    if let Some((field_n, button_n)) = numbers {
        let out = session(
            "background",
            &format!("type #{field_n} \"windows\"\npress #{button_n}\n---\ndone \"searched\"\n"),
        );
        assert!(out.contains("ok=true") && !out.contains("ok=false"), "{out}");
        assert!(fresh.said("search windows"), "background session searched");
    }

    // Esc twice stops a session mid-wait: nothing after it runs.
    let after = match numbers {
        Some((field_n, _)) => format!("type #{field_n} \"never\""),
        None => "click 40 40".to_string(),
    };
    std::fs::write(&brain.script, format!("wait 8000\n{after}\n---\ndone \"x\"\n")).unwrap();
    let mut c = client("background").spawn().unwrap();
    std::thread::sleep(Duration::from_millis(3000));
    press_escape_twice();
    let pressed = Instant::now();
    eventually("the stopped client", || c.try_wait().unwrap());
    assert!(pressed.elapsed() < Duration::from_secs(4), "stopped quickly");
    let mut text = String::new();
    c.stdout.take().unwrap().read_to_string(&mut text).unwrap();
    assert!(text.contains("stopped: Esc pressed twice"), "{text}");
    if numbers.is_some() {
        let field = v.element(fresh_target, SEARCH_FIELD).unwrap();
        assert_eq!(field.value.as_deref(), Some("windows"), "nothing typed after Esc twice");
    }
    drop(keep_stdin);
}
