//! Key names to Windows virtual-key codes, and planned events to SendInput
//! records. Pure: no Win32 calls, so it is tested on any OS.
//!
//! Ported from the Windows port in the aievolutionpl/Voice-control-agent fork
//! of Freefall, file `src/freefall/act/windows.py`, MIT licensed
//! (<https://github.com/aievolutionpl/Voice-control-agent/blob/main/LICENSE>):
//! the virtual-key table, extended keys,
//! the 65536-unit absolute pointer mapping, Unicode typing as UTF-16 units and
//! the wheel range check.
//!
//! SendInput posts system input: it moves the user's pointer and goes to the
//! foreground window. Freefall uses it only in drive mode. Background mode
//! acts through UI Automation patterns on the bound target instead.

use freefall_client_core::lines::Button;
use freefall_client_core::plan::PlannedEvent;

pub const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
pub const KEYEVENTF_KEYUP: u32 = 0x0002;
pub const KEYEVENTF_UNICODE: u32 = 0x0004;
pub const MOUSEEVENTF_MOVE: u32 = 0x0001;
pub const MOUSEEVENTF_WHEEL: u32 = 0x0800;
pub const MOUSEEVENTF_HWHEEL: u32 = 0x1000;
pub const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;
pub const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
pub const WHEEL_DELTA: i64 = 120;

/// Shift, Ctrl, Alt, left and right Windows keys: input must not start while
/// the user holds one, or plain input would become a different shortcut.
pub const MODIFIER_VKS: [u16; 5] = [0x10, 0x11, 0x12, 0x5B, 0x5C];

const NAMED: &[(&str, u16)] = &[
    ("delete", 0x08), ("backspace", 0x08), ("tab", 0x09), ("return", 0x0D), ("enter", 0x0D),
    ("capslock", 0x14), ("escape", 0x1B), ("esc", 0x1B), ("space", 0x20), ("pageup", 0x21),
    ("pagedown", 0x22), ("end", 0x23), ("home", 0x24), ("left", 0x25), ("up", 0x26), ("right", 0x27),
    ("down", 0x28), ("forwarddelete", 0x2E), ("help", 0x2F), ("cmd", 0x5B), ("win", 0x5B),
    ("rightcmd", 0x5C), ("shift", 0xA0), ("rightshift", 0xA1), ("control", 0xA2), ("ctrl", 0xA2),
    ("rightcontrol", 0xA3), ("option", 0xA4), ("alt", 0xA4), ("rightoption", 0xA5), ("mute", 0xAD),
    ("volumedown", 0xAE), ("volumeup", 0xAF),
];

const EXTENDED: &[&str] = &[
    "pageup", "pagedown", "end", "home", "left", "up", "right", "down", "forwarddelete", "cmd", "win",
    "rightcmd", "rightcontrol", "rightoption", "mute", "volumedown", "volumeup",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Vk {
    Code(u16),
    /// Punctuation: the code depends on the target window's keyboard layout
    /// (VkKeyScanExW). The real backend resolves it and must refuse a key
    /// that would need extra modifiers.
    NeedsLayout(char),
}

pub fn virtual_key(key: &str) -> Result<Vk, String> {
    let k = key.to_ascii_lowercase();
    if let Some((_, vk)) = NAMED.iter().find(|(n, _)| *n == k) {
        return Ok(Vk::Code(*vk));
    }
    if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u16>().ok())
        && (1..=12).contains(&n)
    {
        return Ok(Vk::Code(0x70 + n - 1));
    }
    let mut chars = k.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => Ok(Vk::Code(c.to_ascii_uppercase() as u16)),
        (Some(c), None) => Ok(Vk::NeedsLayout(c)),
        _ => Err(format!("unsupported Windows key: {key}")),
    }
}

pub fn is_extended(key: &str) -> bool {
    EXTENDED.contains(&key.to_ascii_lowercase().as_str())
}

/// A global pixel to SendInput's 0..65535 absolute space over the virtual
/// desktop (`origin`, `size` from SM_X/YVIRTUALSCREEN, SM_CX/CYVIRTUALSCREEN),
/// aiming inside the target pixel.
pub fn absolute(point: f64, origin: i32, size: i32) -> Result<i32, String> {
    let pixel = point.floor() as i64 - origin as i64;
    if !(0 < size && size <= 65536 && 0 <= pixel && pixel < size as i64) {
        return Err("pointer outside the addressable Windows desktop".into());
    }
    Ok((((pixel as f64 + 0.5) * 65536.0 / size as f64) - 0.5).ceil() as i32)
}

