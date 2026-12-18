//! The Drop's window: layered (each pixel has its own alpha), above the
//! other windows, out of every screenshot so the agent never sees it, and
//! click-through except while a button of the Drop is under the pointer.
//! Each frame hands it a [`Canvas`]: the pixels and where they go.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::time::Instant;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC, HGDIOBJ, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, IDC_ARROW, LoadCursorW, RegisterClassExW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WNDCLASSEXW, WNDPROC,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::app::drop::Canvas;

pub const CLASS: PCWSTR = w!("Freefall.Drop");

/// The window, for drive mode's shield on the worker's thread.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
/// Until then (ms on [`ms`]'s clock) drive mode acts: every click passes.
static SHIELD_UNTIL: AtomicU64 = AtomicU64::new(0);
/// Both threads change the window's style: one at a time.
static STYLE: Mutex<()> = Mutex::new(());
/// How long a pointer move of drive mode keeps the buttons from taking clicks.
const SHIELD_MS: u64 = 1500;

fn ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Drive mode is about to move the pointer (`drive::set_shield`): let every
/// click through for a moment, so one aimed at what the agent sees never
/// lands on the Drop's buttons. Runs on the worker's thread.
pub fn shield(_x: i32, _y: i32) {
    SHIELD_UNTIL.store(ms() + SHIELD_MS, Ordering::SeqCst);
    let h = WINDOW.load(Ordering::SeqCst);
    if h == 0 {
        return;
    }
    let hwnd = HWND(h as *mut c_void);
    let _one = STYLE.lock();
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if ex & WS_EX_TRANSPARENT.0 as isize == 0 {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_TRANSPARENT.0 as isize);
        }
    }
}

pub struct Overlay {
    pub hwnd: HWND,
    dc: HDC,
    bmp: Option<HBITMAP>,
    old: Option<HGDIOBJ>,
    bits: *mut u8,
    /// The bitmap's size: it grows, never shrinks.
    cap: (usize, usize),
    shown: bool,
    last_top: u64,
}

impl Overlay {
    /// The window, hidden; `wndproc` gets its clicks.
    pub fn new(hinst: HINSTANCE, wndproc: WNDPROC) -> Result<Overlay, String> {
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: wndproc,
                hInstance: hinst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err(format!("window class: {}", std::io::Error::last_os_error()));
            }
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!("Freefall"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(hinst),
                None,
            )
            .map_err(|e| format!("window: {e}"))?;
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            WINDOW.store(hwnd.0 as isize, Ordering::SeqCst);
            let dc = CreateCompatibleDC(None);
            Ok(Overlay {
                hwnd,
                dc,
                bmp: None,
                old: None,
                bits: std::ptr::null_mut(),
                cap: (0, 0),
                shown: false,
                last_top: 0,
            })
        }
    }

    /// A bitmap at least `w` by `h`.
    fn room(&mut self, w: usize, h: usize) -> bool {
        if w <= self.cap.0 && h <= self.cap.1 && !self.bits.is_null() {
            return true;
        }
        let (cw, ch) = (
            w.max(self.cap.0).next_multiple_of(64),
            h.max(self.cap.1).next_multiple_of(64),
        );
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cw as i32,
                biHeight: -(ch as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(bmp) = (unsafe { CreateDIBSection(Some(self.dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) }) else {
            return false;
        };
        if bits.is_null() {
            return false;
        }
        unsafe {
            let prev = SelectObject(self.dc, bmp.into());
            if self.old.is_none() {
                self.old = Some(prev);
            }
            if let Some(b) = self.bmp.replace(bmp) {
                let _ = DeleteObject(b.into());
            }
        }
        self.bits = bits as *mut u8;
        self.cap = (cw, ch);
        true
    }

    /// Show `c` where it says it goes.
    pub fn show(&mut self, c: &Canvas) {
        if c.w == 0 || c.h == 0 || !self.room(c.w, c.h) {
            return;
        }
        let src = c.bgra();
        let stride = self.cap.0 * 4;
        for y in 0..c.h {
            let row = &src[y * c.w * 4..(y + 1) * c.w * 4];
            unsafe {
                std::ptr::copy_nonoverlapping(row.as_ptr(), self.bits.add(y * stride), row.len());
            }
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let (at, size, from) = (
            POINT { x: c.x, y: c.y },
            SIZE {
                cx: c.w as i32,
                cy: c.h as i32,
            },
            POINT::default(),
        );
        unsafe {
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&at),
                Some(&size),
                Some(self.dc),
                Some(&from),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            if !self.shown {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.shown = true;
            }
        }
        self.keep_on_top();
    }

    /// Another always-on-top window may have come above: once a second,
    /// back on top.
    pub fn keep_on_top(&mut self) {
        let now = ms();
        if self.shown && now > self.last_top + 1000 {
            self.last_top = now;
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    pub fn hide(&mut self) {
        if self.shown {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
    }

    pub fn shown(&self) -> bool {
        self.shown
    }

    /// Take clicks (a button is under the pointer) or let them through.
    /// While drive mode acts, always through.
    pub fn set_clickable(&mut self, on: bool) {
        let on = on && ms() >= SHIELD_UNTIL.load(Ordering::SeqCst);
        let _one = STYLE.lock();
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let t = WS_EX_TRANSPARENT.0 as isize;
            let want = if on { ex & !t } else { ex | t };
            if want != ex {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, want);
            }
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        WINDOW.store(0, Ordering::SeqCst);
        unsafe {
            if let Some(old) = self.old.take() {
                SelectObject(self.dc, old);
            }
            if let Some(b) = self.bmp.take() {
                let _ = DeleteObject(b.into());
            }
            let _ = DeleteDC(self.dc);
        }
    }
}
