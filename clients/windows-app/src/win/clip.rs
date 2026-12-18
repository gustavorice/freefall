//! The clipboard, for typing by paste ([`keys::types_by_paste`]): what the
//! user has there is saved ([`save`]), the text goes on the clipboard, kept
//! out of the clipboard history and the cloud clipboard ([`set_text`]), and
//! after the paste what the user had is put back ([`restore`]), every form
//! of it: text, a picture, files and the forms apps add (HTML, RTF, PNG,
//! their own). Forms Windows makes again from a kept one are left to it
//! ([`keys::keep_format`]). When the clipboard cannot be saved (it is busy,
//! too big, or its text, picture or files cannot be read), [`save`] fails
//! and the caller types key by key instead, leaving the clipboard alone.

use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::Graphics::Gdi::{CopyEnhMetaFileW, DeleteEnhMetaFile, HENHMETAFILE};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::core::PCWSTR;

use crate::keys::{self, Keep};

const CF_UNICODETEXT: u32 = 13;
const CF_ENHMETAFILE: u32 = 14;

/// Registered formats never saved: the three that mark content private (set
/// again on every put), and OLE's link to the data object of the app that
/// copied, which would point at a window that may be gone.
const NOT_SAVED: [&str; 2] = ["DataObject", "Ole Private Data"];

/// One form of what the clipboard held.
enum Form {
    Bytes(u32, Vec<u8>),
    Metafile(HENHMETAFILE),
}

/// What the clipboard held before a paste, to be put back with [`restore`].
/// Nothing when it was empty.
pub struct Saved {
    forms: Vec<Form>,
}

impl Saved {
    /// The formats saved, in the order they were on the clipboard.
    pub fn formats(&self) -> Vec<u32> {
        self.forms
            .iter()
            .map(|f| match f {
                Form::Bytes(format, _) => *format,
                Form::Metafile(_) => CF_ENHMETAFILE,
            })
            .collect()
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        for f in self.forms.drain(..) {
            if let Form::Metafile(h) = f {
                let _ = unsafe { DeleteEnhMetaFile(Some(h)) };
            }
        }
    }
}

/// The clipboard, open until this drops. With no owner window: nothing is
/// rendered late, so no message ever needs this process.
struct Open;

