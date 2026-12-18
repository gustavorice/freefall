//! FixtureApp for Windows: a small, deterministic Win32 target for the
//! Windows client's end-to-end test (tests/win_e2e.rs), like the GTK fixture
//! on Linux and FixtureApp on macOS.
//!
//! Classic Win32 controls, which UI Automation reads through its built-in
//! proxies. Their AutomationIds are their control ids:
//!
//! | id  | control                                                         |
//! |-----|-----------------------------------------------------------------|
//! | 102 | search field                                                    |
//! | 1   | Search, the default button (IDOK): Return in a field presses it |
//! | 104 | password field (text from FIXTURE_SECRET, default hunter2)      |
//! | 105 | result label: "No search yet", then "Results for <query>"       |
//! | 107 | Send: shows Confirm (108) and Cancel (109), hidden until then   |
//! | 106 | send state: "Not sent", then "Sent" or "Cancelled"              |
//!
//! Prints `ready <pid>` once its window is painted, then one line per
//! action: `search <query>`, `confirm`, `send Sent`, `send Cancelled`.
//!
//!     freefall-app-fixture [--title T] [--at X,Y] [--size W,H] [--bg RRGGBB] [--bare] [--topmost]
//!
//! `--bare`: no controls, only the background; with `--topmost`, above every
//! other window (the other app's window the test puts over the target).

