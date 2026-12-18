//! Esc twice and user takeover: low-level keyboard and mouse hooks
//! (WH_KEYBOARD_LL, WH_MOUSE_LL) on their own thread, which runs the message
//! loop the hooks need. They see the user's input whichever app has the
//! focus, and only report it: nothing is blocked or changed.
//!
//! The hooks are process-wide, so one monitor runs at a time; a second one
//! takes the events over, and the first then reports Esc twice.
//!
//! [`takeovers`] counts the signs that the user took over, so drive mode can
//! stop in the middle of a batch instead of at the next command.
//!
//! A watchdog checks the hooks still see the user's input: Windows silently
//! removes a hook that answers too slowly, and hooks never see input to a
//! window running as administrator, the UAC prompt or the lock screen. When
//! input arrives that the hooks missed, the monitor reports Esc twice: a
//! session must not run on without its stop key.

use std::mem::size_of;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use freefall_client_core::safety::{EVENT_TAG, UserEvent, UserEventKind};
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, KillTimer, MSG, MSLLHOOKSTRUCT, PostThreadMessageW,
    SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

const VK_ESCAPE: u32 = 0x1B;
/// Pointer motion is reported at most this often.
const MOTION_EVERY: Duration = Duration::from_millis(40);
/// Three motion reports within this window are the user moving the pointer,
/// not a bump of the desk (the same rule as the session's arbiter).
const MOVE_WINDOW: Duration = Duration::from_millis(250);
/// A key-down within this long of the last one for the same key, with no
/// key-up between, is auto-repeat. Longer, it is a new press: a key-up the
/// hooks missed (released over an administrator window) expires.
const REPEAT_GAP: Duration = Duration::from_millis(1000);
/// The watchdog's period, how far the system's last input may run ahead of
/// what the hooks saw (time stamps differ by a tick), and for how long.
const WATCH_EVERY_MS: u32 = 250;
const WATCH_SLACK_MS: u32 = 100;
const WATCH_GRACE: Duration = Duration::from_millis(500);

/// The time stamp (ms ticks) of the latest event the hooks saw, any event.
static LAST_SEEN: AtomicU32 = AtomicU32::new(0);
/// The watchdog stopped a monitor: the hooks missed the user's input.
static LOST: AtomicBool = AtomicBool::new(false);

/// Whether the last monitor stopped because the hooks missed the user's
/// input (an administrator window or the lock screen in front, or Windows
/// removed the hooks), rather than for Esc twice.
pub fn lost() -> bool {
    LOST.load(Ordering::SeqCst)
}

/// Bumped on every sign the user took over: a key or button pressed, a
/// scroll, the pointer moved. Agent input (tagged `EVENT_TAG`) never counts.
static TAKEOVERS: AtomicU64 = AtomicU64::new(0);

/// How many times the user has taken over since the process started: drive
/// mode compares it before each event it posts.
pub fn takeovers() -> u64 {
    TAKEOVERS.load(Ordering::SeqCst)
}

/// Where the hook procedures send events, and what they need to remember.
struct Sink {
    /// Which monitor this is: a monitor's thread clears only its own sink.
    id: u64,
    tx: Sender<UserEvent>,
    start: Instant,
    /// When each key went down (cleared on key-up): a key-down soon after is
    /// auto-repeat, not a press.
    down: [Option<Instant>; 256],
    last_motion: Option<Instant>,
    /// The user's recent motion reports, for the takeover count.
    moves: Vec<Instant>,
}

static SINK: Mutex<Option<Sink>> = Mutex::new(None);
static NEXT_SINK: AtomicU64 = AtomicU64::new(1);

