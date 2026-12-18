//! The app (`freefall-app`): nothing to type in. The Drop waits in the
//! corner by the clock ([`crate::app::drop`]); hold Ctrl+Space anywhere and
//! speak, let go to send. While the agent works the Drop shows what it does,
//! flies to each spot before acting there, says what the agent says, and
//! goes back to its corner when the request is over. Esc twice stops it at
//! any time. An icon by the clock has the mode, Settings and Quit.
//!
//! Threads: this one (the windows, the frames, the keys), the worker
//! ([`crate::app::worker`]: the brain and the session), and the microphone
//! ([`super::mic`]) while the keys are held. The Drop's window stays out of
//! screenshots, so the agent never sees it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freefall_client_core::protocol::Mode;
use freefall_client_core::transport::WsTransport;
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, VK_CONTROL, VK_ESCAPE, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CURSOR_SHOWING, CURSORINFO, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetClassNameW, GetCursorInfo, GetCursorPos, GetForegroundWindow,
    GetMessageW, GetWindowThreadProcessId, IDC_HAND, IsWindow, KillTimer, LoadCursorW, MA_NOACTIVATE, MF_CHECKED,
    MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetCursor,
    SetForegroundWindow, SetTimer, SystemParametersInfoW, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_DISPLAYCHANGE, WM_HOTKEY,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_NULL, WM_RBUTTONUP, WM_SETCURSOR, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSEXW, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

use super::glyphs::Glyphs;
use super::mic::Recorder;
use super::overlay::{self, Overlay};
use super::settings_ui::{self, drive_consent};
use super::tray::Tray;
use super::{cred, drive, hooks, job, proc};
use crate::app::brain::Launcher;
use crate::app::drop::{self, Button, Model, Out, P, Rect, State, Style};
use crate::app::settings::Settings;
use crate::app::text::{self, Text};
use crate::app::update;
use crate::app::voice::{self, Empty};
use crate::app::worker::{self, Ask, Cmd, Ev, Fly, Input, Outcome, Parts};

const HOST: PCWSTR = w!("Freefall.Host");
const WM_EV: u32 = WM_APP + 1;
const WM_FLY: u32 = WM_APP + 2;
const WM_TRAY: u32 = WM_APP + 3;
/// A second start of the app: say where this one is.
const WM_AGAIN: u32 = WM_APP + 4;
const TIMER_FRAME: usize = 1;
const HOTKEY_TALK: i32 = 1;
const EVENT_SYSTEM_FOREGROUND: u32 = 3;
const WINEVENT_SKIPOWNPROCESS: u32 = 2;
/// How long the worker waits for the Drop to land before it acts anyway.
const FLY_WAIT: Duration = Duration::from_millis(2500);

/// Where the worker asks the Drop to fly: a token, the spot, and who waits.
type Flight = (u64, f64, f64, Sender<()>);
static FLIGHTS: Mutex<Vec<Flight>> = Mutex::new(Vec::new());
static NEXT_FLIGHT: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// The state, borrowed briefly: never across a call that runs a message
/// loop (a menu, a message box, Settings) or waits for the microphone.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| cell.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

/// Which keys talk.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Talk {
    CtrlSpace,
    CtrlShiftSpace,
    /// Other programs hold both.
    Nothing,
}

struct App {
    hinst: HINSTANCE,
    t: &'static Text,
    s: Settings,
    file: Option<PathBuf>,
    overlay: Overlay,
    glyphs: Glyphs,
    model: Model,
    tray: Tray,
    clock: Instant,
    talk: Talk,
    rec: Option<Recorder>,
    /// Requests sent, and requests the worker finished: one `Finished` each.
    asked: u64,
    finished: u64,
    tx: Sender<Cmd>,
    events: Receiver<Ev>,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    /// The worker waits on these until its spot's flight lands.
    landing: HashMap<u64, Sender<()>>,
    /// The last window in front that was not ours nor the shell's, and its pid.
    prev: Option<(isize, u32)>,
    pointer: POINT,
    moved_at: f64,
    last_paint: f64,
    /// The Drop at rest was drawn at this scale: the window can stay as is.
    rest_painted: Option<f64>,
    /// The frame timer's interval.
    tick_ms: u32,
    hover: Option<Button>,
    /// The monitor the Drop is on: its handle, work area and pixels per point.
    screen: (isize, Rect, f64),
    screen_at: f64,
    taskbar_created: u32,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn settings_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Freefall").join("settings.txt"))
}

fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Freefall")
}

fn key_down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

/// Windows shows no animations (Settings, Accessibility, Visual effects).
fn reduce_motion() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut BOOL as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    !on.as_bool()
}

fn cursor_showing() -> bool {
    let mut ci = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetCursorInfo(&mut ci).is_ok() && ci.flags.0 & CURSOR_SHOWING.0 != 0 }
}

/// The monitor at `p`: its handle, work area, and pixels per point.
fn monitor_at(p: P) -> (isize, Rect, f64) {
    let (m, work, _, k) = monitor_with_all_at(p);
    (m, work, k)
}

/// The monitor at `p`: its handle, work area, all of it, and pixels per
/// point.
fn monitor_with_all_at(p: P) -> (isize, Rect, Rect, f64) {
    let rect = |r: RECT| Rect {
        x: r.left as f64,
        y: r.top as f64,
        w: (r.right - r.left) as f64,
        h: (r.bottom - r.top) as f64,
    };
    unsafe {
        let m: HMONITOR = MonitorFromPoint(
            POINT {
                x: p.x as i32,
                y: p.y as i32,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (work, all) = if GetMonitorInfoW(m, &mut info).as_bool() {
            (rect(info.rcWork), rect(info.rcMonitor))
        } else {
            let r = Rect {
                x: 0.0,
                y: 0.0,
                w: 1280.0,
                h: 720.0,
            };
            (r, r)
        };
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (m.0 as isize, work, all, dx.max(96) as f64 / 96.0)
    }
}

/// Where the Drop waits: on the main screen, in the corner by the clock.
fn home() -> P {
    let (_, work, all, k) = monitor_with_all_at(P::new(0.0, 0.0));
    drop::home_in(work, all, k)
}

/// Taskbar, desktop and the like are no app to act in.
fn is_shell(hwnd: HWND) -> bool {
    let mut class = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
    let class = String::from_utf16_lossy(&class[..n]);
    const SHELL: [&str; 7] = [
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "NotifyIconOverflowWindow",
        "Progman",
        "WorkerW",
        "Windows.UI.Core.CoreWindow",
        "XamlExplorerHostIslandWindow",
    ];
    SHELL.contains(&class.as_str())
}

/// The app the user speaks to: the one in front, else the last one that was.
fn target_app(prev: Option<(isize, u32)>) -> Option<(u32, String)> {
    let front = unsafe {
        let fg = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        (!fg.is_invalid() && pid != 0 && pid != std::process::id() && !is_shell(fg)).then_some((fg.0 as isize, pid))
    };
    let (_, pid) = front.or(prev.filter(|(h, _)| unsafe { IsWindow(Some(HWND(*h as *mut c_void))).as_bool() }))?;
    proc::exe_name(pid).map(|n| {
        (
            pid,
            n.strip_suffix(".exe")
                .or(n.strip_suffix(".EXE"))
                .unwrap_or(&n)
                .to_string(),
        )
    })
}

impl App {
    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    fn busy(&self) -> bool {
        self.asked > self.finished
    }

    fn save(&self) {
        if let Some(path) = &self.file {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(path, self.s.to_text());
        }
    }

    fn hint(&self) -> &'static str {
        match self.talk {
            Talk::CtrlSpace => self.t.hint,
            Talk::CtrlShiftSpace => self.t.hint_alt,
            Talk::Nothing => self.t.hotkey_none,
        }
    }

    /// Something went wrong: "Error" on the pill, why in the bubble.
    fn fail(&mut self, why: &str) {
        let now = self.now();
        self.model.set(State::Error, now);
        self.model.say(why, now);
    }

    /// One frame: the worker's flights, the pointer, the model, the window.
    /// A frame; Some(ms) when the timer should tick at another pace: slowly
    /// while the Drop rests or hides (a move is still seen within 33 ms).
    fn step(&mut self) -> Option<u32> {
        self.frame();
        let still = self.model.resting() && self.rest_painted.is_some() || !self.overlay.shown();
        let want = if still && self.rec.is_none() { 33 } else { 10 };
        (want != self.tick_ms).then(|| {
            self.tick_ms = want;
            want
        })
    }

    fn frame(&mut self) {
        let now = self.now();
        let flights: Vec<Flight> = FLIGHTS.lock().map(|mut f| f.drain(..).collect()).unwrap_or_default();
        for (token, x, y, done) in flights {
            self.model.fly(P::new(x, y), Some(token), now);
            self.landing.insert(token, done);
        }
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        if p != self.pointer {
            self.pointer = p;
            self.moved_at = now;
        }
        let pointer = P::new(p.x as f64, p.y as f64);
        let tip = self.model.pose.tip;
        if now - self.screen_at > 1.0 || !self.screen.1.contains(tip) {
            self.screen = monitor_at(tip);
            self.screen_at = now;
            self.model.k = self.screen.2;
            // The corner moves with the taskbar and the main screen.
            self.model.set_home(home());
        }
        if let Some(r) = &self.rec {
            self.model.set_mic(r.level());
        }
        self.model.advance(pointer, now);
        for out in self.model.take_out() {
            match out {
                Out::Landed(token) => {
                    if let Some(done) = self.landing.remove(&token) {
                        let _ = done.send(());
                    }
                }
                Out::Confirm { id, approved } => {
                    let _ = self.tx.send(Cmd::Confirm { id, approved });
                }
            }
        }
        let m = &self.model;
        let calm = m.state == State::Idle && m.bubble.is_none() && !m.flying() && self.rec.is_none();
        // Out of the way while the pointer hides (a video, a game, typing).
        if calm && !cursor_showing() {
            self.overlay.set_clickable(false);
            self.overlay.hide();
            return;
        }
        // At rest the picture does not change: what is on screen stays, and
        // nothing is drawn until the pointer moves or the scale changes.
        if calm && m.resting() && self.overlay.shown() && self.rest_painted == Some(m.k) {
            self.overlay.keep_on_top();
            return;
        }
        // 60 frames a second while things move, fewer while only breathing.
        let typing = m.bubble.as_ref().is_some_and(|b| b.moving(now));
        let lively = self.rec.is_some()
            || m.flying()
            || now - self.moved_at < 0.6
            || matches!(m.state, State::Listening | State::Thinking)
            || m.confirm.is_some()
            || typing;
        let hz = if lively {
            60.0
        } else if calm {
            15.0
        } else {
            30.0
        };
        if self.overlay.shown() && now - self.last_paint < 1.0 / hz - 0.004 {
            return;
        }
        self.last_paint = now;
        self.rest_painted = (calm && self.model.resting()).then_some(self.model.k);
        let l = drop::layout(&self.model, &mut self.glyphs, self.screen.1);
        let hover = l.button_at(pointer);
        let over_panel = l.panel().is_some_and(|r| r.contains(pointer));
        self.model.hover_confirm(over_panel, now);
        let c = drop::paint(&self.model, &l, &mut self.glyphs, hover);
        self.overlay.show(&c);
        self.overlay.set_clickable(hover.is_some());
        self.hover = hover;
    }

    /// While the keys are held: Some(true) once they are let go (send),
    /// Some(false) on Esc (drop it).
    fn talk_check(&self) -> Option<bool> {
        let r = self.rec.as_ref()?;
        if key_down(VK_ESCAPE.0) {
            return Some(false);
        }
        let held = key_down(VK_SPACE.0)
            && key_down(VK_CONTROL.0)
            && (self.talk != Talk::CtrlShiftSpace || key_down(VK_SHIFT.0));
        (!held || r.full()).then_some(true)
    }

    fn on_event(&mut self, ev: Ev) {
        let now = self.now();
        // Events of a request the user already replaced, or of one being
        // stopped while the user speaks the next: not shown.
        let stale = self.rec.is_some() || self.finished + 1 != self.asked;
        match ev {
            Ev::Status(s) if !stale => {
                self.model.set(State::Thinking, now);
                self.model.say(&s, now);
            }
            Ev::Heard(s) if !stale => self.model.heard(&s, now),
            Ev::Label(l) if !stale => {
                let state = State::from_label(&l);
                if state != State::Idle && state != self.model.state {
                    self.model.set(state, now);
                }
            }
            Ev::Said(s) if !stale => self.model.say(&s, now),
            Ev::Confirm { id, summary, seconds } => {
                if stale {
                    let _ = self.tx.send(Cmd::Confirm { id, approved: false });
                } else {
                    self.model.request_confirm(&id, &summary, seconds as f64, now);
                }
            }
            Ev::Finished(outcome) => {
                self.finished += 1;
                if self.finished < self.asked || self.rec.is_some() {
                    return;
                }
                self.model.clear(Style::Heard);
                match outcome {
                    Outcome::Done => self.model.set(State::Done, now),
                    Outcome::Failed(why) => self.fail(&why),
                    Outcome::Stopped(why) => {
                        self.model.set(State::Idle, now);
                        self.model.say(&why, now);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The talk keys went down: listen.
fn talk_start() {
    enum Go {
        No,
        NoVoice,
        Listen,
    }
    let go = with(|a| {
        if a.rec.is_some() {
            return Go::No;
        }
        let read = |n: &str| cred::read(n);
        if a.s.brain_url.trim().is_empty() && a.s.voice_for(&read).is_none() {
            return Go::NoVoice;
        }
        // A new request replaces the one running.
        if a.busy() {
            a.cancel.store(true, Ordering::SeqCst);
            let _ = a.tx.send(Cmd::Stop);
        }
        Go::Listen
    });
    match go {
        Some(Go::Listen) => {}
        Some(Go::NoVoice) => {
            let t = with(|a| {
                let t = a.t;
                a.fail(t.no_voice);
                t
            });
            if t.is_some() {
                open_settings();
            }
            return;
        }
        _ => return,
    }
    match Recorder::start() {
        Ok(r) => {
            with(|a| {
                let now = a.now();
                a.model.bubble = None;
                a.model.set(State::Listening, now);
                a.rec = Some(r);
            });
        }
        Err(e) => {
            with(|a| {
                let why = a.t.mic_error(&e);
                a.fail(&why);
            });
        }
    }
}

/// The keys went up: send what was said (or say why not).
fn talk_end(send: bool) {
    let Some(Some((rec, t))) = with(|a| a.rec.take().map(|r| (r, a.t))) else {
        return;
    };
    let peak = rec.peak();
    let result = rec.finish();
    let samples = with(|a| {
        let now = a.now();
        a.model.set_mic(0.0);
        if !send {
            a.model.set(State::Idle, now);
            return None;
        }
        match result {
            Err(e) => {
                a.fail(&t.mic_error(&e));
                None
            }
            Ok(samples) => match voice::judge(samples.len(), peak) {
                Ok(()) => Some(samples),
                Err(why) => {
                    a.model.set(State::Idle, now);
                    a.model
                        .say(if why == Empty::TooShort { t.too_short } else { t.silent }, now);
                    None
                }
            },
        }
    })
    .flatten();
    if let Some(samples) = samples {
        submit(Input::Voice(samples));
    }
}

/// Send a request to the worker, after drive mode's consent if it needs it.
fn submit(input: Input) {
    let Some((s, t)) = with(|a| (a.s.clone(), a.t)) else {
        return;
    };
    if s.effective_mode() == Mode::Drive && !s.drive_allowed {
        if !drive_consent(None, t) {
            with(|a| a.fail(t.drive_off));
            return;
        }
        with(|a| {
            a.s.drive_allowed = true;
            a.save();
        });
    }
    with(|a| {
        let app = target_app(a.prev);
        let now = a.now();
        a.cancel.store(false, Ordering::SeqCst);
        a.asked += 1;
        let _ = a.tx.send(Cmd::Ask(Ask {
            input,
            settings: a.s.clone(),
            app,
        }));
        a.model.set(State::Thinking, now);
    });
}

fn stop() {
    with(|a| {
        if a.busy() {
            a.cancel.store(true, Ordering::SeqCst);
            let _ = a.tx.send(Cmd::Stop);
        }
    });
}

fn settings_saved(s: Settings) {
    with(|a| {
        a.s = s;
        a.save();
    });
}

fn open_settings() {
    let Some((hinst, t, s)) = with(|a| (a.hinst, a.t, a.s.clone())) else {
        return;
    };
    if let Err(e) = settings_ui::open(hinst, t, &s, settings_saved) {
        settings_ui::message_box(None, &e, "Freefall", false);
    }
}

fn set_mode(mode: Mode) {
    let Some((allowed, t)) = with(|a| (a.s.drive_allowed, a.t)) else {
        return;
    };
    if mode == Mode::Drive && !allowed && !drive_consent(None, t) {
        return;
    }
    with(|a| {
        if mode == Mode::Drive {
            a.s.drive_allowed = true;
        }
        a.s.mode = mode;
        a.save();
    });
}

/// The icon's menu: how to talk, the mode, Settings, Stop, Quit.
fn tray_menu(host: HWND) {
    let Some((t, mode, busy, hint)) = with(|a| (a.t, a.s.effective_mode(), a.busy(), a.hint())) else {
        return;
    };
    const SETTINGS: usize = 1;
    const STOP: usize = 2;
    const QUIT: usize = 3;
    const MODE: usize = 10;
    let modes = [Mode::Drive, Mode::Background, Mode::DryRun];
    let chosen = unsafe {
        let (Ok(menu), Ok(sub)) = (CreatePopupMenu(), CreatePopupMenu()) else {
            return;
        };
        let item = |m, flags, id: usize, s: &str| {
            let s = wide(s);
            let _ = AppendMenuW(m, flags, id, PCWSTR(s.as_ptr()));
        };
        item(menu, MF_STRING | MF_GRAYED, 0, hint);
        item(menu, MF_STRING | MF_GRAYED, 0, t.hint_stop);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        for (i, m) in modes.iter().enumerate() {
            let (name, what) = t.modes[i];
            let flags = if *m == mode { MF_STRING | MF_CHECKED } else { MF_STRING };
            item(sub, flags, MODE + i, &format!("{name} — {what}"));
        }
        item(menu, MF_STRING | MF_POPUP, sub.0 as usize, t.mode);
        item(menu, MF_STRING, SETTINGS, t.settings);
        if busy {
            item(menu, MF_STRING, STOP, t.stop);
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        item(menu, MF_STRING, QUIT, t.quit);
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        // The menu closes when the user clicks elsewhere only if its window
        // is in front.
        let _ = SetForegroundWindow(host);
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            p.x,
            p.y,
            None,
            host,
            None,
        )
        .0;
        let _ = PostMessageW(Some(host), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        id.max(0) as usize
    };
    match chosen {
        SETTINGS => open_settings(),
        STOP => stop(),
        QUIT => unsafe {
            let _ = PostMessageW(Some(host), WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        n if (MODE..MODE + 3).contains(&n) => set_mode(modes[n - MODE]),
        _ => {}
    }
}

fn quit(host: HWND) {
    settings_ui::close();
    let Some(worker) = with(|a| {
        a.cancel.store(true, Ordering::SeqCst);
        a.rec = None;
        if a.busy() {
            let _ = a.tx.send(Cmd::Stop);
        }
        let _ = a.tx.send(Cmd::Quit);
        // Nobody waits for a landing any more.
        a.landing.clear();
        a.overlay.hide();
        a.tray.remove();
        a.worker.take()
    }) else {
        return;
    };
    // The worker stops the brain; past this, the job object ends it anyway.
    if let Some(w) = worker {
        let end = Instant::now() + Duration::from_secs(4);
        while !w.is_finished() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    unsafe {
        let _ = DestroyWindow(host);
    }
}

/// The window in front changed: remember it unless it is the taskbar or
/// the desktop (out-of-context, so this runs on this thread).
unsafe extern "system" fn foreground(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    if hwnd.is_invalid() || is_shell(hwnd) {
        return;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid != 0 && pid != std::process::id() {
        with(|a| a.prev = Some((hwnd.0 as isize, pid)));
    }
}

/// The Drop's window: clicks reach it only over a button.
unsafe extern "system" fn drop_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_SETCURSOR => {
                if let Ok(hand) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(Some(hand));
                }
                LRESULT(1)
            }
            WM_LBUTTONDOWN => {
                match with(|a| a.hover).flatten() {
                    Some(Button::Stop) => stop(),
                    Some(b) => {
                        with(|a| {
                            let now = a.now();
                            a.model.answer_confirm(b == Button::Now, now);
                        });
                    }
                    None => {}
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// The hidden window behind it all: the icon, the keys, the frames, the
/// worker's events.
unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_TIMER if wp.0 == TIMER_FRAME => {
                if let Some(Some(send)) = with(|a| a.talk_check()) {
                    talk_end(send);
                }
                if let Some(Some(ms)) = with(|a| a.step()) {
                    SetTimer(Some(hwnd), TIMER_FRAME, ms, None);
                }
                LRESULT(0)
            }
            WM_HOTKEY if wp.0 as i32 == HOTKEY_TALK => {
                talk_start();
                LRESULT(0)
            }
            WM_EV => {
                let evs: Vec<Ev> = with(|a| a.events.try_iter().collect()).unwrap_or_default();
                for ev in evs {
                    with(|a| a.on_event(ev));
                }
                LRESULT(0)
            }
            WM_FLY => {
                // The next frame takes them; draw it now.
                with(|a| a.last_paint = 0.0);
                LRESULT(0)
            }
            WM_TRAY => {
                let what = (lp.0 & 0xFFFF) as u32;
                if what == WM_LBUTTONUP || what == WM_RBUTTONUP || what == WM_CONTEXTMENU {
                    tray_menu(hwnd);
                }
                LRESULT(0)
            }
            WM_AGAIN => {
                with(|a| {
                    let now = a.now();
                    let t = a.t;
                    a.model.say(t.already_running, now);
                });
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                with(|a| {
                    a.model.reduce_motion = reduce_motion();
                    // The taskbar may have moved: a new corner.
                    a.screen_at = -10.0;
                });
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_DISPLAYCHANGE => {
                with(|a| a.screen_at = -10.0);
                LRESULT(0)
            }
            WM_CLOSE => {
                quit(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = KillTimer(Some(hwnd), TIMER_FRAME);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => {
                if msg != 0 && with(|a| a.taskbar_created) == Some(msg) {
                    with(|a| a.tray.add_again());
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
    }
}

/// A crash says why, in a box and in `%LOCALAPPDATA%\Freefall\app.log`:
/// there is no console to print to.
fn report_panics() {
    std::panic::set_hook(Box::new(|info| {
        let text = format!("Freefall stopped: {info}");
        let dir = data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("app.log"), &text);
        settings_ui::message_box(None, &text, "Freefall", false);
    }));
}

/// How long a running older version has to quit (it stops its brain first).
const REPLACE_WAIT_MS: u32 = 10_000;

/// When the app running (its host window `host`) is another exe, ask it to
/// quit, as Quit in its menu does, and wait for it to end. True once it has:
/// this start goes on in its place.
fn replace_running(host: HWND) -> bool {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(host, Some(&mut pid)) };
    let read = |path: Option<PathBuf>| path.and_then(|p| std::fs::read(p).ok());
    let running = read(proc::exe_path(pid));
    let this = read(std::env::current_exe().ok());
    if pid == 0 || !update::replaces(running.as_deref(), this.as_deref()) {
        return false;
    }
    unsafe {
        let _ = PostMessageW(Some(host), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    proc::wait_for_exit(pid, REPLACE_WAIT_MS)
}

/// Run the app until the user quits it. `pack` is the brain packed at build
/// time (see build.rs). Returns the process's exit code.
pub fn run(pack: &'static [u8]) -> i32 {
    report_panics();
    unsafe {
        // One app per user session: a second start of the same exe tells
        // the first; a different exe (a new version) replaces it.
        let mutex = CreateMutexW(None, false, w!("Local\\Freefall.Drop"));
        if mutex.is_ok() && GetLastError() == ERROR_ALREADY_EXISTS {
            let host = FindWindowW(HOST, PCWSTR::null()).ok();
            if !host.is_some_and(replace_running) {
                if let Some(h) = host {
                    let _ = PostMessageW(Some(h), WM_AGAIN, WPARAM(0), LPARAM(0));
                }
                return 0;
            }
        }
        std::mem::forget(mutex);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let _ = job::end_children_with_this_process();
    let t = text::for_language(unsafe { GetUserDefaultUILanguage() });
    if let Err(e) = open(t, pack) {
        settings_ui::message_box(None, &e, "Freefall", false);
        return 1;
    }
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == WM_KEYDOWN && settings_ui::key(&msg) {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    0
}

/// Make the windows and the icon, take the keys, start the worker, and show
/// the Drop.
fn open(t: &'static Text, pack: &'static [u8]) -> Result<(), String> {
    let file = settings_file();
    let s = file
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|x| Settings::parse(&x))
        .unwrap_or_default();
    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?.into();
    let host = unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(host_proc),
            hInstance: hinst,
            lpszClassName: HOST,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(format!("window class: {}", std::io::Error::last_os_error()));
        }
        // Never shown: a top-level window (not message-only) still hears
        // that the taskbar came back.
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            HOST,
            w!("Freefall"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        )
        .map_err(|e| format!("window: {e}"))?
    };
    let overlay = Overlay::new(hinst, Some(drop_proc))?;

    // The talk keys: Ctrl+Space, else Ctrl+Shift+Space.
    let talk = unsafe {
        if RegisterHotKey(Some(host), HOTKEY_TALK, MOD_CONTROL | MOD_NOREPEAT, VK_SPACE.0 as u32).is_ok() {
            Talk::CtrlSpace
        } else if RegisterHotKey(
            Some(host),
            HOTKEY_TALK,
            MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
            VK_SPACE.0 as u32,
        )
        .is_ok()
        {
            Talk::CtrlShiftSpace
        } else {
            Talk::Nothing
        }
    };
    let tip = match talk {
        Talk::CtrlSpace => t.hint,
        Talk::CtrlShiftSpace => t.hint_alt,
        Talk::Nothing => t.hotkey_none,
    };
    let tray = Tray::add(host, WM_TRAY, &format!("Freefall: {tip}"));
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };

    // The worker: brain, session and backends, off this thread.
    let (tx, rx) = channel::<Cmd>();
    let (etx, events) = channel::<Ev>();
    let cancel = Arc::new(AtomicBool::new(false));
    let h = host.0 as isize;
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_default();
    let fly: Fly = Arc::new(move |x, y| {
        let token = NEXT_FLIGHT.fetch_add(1, Ordering::SeqCst);
        let (done, landed) = channel();
        if let Ok(mut f) = FLIGHTS.lock() {
            f.push((token, x, y, done));
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut c_void)), WM_FLY, WPARAM(0), LPARAM(0));
        }
        let _ = landed.recv_timeout(FLY_WAIT);
    });
    let parts = Parts {
        client_name: crate::CLIENT_NAME,
        text: t,
        brain: Box::new(Launcher::new(
            t,
            Box::new(|name: &str| cred::read(name)),
            pack,
            exe_dir,
            data_dir(),
            |url| WsTransport::connect(url, Duration::from_millis(500)).is_ok(),
        )),
        connect: Box::new(|url: &str| WsTransport::connect(url, Duration::from_secs(5))),
        backends: Box::new(|_, _| super::real_backends()),
        emit: Box::new(move |ev| {
            let _ = etx.send(ev);
            unsafe {
                let _ = PostMessageW(Some(HWND(h as *mut c_void)), WM_EV, WPARAM(0), LPARAM(0));
            }
        }),
        cancel: cancel.clone(),
        input_lost: hooks::lost,
        fly: Some(fly),
    };
    let worker = std::thread::Builder::new()
        .name("freefall-worker".into())
        .spawn(move || worker::run(parts, rx))
        .map_err(|e| e.to_string())?;
    drive::set_shield(overlay::shield);

    let mut pointer = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pointer);
    }
    let at = P::new(pointer.x as f64, pointer.y as f64);
    let corner = home();
    let screen = monitor_at(corner);
    let clock = Instant::now();
    let mut model = Model::new(at, screen.2, 0.0, t.drop);
    model.set_home(corner);
    model.reduce_motion = reduce_motion();
    // Hello: how to talk to it, long enough to be read after a start.
    match talk {
        Talk::CtrlSpace => model.say_for(t.hint, 0.0, 9.0),
        Talk::CtrlShiftSpace => model.say_for(t.hotkey_taken, 0.0, 9.0),
        Talk::Nothing => {
            model.set(State::Error, 0.0);
            model.say_for(t.hotkey_none, 0.0, 9.0);
        }
    }
    let v = s.vendor();
    let needs_key = s.brain_url.trim().is_empty() && v.key_env.is_some_and(|n| cred::read(n).is_none());
    let prev = unsafe {
        let fg = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        (pid != 0 && pid != std::process::id()).then_some((fg.0 as isize, pid))
    };
    APP.with(|cell| {
        *cell.borrow_mut() = Some(App {
            hinst,
            t,
            s,
            file,
            overlay,
            glyphs: Glyphs::new(),
            model,
            tray,
            clock,
            talk,
            rec: None,
            asked: 0,
            finished: 0,
            tx,
            events,
            cancel,
            worker: Some(worker),
            landing: HashMap::new(),
            prev,
            pointer,
            moved_at: 0.0,
            last_paint: -1.0,
            rest_painted: None,
            tick_ms: 10,
            hover: None,
            screen,
            screen_at: 0.0,
            taskbar_created,
        })
    });
    unsafe {
        SetTimer(Some(host), TIMER_FRAME, 10, None);
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(foreground),
            0,
            0,
            WINEVENT_SKIPOWNPROCESS,
        );
    }
    if needs_key {
        // First run: pick the AI and paste its key before anything else.
        open_settings();
    }
    Ok(())
}
