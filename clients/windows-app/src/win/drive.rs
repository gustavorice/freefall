//! Drive mode: the real pointer and keyboard, through SendInput, like a
//! person at the computer. Only with the user's consent (the app's Drive
//! switch). Every event carries `EVENT_TAG`, so the hooks tell it from the
//! user's own input, and the user's own input wins: the batch stops at the
//! next event and whatever the agent holds is let go.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use freefall_client_core::lines::Button;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::safety::EVENT_TAG;
use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBD_EVENT_FLAGS, KEYBDINPUT, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEINPUT, MapVirtualKeyExW, MapVirtualKeyW,
    SendInput, ToUnicodeEx, VIRTUAL_KEY, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL,
};

use super::{clip, hooks};
use crate::keys::{
    self, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MODIFIER_VKS, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, Record, VirtualScreen,
};

/// Pauses that let an app see the hover before a press, and the press
/// before its release; typing key by key paces itself per character, and
/// longer after a word, where an editor's spellcheck and autocorrect run.
const AFTER_MOVE: Duration = Duration::from_millis(25);
const AFTER_BUTTON: Duration = Duration::from_millis(30);
const AFTER_KEY: Duration = Duration::from_millis(8);
const AFTER_CHAR: Duration = Duration::from_millis(12);
const AFTER_WORD: Duration = Duration::from_millis(45);
/// A character with no key of its own goes as a Unicode packet, and the app
/// in front reads it before the next one: its thread answers a message (at
/// most this long when it is busy), then a moment more.
const PACKET_ANSWER_MS: u32 = 250;
const AFTER_PACKET: Duration = Duration::from_millis(40);
/// After Ctrl+V the window in front reads the clipboard: its thread answers
/// a message (at most this long when it is busy), then a moment more for
/// apps that read a paste asynchronously, before the user's clipboard goes
/// back.
const PASTE_ANSWER_MS: u32 = 1000;
const PASTE_SETTLE: Duration = Duration::from_millis(600);
const VK_CAPITAL: i32 = 0x14;
/// A drag glides in steps, so apps see it start and follow it.
const DRAG_STEPS: i32 = 12;
const DRAG_STEP: Duration = Duration::from_millis(12);
/// How long the user's own Shift, Ctrl, Alt or Windows key may hold back the
/// start of a batch (with one held, a click would become a shortcut).
const MODIFIER_WAIT: Duration = Duration::from_millis(800);

pub const INTERRUPTED: &str = "bad_command: interrupted by the user's input";
pub const LOCKS: &str = "bad_command: win+l locks the computer, never press it (ctrl+l is a browser's address bar)";

/// The app's bar stays above every window and out of the agent's
/// screenshots, so a click the agent aims at what it sees could land on it:
/// the bar steps aside when the pointer is about to move onto it.
static SHIELD: OnceLock<fn(i32, i32)> = OnceLock::new();

/// `f` gets every point (physical pixels) drive mode moves the pointer to,
/// before it moves there. Once per process.
pub fn set_shield(f: fn(i32, i32)) {
    let _ = SHIELD.set(f);
}

#[derive(Default)]
pub struct Drive {
    /// Keys the agent holds down: name, virtual key, extended.
    keys: Vec<(String, u16, bool)>,
    buttons: Vec<Button>,
}

impl Drive {
    pub fn new() -> Self {
        Drive::default()
    }

