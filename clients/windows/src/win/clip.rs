//! The clipboard, for typing by paste ([`keys::types_by_paste`]): the text
//! goes on the clipboard, kept out of the clipboard history and the cloud
//! clipboard, and what the user had there is put back afterwards. Only
//! text, or nothing, is ever replaced: with a picture or files on the
//! clipboard ([`keys::NOT_ONLY_TEXT`]) the caller types key by key instead.
//! Other forms of the same copy (its HTML, its rich text) are not kept: the
//! plain text is.

use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, CountClipboardFormats, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::core::PCWSTR;

use crate::keys;

const CF_UNICODETEXT: u32 = 13;

/// What the clipboard held before a paste, to be put back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Before {
    Empty,
    /// UTF-16 with its closing NUL, as the clipboard held it.
    Text(Vec<u16>),
}

/// The clipboard, open until this drops. With no owner window: nothing is
/// rendered late, so no message ever needs this process.
struct Open;

impl Open {
    /// Another app may hold it open for a moment: a few tries.
    fn new() -> Result<Open, String> {
        for _ in 0..25 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Open);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err("the clipboard is busy".into())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

/// What the clipboard holds, when this module can put it back: nothing, or
/// text. None: it holds a picture or files, which a paste would lose.
pub fn before() -> Result<Option<Before>, String> {
    let _open = Open::new()?;
    if unsafe { CountClipboardFormats() } == 0 {
        return Ok(Some(Before::Empty));
    }
    if keys::NOT_ONLY_TEXT.iter().any(|f| unsafe { IsClipboardFormatAvailable(*f) }.is_ok())
        || unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_err()
    {
        return Ok(None);
    }
    let data = unsafe { GetClipboardData(CF_UNICODETEXT) }.map_err(|e| format!("clipboard: {e}"))?;
    let g = HGLOBAL(data.0);
    let p = unsafe { GlobalLock(g) } as *const u16;
    if p.is_null() {
        return Err("clipboard: the text cannot be read".into());
    }
    let units = unsafe { std::slice::from_raw_parts(p, GlobalSize(g) / 2) };
    let mut text: Vec<u16> = units.iter().copied().take_while(|u| *u != 0).collect();
    text.push(0);
    let _ = unsafe { GlobalUnlock(g) }; // FALSE once unlocked: not an error
    Ok(Some(Before::Text(text)))
}

/// Put `units` (text with its closing NUL, [`keys::clipboard_units`]) on the
/// clipboard as the only thing there, kept out of the clipboard history and
/// the cloud clipboard. Returns the clipboard's sequence number after.
pub fn set_text(units: &[u16]) -> Result<u32, String> {
    {
        let _open = Open::new()?;
        unsafe { EmptyClipboard() }.map_err(|e| format!("clipboard: {e}"))?;
        put(CF_UNICODETEXT, units)?;
        private();
    }
    Ok(unsafe { GetClipboardSequenceNumber() })
}

/// Put back what the clipboard held before a paste. With `unless_changed`,
/// only when nothing else has changed the clipboard since that sequence
/// number: a copy the user made meanwhile is theirs and stays.
pub fn restore(before: &Before, unless_changed: Option<u32>) -> Result<(), String> {
    let changed = |seq: u32| unsafe { GetClipboardSequenceNumber() } != seq;
    if unless_changed.is_some_and(changed) {
        return Ok(());
    }
    let _open = Open::new()?;
    if unless_changed.is_some_and(changed) {
        return Ok(());
    }
    unsafe { EmptyClipboard() }.map_err(|e| format!("clipboard: {e}"))?;
    if let Before::Text(units) = before {
        put(CF_UNICODETEXT, units)?;
        // The history already holds the user's copy: no second entry.
        private();
    }
    Ok(())
}

/// Mark what is on the clipboard (open, owned by this call) as private.
fn private() {
    for (name, value) in keys::PRIVATE_CLIPBOARD {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let format = unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) };
        if format != 0 {
            let _ = put(format, &[value as u16, (value >> 16) as u16]);
        }
    }
}

/// Copy `units` into global memory and hand it to the open clipboard.
fn put(format: u32, units: &[u16]) -> Result<(), String> {
    let bytes = units.len() * 2;
    let g = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.max(2)) }.map_err(|e| format!("clipboard: {e}"))?;
    let p = unsafe { GlobalLock(g) } as *mut u16;
    if p.is_null() {
        let _ = unsafe { GlobalFree(Some(g)) };
        return Err("clipboard: no memory".into());
    }
    unsafe { std::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len()) };
    let _ = unsafe { GlobalUnlock(g) };
    if let Err(e) = unsafe { SetClipboardData(format, Some(HANDLE(g.0))) } {
        let _ = unsafe { GlobalFree(Some(g)) }; // still ours: the clipboard did not take it
        return Err(format!("clipboard: {e}"));
    }
    Ok(())
}