fn emit(kind: UserEventKind, tag: usize, vk: Option<u32>, time: u32) {
    LAST_SEEN.store(time, Ordering::SeqCst);
    let Ok(mut guard) = SINK.lock() else { return };
    let Some(s) = guard.as_mut() else { return };
    match (kind, vk) {
        (UserEventKind::KeyDown { escape }, Some(vk)) => {
            let now = Instant::now();
            let last = &mut s.down[(vk & 0xff) as usize];
            // Esc always counts: a held Esc stopping everything is safe, a
            // filtered one is not.
            let repeat = !escape && last.is_some_and(|t| now.duration_since(t) < REPEAT_GAP);
            *last = Some(now);
            if repeat {
                return;
            }
        }
        (UserEventKind::KeyUp, Some(vk)) => s.down[(vk & 0xff) as usize] = None,
        (UserEventKind::MouseMove, _) => {
            let now = Instant::now();
            if s.last_motion.is_some_and(|t| now.duration_since(t) < MOTION_EVERY) {
                return;
            }
            s.last_motion = Some(now);
        }
        _ => {}
    }
    if tag != EVENT_TAG as usize {
        let took_over = match kind {
            UserEventKind::KeyDown { .. } | UserEventKind::MouseDown | UserEventKind::Scroll => true,
            UserEventKind::MouseMove => {
                let now = Instant::now();
                s.moves.retain(|t| now.duration_since(*t) <= MOVE_WINDOW);
                s.moves.push(now);
                s.moves.len() >= 3
            }
            UserEventKind::KeyUp | UserEventKind::MouseUp => false,
        };
        if took_over {
            TAKEOVERS.fetch_add(1, Ordering::SeqCst);
        }
    }
    let _ = s.tx.send(UserEvent {
        kind,
        tag: tag as i64,
        t: s.start.elapsed().as_secs_f64(),
    });
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let kind = match wparam.0 as u32 {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(UserEventKind::KeyDown {
                escape: k.vkCode == VK_ESCAPE,
            }),
            WM_KEYUP | WM_SYSKEYUP => Some(UserEventKind::KeyUp),
            _ => None,
        };
        if let Some(kind) = kind {
            emit(kind, k.dwExtraInfo, Some(k.vkCode), k.time);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let kind = match wparam.0 as u32 {
            WM_MOUSEMOVE => Some(UserEventKind::MouseMove),
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => Some(UserEventKind::MouseDown),
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => Some(UserEventKind::MouseUp),
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => Some(UserEventKind::Scroll),
            _ => None,
        };
        if let Some(kind) = kind {
            emit(kind, m.dwExtraInfo, None, m.time);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The system's last input time stamp (ms ticks), whoever saw it.
fn last_input() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe { GetLastInputInfo(&mut info) }.as_bool().then_some(info.dwTime)
}

/// The watchdog: has the system had input the hooks did not see, for longer
/// than the grace period?
fn missed(since: &mut Option<Instant>) -> bool {
    let Some(system) = last_input() else { return false };
    let seen = LAST_SEEN.load(Ordering::SeqCst);
    if (system.wrapping_sub(seen) as i32) <= WATCH_SLACK_MS as i32 {
        *since = None;
        return false;
    }
    since.get_or_insert_with(Instant::now).elapsed() >= WATCH_GRACE
}

/// The user's input, from the hooks' thread.
pub struct InputMonitor {
    rx: Receiver<UserEvent>,
    thread: u32,
    gone: bool,
}

impl InputMonitor {
    pub fn start() -> Result<InputMonitor, String> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();
        let id = NEXT_SINK.fetch_add(1, Ordering::Relaxed);
        std::thread::Builder::new()
            .name("freefall-input".into())
            .spawn(move || {
                // Replacing an earlier monitor's sink drops its sender: that
                // monitor reports Esc twice.
                if let Ok(mut s) = SINK.lock() {
                    *s = Some(Sink {
                        id,
                        tx,
                        start: Instant::now(),
                        down: [None; 256],
                        last_motion: None,
                        moves: Vec::new(),
                    });
                }
                unsafe {
                    // A hook that answers too slowly is removed by Windows
                    // without a word, and Esc twice with it: this thread
                    // only waits for input, so it may run first.
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
                    let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
                    let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module, 0);
                    let pointer = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module, 0);
                    match (&keys, &pointer) {
                        (Ok(_), Ok(_)) => {
                            LOST.store(false, Ordering::SeqCst);
                            LAST_SEEN.store(last_input().unwrap_or(0), Ordering::SeqCst);
                            let timer = SetTimer(None, 0, WATCH_EVERY_MS, None);
                            let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                            let mut msg = MSG::default();
                            let mut missed_since: Option<Instant> = None;
                            // The hooks run inside GetMessage; WM_QUIT ends the loop.
                            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                                if msg.message == WM_TIMER && missed(&mut missed_since) {
                                    LOST.store(true, Ordering::SeqCst);
                                    break;
                                }
                            }
                            let _ = KillTimer(None, timer);
                        }
                        _ => {
                            let e = keys
                                .as_ref()
                                .err()
                                .or(pointer.as_ref().err())
                                .map(|e| e.to_string())
                                .unwrap_or_default();
                            let _ = ready_tx.send(Err(format!("low-level input hooks refused: {e}")));
                        }
                    }
                    for h in [keys, pointer].into_iter().flatten() {
                        let _ = UnhookWindowsHookEx(h);
                    }
                }
                // Dropping the sender tells the monitor its watcher is gone.
                if let Ok(mut s) = SINK.lock()
                    && s.as_ref().is_some_and(|k| k.id == id)
                {
                    *s = None;
                }
            })
            .map_err(|e| format!("input thread: {e}"))?;
        let thread = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "the input hooks did not start".to_string())??;
        Ok(InputMonitor {
            rx,
            thread,
            gone: false,
        })
    }
}

impl Drop for InputMonitor {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

impl InputMonitor {
    /// The user's input since the last poll, for `Client::set_user_monitor`.
    /// When the hooks stop, Esc twice, once: the session must not run on
    /// without its stop key.
    pub fn poll(&mut self) -> Vec<UserEvent> {
        let mut out = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(e) => out.push(e),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !self.gone {
                        self.gone = true;
                        let esc = UserEvent {
                            kind: UserEventKind::KeyDown { escape: true },
                            tag: 0,
                            t: f64::MAX / 2.0,
                        };
                        out.extend([esc, esc]);
                    }
                    break;
                }
            }
        }
        out
    }
}