impl Open {
    /// Another app may hold it open for a moment: `tries` tries, 10 ms apart.
    fn new(tries: u32) -> Result<Open, String> {
        for _ in 0..tries {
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

fn register(name: &str) -> u32 {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) }
}

/// Save everything the clipboard holds, to put back after a paste. Fails,
/// changing nothing, when its text, picture or files cannot be read
/// ([`keys::must_keep`]), or the whole is over [`keys::MAX_SAVED_BYTES`]: a
/// paste would lose them. Another form that cannot be read is left out.
pub fn save() -> Result<Saved, String> {
    let _open = Open::new(25)?;
    let mut never: Vec<u32> = keys::PRIVATE_CLIPBOARD.iter().map(|(name, _)| register(name)).collect();
    never.extend(NOT_SAVED.iter().map(|name| register(name)));
    let mut listed = Vec::new();
    let mut format = 0;
    loop {
        format = unsafe { EnumClipboardFormats(format) };
        if format == 0 {
            break;
        }
        listed.push(format);
    }
    let mut saved = Saved { forms: Vec::new() };
    let mut total = 0usize;
    for &format in &listed {
        if never.contains(&format) {
            continue;
        }
        let form = match keys::keep_format(format, &listed) {
            Keep::Skip => continue,
            Keep::Metafile => metafile(format),
            Keep::Bytes => bytes(format, &mut total),
        };
        match form {
            Ok(form) => saved.forms.push(form),
            Err(e) if keys::must_keep(format) || total > keys::MAX_SAVED_BYTES => return Err(e),
            Err(_) => {}
        }
    }
    Ok(saved)
}

fn metafile(format: u32) -> Result<Form, String> {
    let h = unsafe { GetClipboardData(format) }.map_err(|e| format!("clipboard: a picture: {e}"))?;
    let copy = unsafe { CopyEnhMetaFileW(HENHMETAFILE(h.0), PCWSTR::null()) };
    if copy.is_invalid() {
        return Err("clipboard: a picture cannot be copied".into());
    }
    Ok(Form::Metafile(copy))
}

/// The bytes of a memory format, counted into `total`.
fn bytes(format: u32, total: &mut usize) -> Result<Form, String> {
    let h = unsafe { GetClipboardData(format) }.map_err(|e| format!("clipboard: format {format}: {e}"))?;
    let g = HGLOBAL(h.0);
    let size = unsafe { GlobalSize(g) };
    *total += size;
    if *total > keys::MAX_SAVED_BYTES {
        return Err("clipboard: too much to put back".into());
    }
    let p = unsafe { GlobalLock(g) } as *const u8;
    if p.is_null() {
        return Err(format!("clipboard: format {format} cannot be read"));
    }
    let bytes = unsafe { std::slice::from_raw_parts(p, size) }.to_vec();
    let _ = unsafe { GlobalUnlock(g) }; // FALSE once unlocked: not an error
    Ok(Form::Bytes(format, bytes))
}

/// Put `units` (text with its closing NUL, [`keys::clipboard_units`]) on the
/// clipboard as the only thing there, kept out of the clipboard history and
/// the cloud clipboard. Returns the clipboard's sequence number after.
pub fn set_text(units: &[u16]) -> Result<u32, String> {
    {
        let _open = Open::new(25)?;
        unsafe { EmptyClipboard() }.map_err(|e| format!("clipboard: {e}"))?;
        put(CF_UNICODETEXT, as_bytes(units))?;
        private();
    }
    Ok(unsafe { GetClipboardSequenceNumber() })
}

/// Put back what the clipboard held before a paste. With `unless_changed`,
/// only when nothing else has changed the clipboard since that sequence
/// number: a copy the user made meanwhile is theirs and stays.
pub fn restore(mut saved: Saved, unless_changed: Option<u32>) -> Result<(), String> {
    let changed = |seq: u32| unsafe { GetClipboardSequenceNumber() } != seq;
    if unless_changed.is_some_and(changed) {
        return Ok(());
    }
    // Patient: leaving the text in place of the user's copy is the worse outcome.
    let _open = Open::new(100)?;
    if unless_changed.is_some_and(changed) {
        return Ok(());
    }
    unsafe { EmptyClipboard() }.map_err(|e| format!("clipboard: {e}"))?;
    let forms = std::mem::take(&mut saved.forms);
    let any = !forms.is_empty();
    for form in forms {
        match form {
            Form::Bytes(format, bytes) => {
                let _ = put(format, &bytes);
            }
            Form::Metafile(h) => {
                // The clipboard owns the handle once it takes it.
                if unsafe { SetClipboardData(CF_ENHMETAFILE, Some(HANDLE(h.0))) }.is_err() {
                    let _ = unsafe { DeleteEnhMetaFile(Some(h)) };
                }
            }
        }
    }
    if any {
        // The history already holds the user's copy: no second entry.
        private();
    }
    Ok(())
}

/// Mark what is on the clipboard (open, owned by this call) as private.
fn private() {
    for (name, value) in keys::PRIVATE_CLIPBOARD {
        let format = register(name);
        if format != 0 {
            let _ = put(format, &value.to_le_bytes());
        }
    }
}

fn as_bytes(units: &[u16]) -> &[u8] {
    // SAFETY: u16 has no padding; the slice covers exactly the units' bytes.
    unsafe { std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), std::mem::size_of_val(units)) }
}

/// Copy `bytes` into global memory and hand it to the open clipboard.
fn put(format: u32, bytes: &[u8]) -> Result<(), String> {
    let g = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) }.map_err(|e| format!("clipboard: {e}"))?;
    let p = unsafe { GlobalLock(g) } as *mut u8;
    if p.is_null() {
        let _ = unsafe { GlobalFree(Some(g)) };
        return Err("clipboard: no memory".into());
    }
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
    let _ = unsafe { GlobalUnlock(g) };
    if let Err(e) = unsafe { SetClipboardData(format, Some(HANDLE(g.0))) } {
        let _ = unsafe { GlobalFree(Some(g)) }; // still ours: the clipboard did not take it
        return Err(format!("clipboard: {e}"));
    }
    Ok(())
}