pub fn utf16_units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Typing text: by paste (Ctrl+V) or key by key. Modern editors (the new
/// Notepad's autocorrect and spellcheck, input methods, web apps) lose or
/// repeat characters typed fast with SendInput, and a paste is one edit.
/// One character goes by key, and so does text while the agent holds a key
/// (`hold shift`), which would change Ctrl+V into another shortcut.
pub fn types_by_paste(text: &str, holding_keys: bool) -> bool {
    !holding_keys && text.chars().nth(1).is_some()
}

/// Text as the clipboard holds it (CF_UNICODETEXT): UTF-16, lines ending in
/// CR LF, and a closing NUL.
pub fn clipboard_units(text: &str) -> Vec<u16> {
    let mut out: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().collect();
    out.push(0);
    out
}

/// Standard clipboard formats that hold more than text: a picture
/// (CF_BITMAP, CF_METAFILEPICT, CF_DIB, CF_ENHMETAFILE, CF_DIBV5) or files
/// (CF_HDROP). With one of them on the clipboard, typing by paste would lose
/// what the user copied: the text goes key by key instead.
pub const NOT_ONLY_TEXT: [u32; 6] = [2, 3, 8, 14, 15, 17];

/// The registered formats that keep clipboard content out of the clipboard
/// history (Win+V) and the cloud clipboard, with their values (DWORDs).
pub const PRIVATE_CLIPBOARD: [(&str, u32); 3] = [
    ("ExcludeClipboardContentFromMonitorProcessing", 0),
    ("CanIncludeInClipboardHistory", 0),
    ("CanUploadToCloudClipboard", 0),
];

/// Where key-by-key typing pauses longer: after a space, a line or
/// punctuation, an editor's spellcheck and autocorrect run.
pub fn ends_a_word(unit: u16) -> bool {
    char::from_u32(unit as u32).is_some_and(|c| c.is_whitespace() || c.is_ascii_punctuation())
}

/// One SendInput INPUT record, before it becomes the Win32 struct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    Mouse { dx: i32, dy: i32, data: i32, flags: u32 },
    Key { vk: u16, scan: u16, flags: u32 },
    Sleep { ms: u64 },
}

/// The virtual desktop: `[x, y, width, height]` in physical pixels.
pub type VirtualScreen = [i32; 4];

fn buttons(b: Button) -> (u32, u32) {
    match b {
        Button::Left => (0x0002, 0x0004),
        Button::Right => (0x0008, 0x0010),
        Button::Middle => (0x0020, 0x0040),
    }
}

/// Planned events to SendInput records. Keys that need the target's layout
/// are refused here; the real backend resolves them with [`records_with`].
pub fn records(events: &[PlannedEvent], screen: VirtualScreen) -> Result<Vec<Record>, String> {
    records_with(events, screen, &|c| Err(format!("key {c:?} needs the target's keyboard layout")))
}

