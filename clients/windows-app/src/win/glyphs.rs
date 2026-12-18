//! Text for the Drop ([`crate::app::drop::Fonts`]) from GDI: Segoe UI drawn
//! white on black with grey antialiasing into a DIB, so each pixel's level
//! is how much the glyphs cover it. Fonts, widths and lines are cached: the
//! bubble types on a character at a time and asks for every prefix.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::rc::Rc;

use windows::Win32::Foundation::{COLORREF, SIZE};
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS, DeleteDC, DeleteObject, FIXED_PITCH, GdiFlush,
    GetTextExtentPoint32W, GetTextMetricsW, HBITMAP, HDC, HFONT, OUT_DEFAULT_PRECIS, SelectObject, SetBkMode,
    SetTextColor, TEXTMETRICW, TRANSPARENT, TextOutW,
};
use windows::core::w;

use crate::app::drop::{Face, Fonts, Mask};

/// Entries each cache keeps before it starts over.
const KEEP: usize = 512;

type Key = (String, Face, u32);

pub struct Glyphs {
    dc: HDC,
    fonts: HashMap<(Face, u32), HFONT>,
    widths: HashMap<Key, f64>,
    lines: HashMap<(Face, u32), f64>,
    masks: HashMap<Key, Rc<Mask>>,
}

/// `k` as a key: the same scale always gives the same fonts.
fn scale_key(k: f64) -> u32 {
    (k * 1000.0).round() as u32
}

impl Glyphs {
    pub fn new() -> Glyphs {
        let dc = unsafe { CreateCompatibleDC(None) };
        Glyphs {
            dc,
            fonts: HashMap::new(),
            widths: HashMap::new(),
            lines: HashMap::new(),
            masks: HashMap::new(),
        }
    }

    fn font(&mut self, face: Face, k: f64) -> HFONT {
        *self.fonts.entry((face, scale_key(k))).or_insert_with(|| {
            let height = -((face.points() * k).round() as i32).max(1);
            let (name, pitch) = if face.mono() {
                (w!("Consolas"), FIXED_PITCH.0 as u32)
            } else {
                (w!("Segoe UI"), 0)
            };
            unsafe {
                CreateFontW(
                    height,
                    0,
                    0,
                    0,
                    face.weight() as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    ANTIALIASED_QUALITY,
                    pitch,
                    name,
                )
            }
        })
    }

    fn select(&mut self, face: Face, k: f64) {
        let f = self.font(face, k);
        unsafe {
            SelectObject(self.dc, f.into());
        }
    }
}

impl Default for Glyphs {
    fn default() -> Self {
        Glyphs::new()
    }
}

impl Drop for Glyphs {
    fn drop(&mut self) {
        unsafe {
            for f in self.fonts.values() {
                let _ = DeleteObject((*f).into());
            }
            let _ = DeleteDC(self.dc);
        }
    }
}

impl Fonts for Glyphs {
    fn measure(&mut self, text: &str, face: Face, k: f64) -> f64 {
        let key = (text.to_string(), face, scale_key(k));
        if let Some(w) = self.widths.get(&key) {
            return *w;
        }
        self.select(face, k);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE::default();
        unsafe {
            let _ = GetTextExtentPoint32W(self.dc, &wide, &mut size);
        }
        if self.widths.len() >= KEEP {
            self.widths.clear();
        }
        let w = size.cx as f64;
        self.widths.insert(key, w);
        w
    }

    fn line_height(&mut self, face: Face, k: f64) -> f64 {
        if let Some(h) = self.lines.get(&(face, scale_key(k))) {
            return *h;
        }
        self.select(face, k);
        let mut tm = TEXTMETRICW::default();
        unsafe {
            let _ = GetTextMetricsW(self.dc, &mut tm);
        }
        let h = (tm.tmHeight.max(1)) as f64;
        self.lines.insert((face, scale_key(k)), h);
        h
    }

    fn render(&mut self, text: &str, face: Face, k: f64) -> Option<Rc<Mask>> {
        let key = (text.to_string(), face, scale_key(k));
        if let Some(m) = self.masks.get(&key) {
            return Some(m.clone());
        }
        let w = self.measure(text, face, k).ceil() as usize;
        let h = self.line_height(face, k).ceil() as usize;
        if w == 0 || h == 0 {
            return None;
        }
        self.select(face, k);
        let cov = unsafe { draw_white_on_black(self.dc, text, w, h)? };
        if self.masks.len() >= KEEP {
            self.masks.clear();
        }
        let m = Rc::new(Mask { w, h, cov });
        self.masks.insert(key, m.clone());
        Some(m)
    }
}

/// `text` in the font selected into `dc`, white on black, `w` by `h`: the
/// green level of each pixel.
unsafe fn draw_white_on_black(dc: HDC, text: &str, w: usize, h: usize) -> Option<Vec<u8>> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bmp: HBITMAP = unsafe { CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(bmp.into());
        }
        return None;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let cov = unsafe {
        // A new DIB section is zeroed: black.
        let old = SelectObject(dc, bmp.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x00FF_FFFF));
        let _ = TextOutW(dc, 0, 0, &wide);
        let _ = GdiFlush();
        let px = std::slice::from_raw_parts(bits as *const u8, w * h * 4);
        let cov: Vec<u8> = px.chunks_exact(4).map(|p| p[0].max(p[1]).max(p[2])).collect();
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        cov
    };
    Some(cov)
}
