//! Esc twice and user takeover: low-level keyboard and mouse hooks
//! (WH_KEYBOARD_LL, WH_MOUSE_LL) on their own thread, which runs the message
//! loop the hooks need. They see the user's input whichever app has the
//! focus, and only report it: nothing is blocked or changed.
//!
//! The hooks are process-wide, so one monitor runs at a time; a second one
//! takes the events over, and the first then reports Esc twice.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use freefall_client_core::backend::Monitor;
use freefall_client_core::safety::{UserEvent, UserEventKind};
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

const VK_ESCAPE: u32 = 0x1B;
/// Pointer motion is reported at most this often.
const MOTION_EVERY: Duration = Duration::from_millis(40);

/// Where the hook procedures send events, and what they need to remember.
struct Sink {
    /// Which monitor this is: a monitor's thread clears only its own sink.
    id: u64,
    tx: Sender<UserEvent>,
    start: Instant,
    /// Keys down now: a key-down for one of them is auto-repeat, not a press.
    down: [bool; 256],
    last_motion: Option<Instant>,
}

static SINK: Mutex<Option<Sink>> = Mutex::new(None);
static NEXT_SINK: AtomicU64 = AtomicU64::new(1);

fn emit(kind: UserEventKind, tag: usize, vk: Option<u32>) {
    let Ok(mut guard) = SINK.lock() else { return };
    let Some(s) = guard.as_mut() else { return };
    match (kind, vk) {
        (UserEventKind::KeyDown { .. }, Some(vk)) => {
            let held = &mut s.down[(vk & 0xff) as usize];
            if *held {
                return;
            }
            *held = true;
        }
        (UserEventKind::KeyUp, Some(vk)) => s.down[(vk & 0xff) as usize] = false,
        (UserEventKind::MouseMove, _) => {
            let now = Instant::now();
            if s.last_motion.is_some_and(|t| now.duration_since(t) < MOTION_EVERY) {
                return;
            }
            s.last_motion = Some(now);
        }
        _ => {}
    }
    let _ = s.tx.send(UserEvent { kind, tag: tag as i64, t: s.start.elapsed().as_secs_f64() });
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let kind = match wparam.0 as u32 {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(UserEventKind::KeyDown { escape: k.vkCode == VK_ESCAPE }),
            WM_KEYUP | WM_SYSKEYUP => Some(UserEventKind::KeyUp),
            _ => None,
        };
        if let Some(kind) = kind {
            emit(kind, k.dwExtraInfo, Some(k.vkCode));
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
            emit(kind, m.dwExtraInfo, None);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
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
                    *s = Some(Sink { id, tx, start: Instant::now(), down: [false; 256], last_motion: None });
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
                            let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                            let mut msg = MSG::default();
                            // The hooks run inside GetMessage; WM_QUIT ends the loop.
                            while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
                        }
                        _ => {
                            let e = keys.as_ref().err().or(pointer.as_ref().err()).map(|e| e.to_string()).unwrap_or_default();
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
        let thread = ready_rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "the input hooks did not start".to_string())??;
        Ok(InputMonitor { rx, thread, gone: false })
    }
}

impl Drop for InputMonitor {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

impl Monitor for InputMonitor {
    /// When the hooks stop, Esc twice, once: the session must not run on
    /// without its stop key.
    fn poll(&mut self) -> Vec<UserEvent> {
        let mut out = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(e) => out.push(e),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !self.gone {
                        self.gone = true;
                        let esc = UserEvent { kind: UserEventKind::KeyDown { escape: true }, tag: 0, t: f64::MAX / 2.0 };
                        out.extend([esc, esc]);
                    }
                    break;
                }
            }
        }
        out
    }
}