/// [`records`], with `layout` giving the virtual key of a punctuation key on
/// the keyboard layout in use (or refusing it).
pub fn records_with(
    events: &[PlannedEvent],
    screen: VirtualScreen,
    layout: &dyn Fn(char) -> Result<u16, String>,
) -> Result<Vec<Record>, String> {
    let mut out = Vec::new();
    for e in events {
        match e {
            PlannedEvent::MouseMove { x, y } => out.push(Record::Mouse {
                dx: absolute(*x, screen[0], screen[2])?,
                dy: absolute(*y, screen[1], screen[3])?,
                data: 0,
                flags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            }),
            PlannedEvent::MouseDown { button } => out.push(Record::Mouse { dx: 0, dy: 0, data: 0, flags: buttons(*button).0 }),
            PlannedEvent::MouseUp { button } => out.push(Record::Mouse { dx: 0, dy: 0, data: 0, flags: buttons(*button).1 }),
            PlannedEvent::Scroll { dx, dy } => {
                // Positive wheel deltas scroll up or right; the value is a signed 16-bit count.
                // Checked: a huge or i64::MIN distance must be refused, not overflow.
                let reach = dx.checked_abs().zip(dy.checked_abs()).and_then(|(a, b)| a.max(b).checked_mul(WHEEL_DELTA));
                if !matches!(reach, Some(r) if r <= 32767) {
                    return Err("scroll distance exceeds the Windows wheel range".into());
                }
                for (flags, lines) in [(MOUSEEVENTF_WHEEL, *dy), (MOUSEEVENTF_HWHEEL, -*dx)] {
                    if lines != 0 {
                        out.push(Record::Mouse { dx: 0, dy: 0, data: (lines * WHEEL_DELTA) as i32, flags });
                    }
                }
            }
            PlannedEvent::KeyDown { key } | PlannedEvent::KeyUp { key } => {
                let vk = match virtual_key(key)? {
                    Vk::Code(vk) => vk,
                    Vk::NeedsLayout(c) => layout(c)?,
                };
                let mut flags = if is_extended(key) { KEYEVENTF_EXTENDEDKEY } else { 0 };
                if matches!(e, PlannedEvent::KeyUp { .. }) {
                    flags |= KEYEVENTF_KEYUP;
                }
                out.push(Record::Key { vk, scan: 0, flags });
            }
            PlannedEvent::Unicode { text } => {
                // UTF-16 units straight to the window: the clipboard and the
                // user's layout stay untouched; surrogate pairs included.
                for unit in utf16_units(text) {
                    out.push(Record::Key { vk: 0, scan: unit, flags: KEYEVENTF_UNICODE });
                    out.push(Record::Key { vk: 0, scan: unit, flags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP });
                }
            }
            PlannedEvent::Sleep { ms } => out.push(Record::Sleep { ms: *ms }),
        }
    }
    Ok(out)
}

/// The left and right Windows keys, and L: together they lock the computer.
const WIN_KEYS: [u16; 2] = [0x5B, 0x5C];
const VK_L: u16 = 0x4C;