#[cfg(windows)]
fn main() {
    std::process::exit(app::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-app-fixture is a Win32 app: it runs on Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
mod app {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::io::Write;
    use std::mem::size_of;

    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        COLOR_BTNFACE, CreateSolidBrush, DEFAULT_GUI_FONT, GetStockObject, GetSysColorBrush, HBRUSH, HDC, SetBkColor,
        UpdateWindow,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    use windows::Win32::UI::WindowsAndMessaging::{
        BN_CLICKED, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DispatchMessageW, ES_AUTOHSCROLL,
        ES_PASSWORD, GetMessageW, GetWindowTextW, HMENU, IDC_ARROW, IsDialogMessageW, KillTimer, LoadCursorW, MSG,
        PostQuitMessage, RegisterClassExW, SW_HIDE, SW_SHOW, SW_SHOWNORMAL, SendMessageW, SetTimer, SetWindowTextW,
        ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COMMAND, WM_CTLCOLORSTATIC, WM_DESTROY,
        WM_SETFONT, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_EX_CLIENTEDGE, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_TABSTOP,
        WS_VISIBLE,
    };
    use windows::core::PCWSTR;

    const SEARCH_BUTTON: i32 = 1; // IDOK
    const SEARCH_LABEL: i32 = 101;
    const SEARCH_FIELD: i32 = 102;
    const PASSWORD_LABEL: i32 = 103;
    const PASSWORD_FIELD: i32 = 104;
    const RESULT_LABEL: i32 = 105;
    const SEND_STATE: i32 = 106;
    const SEND_BUTTON: i32 = 107;
    const CONFIRM_BUTTON: i32 = 108;
    const CANCEL_BUTTON: i32 = 109;
    const READY_TIMER: usize = 1;

    struct Options {
        title: String,
        at: (i32, i32),
        size: (i32, i32),
        bg: Option<COLORREF>,
        bare: bool,
        topmost: bool,
    }

    fn pair(s: &str) -> Result<(i32, i32), String> {
        let (a, b) = s.split_once(',').ok_or(format!("want X,Y, not {s:?}"))?;
        let n = |v: &str| v.trim().parse::<i32>().map_err(|_| format!("bad number in {s:?}"));
        Ok((n(a)?, n(b)?))
    }

    fn color(s: &str) -> Result<COLORREF, String> {
        let hex = s.trim_start_matches('#');
        let v = u32::from_str_radix(hex, 16)
            .ok()
            .filter(|_| hex.len() == 6)
            .ok_or(format!("want RRGGBB, not {s:?}"))?;
        let (r, g, b) = (v >> 16 & 0xff, v >> 8 & 0xff, v & 0xff);
        Ok(COLORREF(r | g << 8 | b << 16))
    }

    fn options() -> Result<Options, String> {
        let mut o = Options {
            title: "FixtureApp".into(),
            at: (40, 40),
            size: (420, 340),
            bg: None,
            bare: false,
            topmost: false,
        };
        let mut args = std::env::args().skip(1);
        while let Some(a) = args.next() {
            let mut value = || args.next().ok_or(format!("{a} needs a value"));
            match a.as_str() {
                "--title" => o.title = value()?,
                "--at" => o.at = pair(&value()?)?,
                "--size" => o.size = pair(&value()?)?,
                "--bg" => o.bg = Some(color(&value()?)?),
                "--bare" => o.bare = true,
                "--topmost" => o.topmost = true,
                _ => return Err(format!("unknown argument {a}")),
            }
        }
        Ok(o)
    }

    fn say(line: &str) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// The controls the window procedure changes.
    #[derive(Clone, Copy)]
    struct Ui {
        bg: Option<(COLORREF, HBRUSH)>,
        controls: Option<Controls>,
    }

    #[derive(Clone, Copy)]
    struct Controls {
        field: HWND,
        result: HWND,
        send_state: HWND,
        confirm: HWND,
        cancel: HWND,
    }

    thread_local! {
        static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    }

    fn ui() -> Option<Ui> {
        UI.with_borrow(|u| *u)
    }

    fn text_of(hwnd: HWND) -> String {
        let mut buf = [0u16; 512];
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }

    fn set_text(hwnd: HWND, text: &str) {
        let t = wide(text);
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR(t.as_ptr()));
        }
    }

    fn show(hwnd: HWND, visible: bool) {
        unsafe {
            let _ = ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
        }
    }

    fn command(id: i32) {
        let Some(c) = ui().and_then(|u| u.controls) else { return };
        match id {
            SEARCH_BUTTON => {
                let q = text_of(c.field);
                set_text(
                    c.result,
                    &if q.is_empty() {
                        "Type something first".to_string()
                    } else {
                        format!("Results for {q}")
                    },
                );
                say(&format!("search {q}"));
            }
            SEND_BUTTON => {
                show(c.confirm, true);
                show(c.cancel, true);
                say("confirm");
            }
            CONFIRM_BUTTON | CANCEL_BUTTON => {
                let state = if id == CONFIRM_BUTTON { "Sent" } else { "Cancelled" };
                set_text(c.send_state, state);
                show(c.confirm, false);
                show(c.cancel, false);
                say(&format!("send {state}"));
            }
            _ => {} // IDCANCEL (Esc) and the rest
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_COMMAND if (wparam.0 >> 16) & 0xffff == BN_CLICKED as usize => {
                command((wparam.0 & 0xffff) as i32);
                LRESULT(0)
            }
            WM_CTLCOLORSTATIC => match ui().and_then(|u| u.bg) {
                Some((color, brush)) => {
                    unsafe { SetBkColor(HDC(wparam.0 as *mut c_void), color) };
                    LRESULT(brush.0 as isize)
                }
                None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            },
            WM_TIMER if wparam.0 == READY_TIMER => {
                unsafe {
                    let _ = KillTimer(Some(hwnd), READY_TIMER);
                }
                say(&format!("ready {}", std::process::id()));
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn run() -> i32 {
        let o = match options() {
            Ok(o) => o,
            Err(e) => {
                eprintln!("freefall-app-fixture: {e}");
                return 2;
            }
        };
        unsafe {
            // Physical pixels, like the client.
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let instance = HINSTANCE(GetModuleHandleW(None).map(|m| m.0).unwrap_or(std::ptr::null_mut()));
            let bg = o.bg.map(|c| (c, CreateSolidBrush(c)));
            let class = wide("FreefallFixture");
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: bg.map(|b| b.1).unwrap_or_else(|| GetSysColorBrush(COLOR_BTNFACE)),
                lpszClassName: PCWSTR(class.as_ptr()),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                eprintln!("freefall-app-fixture: RegisterClassExW failed");
                return 1;
            }
            let title = wide(&o.title);
            let main = match CreateWindowExW(
                if o.topmost { WS_EX_TOPMOST } else { WINDOW_EX_STYLE(0) },
                PCWSTR(class.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                o.at.0,
                o.at.1,
                o.size.0,
                o.size.1,
                None,
                None,
                Some(instance),
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("freefall-app-fixture: CreateWindowExW: {e}");
                    return 1;
                }
            };
            let font = GetStockObject(DEFAULT_GUI_FONT);
            let child =
                |class: &str, text: &str, style: i32, ex: WINDOW_EX_STYLE, id: i32, r: [i32; 4], visible: bool| {
                    let (c, t) = (wide(class), wide(text));
                    let shown = if visible { WS_VISIBLE } else { WINDOW_STYLE(0) };
                    let h = CreateWindowExW(
                        ex,
                        PCWSTR(c.as_ptr()),
                        PCWSTR(t.as_ptr()),
                        WS_CHILD | shown | WINDOW_STYLE(style as u32),
                        r[0],
                        r[1],
                        r[2],
                        r[3],
                        Some(main),
                        Some(HMENU(id as isize as *mut c_void)),
                        Some(instance),
                        None,
                    )
                    .unwrap_or_default();
                    SendMessageW(h, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
                    h
                };
            let controls = (!o.bare).then(|| {
                let tab = WS_TABSTOP.0 as i32;
                let edit = ES_AUTOHSCROLL | tab;
                let plain = WINDOW_EX_STYLE(0);
                child("STATIC", "Search:", 0, plain, SEARCH_LABEL, [16, 19, 70, 20], true);
                let field = child(
                    "EDIT",
                    "",
                    edit,
                    WS_EX_CLIENTEDGE,
                    SEARCH_FIELD,
                    [90, 16, 200, 24],
                    true,
                );
                child(
                    "BUTTON",
                    "Search",
                    BS_DEFPUSHBUTTON | tab,
                    plain,
                    SEARCH_BUTTON,
                    [300, 16, 90, 24],
                    true,
                );
                child("STATIC", "Password:", 0, plain, PASSWORD_LABEL, [16, 59, 70, 20], true);
                let secret = std::env::var("FIXTURE_SECRET").unwrap_or("hunter2".into());
                child(
                    "EDIT",
                    &secret,
                    edit | ES_PASSWORD,
                    WS_EX_CLIENTEDGE,
                    PASSWORD_FIELD,
                    [90, 56, 200, 24],
                    true,
                );
                let result = child(
                    "STATIC",
                    "No search yet",
                    0,
                    plain,
                    RESULT_LABEL,
                    [16, 96, 380, 20],
                    true,
                );
                child(
                    "BUTTON",
                    "Send",
                    BS_PUSHBUTTON | tab,
                    plain,
                    SEND_BUTTON,
                    [16, 130, 90, 24],
                    true,
                );
                let send_state = child("STATIC", "Not sent", 0, plain, SEND_STATE, [120, 134, 200, 20], true);
                let confirm = child(
                    "BUTTON",
                    "Confirm",
                    BS_PUSHBUTTON | tab,
                    plain,
                    CONFIRM_BUTTON,
                    [16, 170, 90, 24],
                    false,
                );
                let cancel = child(
                    "BUTTON",
                    "Cancel",
                    BS_PUSHBUTTON | tab,
                    plain,
                    CANCEL_BUTTON,
                    [120, 170, 90, 24],
                    false,
                );
                Controls {
                    field,
                    result,
                    send_state,
                    confirm,
                    cancel,
                }
            });
            UI.with_borrow_mut(|u| *u = Some(Ui { bg, controls }));
            let _ = ShowWindow(main, SW_SHOWNORMAL);
            let _ = UpdateWindow(main);
            // Report once the first paint is done, so tests never race it.
            SetTimer(Some(main), READY_TIMER, 150, None);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                // Dialog keys, as in a dialog: Return presses the default
                // button (IDOK), Tab moves between controls.
                if !IsDialogMessageW(main, &msg).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        0
    }
}