    /// Post one batch. Returns `observed.via`.
    pub fn post(&mut self, events: &[PlannedEvent]) -> Result<&'static str, String> {
        let screen = virtual_screen();
        let layout = foreground_layout();
        let resolve = |c: char| layout_key(c, layout);
        // Every event converts before the first one is posted: a bad key
        // fails the batch with nothing half done.
        let mut batch = Vec::with_capacity(events.len());
        for e in events {
            batch.push((e, keys::records_with(std::slice::from_ref(e), screen, &resolve)?));
        }
        let held: Vec<u16> = self.keys.iter().map(|(_, vk, _)| *vk).collect();
        let all: Vec<Record> = batch.iter().flat_map(|(_, r)| r.iter().cloned()).collect();
        if keys::locks_the_computer(&held, &all) {
            return Err(LOCKS.into());
        }
        self.wait_for_user_modifiers()?;
        let seen = hooks::takeovers();
        for (e, records) in batch {
            if let PlannedEvent::MouseMove { x, y } = e
                && let Some(shield) = SHIELD.get()
            {
                shield(x.round() as i32, y.round() as i32);
            }
            if let PlannedEvent::MouseMove { .. } = e
                && !self.buttons.is_empty()
                && let [Record::Mouse { dx, dy, .. }] = records.as_slice()
            {
                self.glide(screen, *dx, *dy, seen)?;
            }
            if let PlannedEvent::Unicode { text } = e {
                if !(keys::types_by_paste(text, !self.keys.is_empty()) && self.paste(text, seen)?) {
                    self.type_keys(text, layout, seen)?;
                }
                continue;
            }
            for r in &records {
                self.check(seen)?;
                match r {
                    Record::Sleep { ms } => self.sleep(Duration::from_millis(*ms), seen)?,
                    _ => send(std::slice::from_ref(r))?,
                }
            }
            self.track(e, &records);
            std::thread::sleep(match e {
                PlannedEvent::MouseMove { .. } => AFTER_MOVE,
                PlannedEvent::MouseDown { .. } | PlannedEvent::MouseUp { .. } => AFTER_BUTTON,
                _ => AFTER_KEY,
            });
        }
        Ok("sendinput")
    }

    /// Type `text` with one paste (Ctrl+V), whatever the user had on the
    /// clipboard put back after ([`clip`]). Ok(false): the clipboard cannot
    /// be saved (another app holds it, or it cannot be read whole): the
    /// caller types key by key.
    fn paste(&mut self, text: &str, seen: u64) -> Result<bool, String> {
        self.check(seen)?;
        let Ok(saved) = clip::save() else {
            return Ok(false);
        };
        let seq = match clip::set_text(&keys::clipboard_units(text)) {
            Ok(seq) => seq,
            Err(_) => {
                let _ = clip::restore(saved, None);
                return Ok(false);
            }
        };
        let chord = [("ctrl", false), ("v", false), ("v", true), ("ctrl", true)].map(|(key, up)| {
            let key = key.to_string();
            if up {
                PlannedEvent::KeyUp { key }
            } else {
                PlannedEvent::KeyDown { key }
            }
        });
        // Each key is tracked as it goes down, so a takeover mid-chord lets
        // go of Ctrl instead of leaving it held.
        let screen = virtual_screen();
        let mut pressed = 0;
        let mut sent = Ok(());
        for e in &chord {
            sent = keys::records(std::slice::from_ref(e), screen).and_then(|records| {
                self.check(seen)?;
                send(&records)?;
                self.track(e, &records);
                Ok(())
            });
            if sent.is_err() {
                break;
            }
            pressed += 1;
            std::thread::sleep(AFTER_KEY);
        }
        if pressed >= 2 {
            // V went down with Ctrl held: the app may be reading the clipboard.
            wait_for_window(PASTE_ANSWER_MS);
            std::thread::sleep(PASTE_SETTLE);
        }
        let _ = clip::restore(saved, Some(seq));
        sent.map(|()| true)
    }

    /// Type `text` key by key, each character as one SendInput call: by its
    /// own key where the keyboard layout has one ([`typing_key`]), as an app
    /// reads a person typing; else as a Unicode packet, which the app in
    /// front reads before the next one (an app that lags, like the Windows
    /// 11 Notepad behind its spellcheck, reads a queue of packets as one
    /// character repeated). While the agent holds a key, all of it goes as
    /// packets: a real key would make a shortcut with the held one.
    fn type_keys(&mut self, text: &str, layout: HKL, seen: u64) -> Result<(), String> {
        let caps = unsafe { GetKeyState(VK_CAPITAL) } & 1 != 0;
        let holding = !self.keys.is_empty();
        for c in text.replace("\r\n", "\n").chars() {
            self.check(seen)?;
            let key = if holding { None } else { typing_key(c, layout, caps) };
            send(&if holding {
                keys::packet_records(c)
            } else {
                keys::char_records(c, key)
            })?;
            if key.is_none() && !c.is_control() {
                wait_for_window(PACKET_ANSWER_MS);
                std::thread::sleep(AFTER_PACKET);
            } else {
                std::thread::sleep(if keys::ends_a_word(c) { AFTER_WORD } else { AFTER_CHAR });
            }
        }
        Ok(())
    }

    /// The keys and buttons the agent holds now (`shift`, `mouse_left`).
    pub fn held(&self) -> Vec<String> {
        let buttons = self.buttons.iter().map(|b| format!("mouse_{}", button_name(*b)));
        buttons
            .chain(self.keys.iter().map(|(name, _, _)| name.clone()))
            .collect()
    }

    /// Let go of every key and button the agent holds, last pressed first.
    /// Returns their names (`shift`, `mouse_left`).
    pub fn release_all(&mut self) -> Vec<String> {
        let mut names = Vec::new();
        for b in std::mem::take(&mut self.buttons) {
            let _ = send(&[Record::Mouse {
                dx: 0,
                dy: 0,
                data: 0,
                flags: button_up(b),
            }]);
            names.push(format!("mouse_{}", button_name(b)));
        }
        while let Some((name, vk, extended)) = self.keys.pop() {
            let flags = KEYEVENTF_KEYUP | if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
            let _ = send(&[Record::Key { vk, scan: 0, flags }]);
            names.push(name);
        }
        names
    }

    /// Stop the batch if the user took over since it started, letting go of
    /// what the agent holds.
    fn check(&mut self, seen: u64) -> Result<(), String> {
        if hooks::takeovers() != seen {
            self.release_all();
            return Err(INTERRUPTED.into());
        }
        Ok(())
    }

    fn sleep(&mut self, d: Duration, seen: u64) -> Result<(), String> {
        let end = Instant::now() + d;
        while Instant::now() < end {
            self.check(seen)?;
            std::thread::sleep(
                end.saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(20)),
            );
        }
        Ok(())
    }

    /// With a button down, move in steps from where the pointer is.
    fn glide(&mut self, screen: VirtualScreen, dx: i32, dy: i32, seen: u64) -> Result<(), String> {
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) }.is_err() {
            return Ok(());
        }
        let (Ok(x0), Ok(y0)) = (
            keys::absolute(p.x as f64, screen[0], screen[2]),
            keys::absolute(p.y as f64, screen[1], screen[3]),
        ) else {
            return Ok(());
        };
        let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        for i in 1..DRAG_STEPS {
            self.check(seen)?;
            let x = x0 + (dx - x0) * i / DRAG_STEPS;
            let y = y0 + (dy - y0) * i / DRAG_STEPS;
            send(&[Record::Mouse {
                dx: x,
                dy: y,
                data: 0,
                flags,
            }])?;
            std::thread::sleep(DRAG_STEP);
        }
        Ok(())
    }

    /// Remember what a posted event left down (`records` are its own).
    fn track(&mut self, e: &PlannedEvent, records: &[Record]) {
        match (e, records) {
            (PlannedEvent::KeyDown { key }, [Record::Key { vk, flags, .. }]) => {
                if !self.keys.iter().any(|(k, ..)| k == key) {
                    self.keys.push((key.clone(), *vk, flags & KEYEVENTF_EXTENDEDKEY != 0));
                }
            }
            (PlannedEvent::KeyUp { key }, _) => self.keys.retain(|(k, ..)| k != key),
            (PlannedEvent::MouseDown { button }, _) if !self.buttons.contains(button) => self.buttons.push(*button),
            (PlannedEvent::MouseUp { button }, _) => self.buttons.retain(|b| b != button),
            _ => {}
        }
    }

    /// Wait (briefly) for the user to let go of Shift, Ctrl, Alt and the
    /// Windows keys. A modifier the agent holds itself (`hold shift`) does
    /// not count.
    fn wait_for_user_modifiers(&self) -> Result<(), String> {
        let end = Instant::now() + MODIFIER_WAIT;
        while MODIFIER_VKS.iter().any(|vk| self.user_holds(*vk)) {
            if Instant::now() >= end {
                return Err("bad_command: a Shift, Ctrl, Alt or Windows key is held down".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    fn user_holds(&self, vk: u16) -> bool {
        let family: &[u16] = match vk {
            0x10 => &[0x10, 0xA0, 0xA1],
            0x11 => &[0x11, 0xA2, 0xA3],
            0x12 => &[0x12, 0xA4, 0xA5],
            _ => std::slice::from_ref(&vk),
        };
        if self.keys.iter().any(|(_, held, _)| family.contains(held)) {
            return false;
        }
        unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 }
    }
}

impl Drop for Drive {
    /// Never leave a key or button down behind.
    fn drop(&mut self) {
        self.release_all();
    }
}

fn button_name(b: Button) -> &'static str {
    match b {
        Button::Left => "left",
        Button::Right => "right",
        Button::Middle => "middle",
    }
}

fn button_up(b: Button) -> u32 {
    match b {
        Button::Left => 0x0004,
        Button::Right => 0x0010,
        Button::Middle => 0x0040,
    }
}

/// Let the window in front catch up: its thread answers a message (at most
/// `ms` when it is busy).
fn wait_for_window(ms: u32) {
    let window = unsafe { GetForegroundWindow() };
    if !window.is_invalid() {
        let mut answer = 0usize;
        unsafe {
            SendMessageTimeoutW(
                window,
                WM_NULL,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                ms,
                Some(&mut answer),
            )
        };
    }
}

/// [`typing_key`] on the keyboard layout of the window in front, with Caps
/// Lock as it is.
pub fn key_for(c: char) -> Option<(u16, bool)> {
    typing_key(c, foreground_layout(), unsafe { GetKeyState(VK_CAPITAL) } & 1 != 0)
}

/// The key that types `c` on `layout`, and whether Shift goes with it; None
/// when no key types it alone (it needs AltGr, or a dead key then a
/// letter), so it goes as a Unicode packet. The key is checked to type
/// exactly `c` with Caps Lock as it is, and not to be a dead key, which
/// would change the next letter.
fn typing_key(c: char, layout: HKL, caps: bool) -> Option<(u16, bool)> {
    if c.is_control() {
        return None;
    }
    let mut units = [0u16; 2];
    let [unit] = c.encode_utf16(&mut units) else {
        return None;
    };
    let r = unsafe { VkKeyScanExW(*unit, layout) };
    if r == -1 {
        return None;
    }
    let (vk, mods) = (r as u16 & 0xff, (r as u16) >> 8);
    if mods & !1 != 0 {
        return None; // Ctrl or Alt (AltGr): a shortcut in some apps
    }
    // Shift as the layout has it, or the other way round under Caps Lock.
    [mods & 1 != 0, mods & 1 == 0]
        .into_iter()
        .find(|&shift| key_types(vk, shift, caps, layout) == Some(c))
        .map(|shift| (vk, shift))
}

/// What pressing `vk` (with Shift, under Caps Lock) types on `layout`: one
/// character, or None for a dead key or anything else.
fn key_types(vk: u16, shift: bool, caps: bool, layout: HKL) -> Option<char> {
    let mut state = [0u8; 256];
    if shift {
        state[0x10] = 0x80;
        state[keys::VK_LSHIFT as usize] = 0x80;
    }
    if caps {
        state[VK_CAPITAL as usize] = 0x01;
    }
    let scan = unsafe { MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_VSC, Some(layout)) };
    let mut out = [0u16; 4];
    // Flag 4: leave the keyboard state as it is (no dead key left pending).
    let n = unsafe { ToUnicodeEx(vk as u32, scan, &state, &mut out, 4, Some(layout)) };
    if n == 1 { char::from_u32(out[0] as u32) } else { None }
}