/// Whether `records`, posted while `held` keys are down, would press Win+L:
/// Windows locks the computer on it, whoever sends it, and the session ends
/// behind the lock screen. A model used to a Mac writes `press cmd+l` for a
/// browser's address bar, and cmd is the Windows key here.
pub fn locks_the_computer(held: &[u16], records: &[Record]) -> bool {
    let mut down = held.to_vec();
    for r in records {
        let Record::Key { vk, flags, .. } = r else { continue };
        if *vk == 0 || flags & KEYEVENTF_UNICODE != 0 {
            continue; // a character, not a key
        }
        if flags & KEYEVENTF_KEYUP != 0 {
            down.retain(|v| v != vk);
            continue;
        }
        if !down.contains(vk) {
            down.push(*vk);
        }
        if down.contains(&VK_L) && down.iter().any(|v| WIN_KEYS.contains(v)) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_pasted_unless_it_is_one_character_or_a_key_is_held() {
        assert!(types_by_paste("Pesquisei mais na Steam", false));
        assert!(types_by_paste("ok", false));
        assert!(!types_by_paste("a", false) && !types_by_paste("ã", false) && !types_by_paste("", false));
        assert!(!types_by_paste("hello", true), "Ctrl+V with shift held is another shortcut");
        let units = clipboard_units("ação\nfim\r\n✓");
        assert_eq!(String::from_utf16(&units[..units.len() - 1]).unwrap(), "ação\r\nfim\r\n✓");
        assert_eq!(units.last(), Some(&0));
        assert!(ends_a_word(' ' as u16) && ends_a_word('.' as u16) && ends_a_word('\n' as u16));
        assert!(!ends_a_word('a' as u16) && !ends_a_word('ç' as u16));
    }

    #[test]
    fn win_l_is_found_however_it_comes() {
        let press = |keys: &[&str]| {
            let mut events: Vec<PlannedEvent> = keys.iter().map(|k| PlannedEvent::KeyDown { key: k.to_string() }).collect();
            events.extend(keys.iter().rev().map(|k| PlannedEvent::KeyUp { key: k.to_string() }));
            records(&events, [0, 0, 1920, 1080]).unwrap()
        };
        assert!(locks_the_computer(&[], &press(&["cmd", "l"])));
        assert!(locks_the_computer(&[], &press(&["win", "shift", "l"])));
        assert!(locks_the_computer(&[], &press(&["rightcmd", "l"])));
        assert!(locks_the_computer(&[0x5B], &press(&["l"])), "a held Windows key counts");
        assert!(locks_the_computer(&[0x4C], &press(&["win"])), "and a held L");
        assert!(!locks_the_computer(&[], &press(&["ctrl", "l"])));
        assert!(!locks_the_computer(&[], &press(&["win"])), "the Windows key alone opens Start");
        assert!(!locks_the_computer(&[], &press(&["win", "d"])));
        let typed = records(&[PlannedEvent::Unicode { text: "lol".into() }], [0, 0, 1920, 1080]).unwrap();
        assert!(!locks_the_computer(&[0x5B], &typed), "typed text is characters, not the L key");
        let mut both = press(&["win"]);
        both.extend(press(&["l"]));
        assert!(!locks_the_computer(&[], &both), "Win released before L");
    }

    #[test]
    fn named_letters_function_and_layout_keys() {
        assert_eq!(virtual_key("return").unwrap(), Vk::Code(0x0D));
        assert_eq!(virtual_key("cmd").unwrap(), Vk::Code(0x5B));
        assert_eq!(virtual_key("a").unwrap(), Vk::Code(0x41));
        assert_eq!(virtual_key("7").unwrap(), Vk::Code(0x37));
        assert_eq!(virtual_key("F12").unwrap(), Vk::Code(0x7B));
        assert_eq!(virtual_key(";").unwrap(), Vk::NeedsLayout(';'));
        assert!(virtual_key("f13").is_err());
        assert!(virtual_key("hyper").is_err());
        assert!(is_extended("left") && !is_extended("a"));
    }

    #[test]
    fn absolute_mapping_hits_the_pixel_and_refuses_outside() {
        assert_eq!(absolute(0.0, 0, 1920).unwrap(), 17);
        assert_eq!(absolute(1919.9, 0, 1920).unwrap(), 65519);
        assert_eq!(absolute(-1920.0, -1920, 3840).unwrap(), 9);
        assert!(absolute(1920.0, 0, 1920).is_err());
        assert!(absolute(-1.0, 0, 1920).is_err());
        assert!(absolute(0.0, 0, 70000).is_err());
    }

    #[test]
    fn records_for_a_click_a_combo_text_and_scroll() {
        let screen = [0, 0, 1920, 1080];
        let ev = |e| vec![e];
        let r = records(&ev(PlannedEvent::MouseMove { x: 960.0, y: 540.0 }), screen).unwrap();
        assert_eq!(r, vec![Record::Mouse { dx: 32785, dy: 32798, data: 0, flags: 0xC001 }]);
        let r = records(&[PlannedEvent::KeyDown { key: "control".into() }, PlannedEvent::KeyUp { key: "right".into() }], screen).unwrap();
        assert_eq!(r, vec![Record::Key { vk: 0xA2, scan: 0, flags: 0 }, Record::Key { vk: 0x27, scan: 0, flags: 3 }]);
        let r = records(&ev(PlannedEvent::Unicode { text: "é😀".into() }), screen).unwrap();
        assert_eq!(r.len(), 6, "one BMP unit plus a surrogate pair, down and up each");
        let r = records(&ev(PlannedEvent::Scroll { dx: 1, dy: -2 }), screen).unwrap();
        assert_eq!(r, vec![
            Record::Mouse { dx: 0, dy: 0, data: -240, flags: MOUSEEVENTF_WHEEL },
            Record::Mouse { dx: 0, dy: 0, data: -120, flags: MOUSEEVENTF_HWHEEL },
        ]);
        assert!(records(&ev(PlannedEvent::Scroll { dx: 0, dy: 300 }), screen).is_err());
        for (dx, dy) in [(i64::MAX, 0), (0, i64::MIN), (i64::MIN, i64::MIN), (i64::MAX / 100, 1)] {
            assert!(records(&ev(PlannedEvent::Scroll { dx, dy }), screen).is_err(), "{dx} {dy}");
        }
        assert_eq!(records(&ev(PlannedEvent::Scroll { dx: 0, dy: 273 }), screen).unwrap().len(), 1);
        assert!(records(&ev(PlannedEvent::KeyDown { key: ";".into() }), screen).is_err());
        let semicolon = |c| if c == ';' { Ok(0xBA) } else { Err(format!("{c:?} is not on this layout")) };
        let r = records_with(&ev(PlannedEvent::KeyUp { key: ";".into() }), screen, &semicolon).unwrap();
        assert_eq!(r, vec![Record::Key { vk: 0xBA, scan: 0, flags: KEYEVENTF_KEYUP }]);
        assert!(records_with(&ev(PlannedEvent::KeyDown { key: "§".into() }), screen, &semicolon).is_err());
    }
}