/// The virtual desktop in physical pixels (the process is per-monitor DPI
/// aware): `[x, y, width, height]`.
fn virtual_screen() -> VirtualScreen {
    unsafe {
        [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ]
    }
}

/// The keyboard layout of the window in front, which is where keys go.
fn foreground_layout() -> HKL {
    unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None)) }
}

/// The virtual key of a punctuation key on `layout`, refused when the
/// character needs Shift, Ctrl or AltGr there: `type` is the way to write it.
fn layout_key(c: char, layout: HKL) -> Result<u16, String> {
    let mut units = [0u16; 2];
    let [unit] = c.encode_utf16(&mut units) else {
        return Err(format!("bad_command: key {c:?} is not a keyboard key; use type"));
    };
    let r = unsafe { VkKeyScanExW(*unit, layout) };
    if r == -1 {
        return Err(format!(
            "bad_command: key {c:?} is not on this keyboard layout; use type"
        ));
    }
    if (r as u16) >> 8 != 0 {
        return Err(format!(
            "bad_command: key {c:?} needs Shift, Ctrl or AltGr on this keyboard layout; use type"
        ));
    }
    Ok(r as u16 & 0xff)
}

/// Post records as one SendInput call, each tagged as the agent's.
fn send(records: &[Record]) -> Result<(), String> {
    let inputs: Vec<INPUT> = records
        .iter()
        .filter_map(|r| match *r {
            Record::Mouse { dx, dy, data, flags } => Some(INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx,
                        dy,
                        mouseData: data as u32,
                        dwFlags: MOUSE_EVENT_FLAGS(flags),
                        time: 0,
                        dwExtraInfo: EVENT_TAG as usize,
                    },
                },
            }),
            Record::Key { vk, scan, flags } => {
                // The scan code too: some apps read it instead of the virtual key.
                let scan = if flags & KEYEVENTF_UNICODE != 0 {
                    scan
                } else {
                    unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 }
                };
                Some(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(vk),
                            wScan: scan,
                            dwFlags: KEYBD_EVENT_FLAGS(flags),
                            time: 0,
                            dwExtraInfo: EVENT_TAG as usize,
                        },
                    },
                })
            }
            Record::Sleep { .. } => None,
        })
        .collect();
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err("input_refused: Windows did not take the input (an app running as administrator, or the lock screen, is in front)".into());
    }
    Ok(())
}
