//! Settings: which AI thinks and its key, who turns speech into text and
//! its key, and whether drive mode may use the mouse and keyboard. A normal
//! window with a dark title bar; the page draws itself (GDI), only the text
//! fields are child windows. Keys go to the Credential Manager
//! ([`super::cred`]), never to the settings file.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, ClientToScreen, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DRAW_TEXT_FORMAT, DT_CALCRECT,
    DT_CENTER, DT_EDITCONTROL, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK,
    DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC, GetMonitorInfoW, GetStockObject,
    GetTextExtentPoint32W, HBRUSH, HDC, HFONT, InvalidateRect, LineTo, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, MoveToEx, NULL_BRUSH, NULL_PEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, ReleaseDC, RoundRect,
    SRCCOPY, SelectObject, SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_CONTROL, VK_ESCAPE, VK_RETURN, VK_SHIFT,
    VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, GetClientRect,
    GetCursorPos, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, HMENU, IDC_ARROW, IDC_HAND, IDYES,
    IsWindowVisible, LoadCursorW, MB_ICONERROR, MB_ICONQUESTION, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MF_CHECKED,
    MF_STRING, MSG, MessageBoxW, MoveWindow, RegisterClassExW, SW_HIDE, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER,
    SendMessageW, SetCursor, SetForegroundWindow, SetWindowPos, SetWindowTextW, ShowWindow, TPM_NONOTIFY,
    TPM_RETURNCMD, TrackPopupMenu, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_DESTROY,
    WM_DPICHANGED, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WNDCLASSEXW, WS_CAPTION,
    WS_CHILD, WS_CLIPCHILDREN, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP,
};
use windows::core::{PCWSTR, w};

use super::cred;
use crate::app::settings::{Settings, VENDORS, VOICES, vendor};
use crate::app::text::{Text, fill};

const CLASS: PCWSTR = w!("Freefall.Settings");
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_SETFONT: u32 = 0x0030;
const EM_SETSEL: u32 = 0x00B1;
const EM_SETMARGINS: u32 = 0x00D3;
const EM_SETPASSWORDCHAR: u32 = 0x00CC;
const EC_BOTH_MARGINS: usize = 3;
const ES_PASSWORD: u32 = 0x0020;
const ES_AUTOHSCROLL: u32 = 0x0080;

// Layout, in 96-DPI pixels.
const W: i32 = 500;
const PAD: i32 = 20;
const LABEL_W: i32 = 84;

const BG: u32 = rgb(0x1E, 0x1F, 0x24);
const FIELD: u32 = rgb(0x2A, 0x2C, 0x33);
const FIELD_HOVER: u32 = rgb(0x34, 0x36, 0x3E);
const BORDER: u32 = rgb(0x3A, 0x3D, 0x46);
const TEXT: u32 = rgb(0xE8, 0xE8, 0xEA);
const SUB: u32 = rgb(0x9A, 0x9C, 0xA5);
/// The Drop's orange for the main button and links.
const ACCENT: u32 = rgb(0xFF, 0x72, 0x46);
const ACCENT_HOVER: u32 = rgb(0xFF, 0x9C, 0x73);
const GREEN: u32 = rgb(0x38, 0xC9, 0x8B);
const ORANGE: u32 = rgb(0xFF, 0xBB, 0x2E);
const WHITE: u32 = rgb(0xFF, 0xFF, 0xFF);

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

static REGISTERED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static PAGE: RefCell<Option<Page>> = const { RefCell::new(None) };
}

/// The page, borrowed briefly: never across a call that sends the window a
/// message (moving, focusing, a menu or a message box).
fn with<R>(f: impl FnOnce(&mut Page) -> R) -> Option<R> {
    PAGE.with(|cell| cell.try_borrow_mut().ok().and_then(|mut p| p.as_mut().map(f)))
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Btn {
    Vendor,
    Link,
    Voice,
    VoiceLink,
    AllowDrive,
    Save,
    Cancel,
}

#[derive(Clone, Copy)]
enum Font {
    Main,
    Small,
    Bold,
}

enum Item {
    Fill {
        r: RECT,
        color: u32,
        radius: i32,
    },
    Frame {
        r: RECT,
        color: u32,
        radius: i32,
    },
    Text {
        r: RECT,
        s: String,
        font: Font,
        color: u32,
        flags: DRAW_TEXT_FORMAT,
    },
    Chevron {
        r: RECT,
        color: u32,
    },
    Tick {
        r: RECT,
        color: u32,
    },
}

#[derive(Default)]
struct Frame {
    h: i32,
    items: Vec<Item>,
    hits: Vec<(Btn, RECT)>,
    edits: Vec<(HWND, RECT)>,
}

struct Fonts {
    main: HFONT,
    small: HFONT,
    bold: HFONT,
}

impl Fonts {
    fn new(dpi: u32) -> Fonts {
        let make = |px: i32, weight: i32| unsafe {
            CreateFontW(
                -(px * dpi as i32 / 96),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            )
        };
        Fonts {
            main: make(14, 400),
            small: make(12, 400),
            bold: make(14, 600),
        }
    }

    fn get(&self, f: Font) -> HFONT {
        match f {
            Font::Main => self.main,
            Font::Small => self.small,
            Font::Bold => self.bold,
        }
    }

    fn delete(&self) {
        unsafe {
            for f in [self.main, self.small, self.bold] {
                let _ = DeleteObject(f.into());
            }
        }
    }
}

struct Edits {
    model: HWND,
    endpoint: HWND,
    key: HWND,
    voice_key: HWND,
}

impl Edits {
    fn all(&self) -> [HWND; 4] {
        [self.model, self.endpoint, self.key, self.voice_key]
    }
}

struct Page {
    hwnd: HWND,
    t: &'static Text,
    draft: Settings,
    dpi: u32,
    fonts: Fonts,
    field_brush: HBRUSH,
    edits: Edits,
    hits: Vec<(Btn, RECT)>,
    hover: Option<Btn>,
    tracking: bool,
    on_save: fn(Settings),
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn inside(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

fn lparam_point(lp: LPARAM) -> POINT {
    POINT {
        x: (lp.0 & 0xFFFF) as u16 as i16 as i32,
        y: ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32,
    }
}

fn text_of(h: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(h, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..got.min(n)])
    }
}

fn set_text(h: HWND, s: &str) {
    let w = wide(s);
    unsafe {
        let _ = SetWindowTextW(h, PCWSTR(w.as_ptr()));
    }
}

fn saved(name: &str) -> bool {
    cred::read(name).is_some_and(|k| !k.trim().is_empty())
}

pub fn message_box(hwnd: Option<HWND>, text: &str, title: &str, yes_no: bool) -> bool {
    let (text, title) = (wide(text), wide(title));
    let style = if yes_no {
        MB_YESNO | MB_ICONQUESTION
    } else {
        MB_ICONERROR
    };
    unsafe {
        MessageBoxW(
            hwnd,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            style | MB_SETFOREGROUND | MB_TOPMOST,
        ) == IDYES
    }
}

/// Ask once before the agent may use the real mouse and keyboard.
pub fn drive_consent(hwnd: Option<HWND>, t: &Text) -> bool {
    message_box(hwnd, t.drive_body, t.drive_title, true)
}

pub fn open_link(url: &str) {
    let url = if url.contains("://") {
        url.to_string()
    } else {
        format!("https://{url}")
    };
    let _ = super::job::spawn_outside(std::process::Command::new("explorer.exe").arg(url));
}

impl Page {
    fn px(&self, v: i32) -> i32 {
        v * self.dpi as i32 / 96
    }

    fn text_width(&self, hdc: HDC, s: &str, font: Font) -> i32 {
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut size = SIZE::default();
        unsafe {
            let old = SelectObject(hdc, self.fonts.get(font).into());
            let _ = GetTextExtentPoint32W(hdc, &w, &mut size);
            SelectObject(hdc, old);
        }
        size.cx
    }

    /// The height `s` takes wrapped at `width`.
    fn text_height(&self, hdc: HDC, s: &str, width: i32, font: Font) -> i32 {
        let mut w: Vec<u16> = s.encode_utf16().collect();
        let mut r = rect(0, 0, width, 0);
        unsafe {
            let old = SelectObject(hdc, self.fonts.get(font).into());
            DrawTextW(
                hdc,
                &mut w,
                &mut r,
                DT_CALCRECT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
        }
        r.bottom.max(self.px(16))
    }

    fn button(&self, f: &mut Frame, b: Btn, r: RECT, label: &str, primary: bool) {
        let (fill, hover, ink) = if primary {
            (ACCENT, ACCENT_HOVER, WHITE)
        } else {
            (FIELD, FIELD_HOVER, TEXT)
        };
        let color = if self.hover == Some(b) { hover } else { fill };
        f.items.push(Item::Fill {
            r,
            color,
            radius: self.px(8),
        });
        if !primary {
            f.items.push(Item::Frame {
                r,
                color: BORDER,
                radius: self.px(8),
            });
        }
        f.items.push(Item::Text {
            r,
            s: label.into(),
            font: Font::Bold,
            color: ink,
            flags: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        });
        f.hits.push((b, r));
    }

    /// A field that opens a menu: the vendor or the voice.
    fn picker(&self, f: &mut Frame, b: Btn, r: RECT, label: &str) {
        let fill = if self.hover == Some(b) { FIELD_HOVER } else { FIELD };
        let p = |v| self.px(v);
        f.items.push(Item::Fill {
            r,
            color: fill,
            radius: p(8),
        });
        f.items.push(Item::Frame {
            r,
            color: BORDER,
            radius: p(8),
        });
        f.items.push(Item::Text {
            r: RECT {
                left: r.left + p(10),
                right: r.right - p(30),
                ..r
            },
            s: label.into(),
            font: Font::Main,
            color: TEXT,
            flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        });
        f.items.push(Item::Chevron {
            r: RECT {
                left: r.right - p(30),
                ..r
            },
            color: TEXT,
        });
        f.hits.push((b, r));
    }

    /// The whole page and its height.
    fn build(&self, hdc: HDC) -> Frame {
        let p = |v| self.px(v);
        let t = self.t;
        let mut f = Frame::default();
        let w = p(W);
        let v = self.draft.vendor();
        let left = p(PAD);
        let ctl = p(PAD + LABEL_W);
        let right = w - p(PAD);
        let mut y = p(18);
        let label = |f: &mut Frame, y: i32, s: &str| {
            f.items.push(Item::Text {
                r: RECT {
                    left,
                    top: y,
                    right: ctl - p(8),
                    bottom: y + p(32),
                },
                s: s.into(),
                font: Font::Main,
                color: SUB,
                flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            });
        };
        let field = |f: &mut Frame, y: i32, edit: HWND| {
            let r = RECT {
                left: ctl,
                top: y,
                right,
                bottom: y + p(32),
            };
            f.items.push(Item::Fill {
                r,
                color: FIELD,
                radius: p(8),
            });
            f.items.push(Item::Frame {
                r,
                color: BORDER,
                radius: p(8),
            });
            let h = p(20);
            let top = y + (p(32) - h) / 2;
            f.edits.push((
                edit,
                RECT {
                    left: r.left + p(10),
                    top,
                    right: r.right - p(10),
                    bottom: top + h,
                },
            ));
        };
        let small = |f: &mut Frame, y: i32, s: String, color: u32| {
            f.items.push(Item::Text {
                r: RECT {
                    left: ctl + p(2),
                    top: y,
                    right,
                    bottom: y + p(18),
                },
                s,
                font: Font::Small,
                color,
                flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            });
        };
        let rule = |f: &mut Frame, y: i32| {
            f.items.push(Item::Fill {
                r: rect(left, y, right - left, p(1).max(1)),
                color: BORDER,
                radius: 0,
            })
        };
        // A key field, whether it is saved, and where to get one.
        let key = |f: &mut Frame, y: &mut i32, edit: HWND, name: &str, url: &str, hover: bool| {
            label(f, *y, t.key);
            field(f, *y, edit);
            *y += p(34);
            let (note, color) = if saved(name) {
                (t.key_saved, GREEN)
            } else {
                (t.key_missing, ORANGE)
            };
            small(f, *y, note.into(), color);
            *y += p(18);
            if !url.is_empty() {
                let s = format!("{} {}", t.get_key_at, url);
                small(f, *y, s, if hover { ACCENT_HOVER } else { ACCENT });
                *y += p(18);
            }
        };

        // The AI.
        label(&mut f, y, t.ai);
        self.picker(
            &mut f,
            Btn::Vendor,
            RECT {
                left: ctl,
                top: y,
                right,
                bottom: y + p(32),
            },
            t.vendor_name(v),
        );
        y += p(40);
        label(&mut f, y, t.model);
        field(&mut f, y, self.edits.model);
        y += p(40);
        if v.endpoint {
            label(&mut f, y, t.endpoint);
            field(&mut f, y, self.edits.endpoint);
            y += p(40);
        }
        if let Some(name) = v.key_env {
            key(
                &mut f,
                &mut y,
                self.edits.key,
                name,
                v.key_url,
                self.hover == Some(Btn::Link),
            );
            if !v.key_url.is_empty() {
                f.hits.push((
                    Btn::Link,
                    RECT {
                        left: ctl,
                        top: y - p(18),
                        right,
                        bottom: y,
                    },
                ));
            }
        } else {
            label(&mut f, y, t.key);
            small(&mut f, y + p(7), t.key_none_needed.into(), SUB);
            y += p(32);
        }
        y += p(12);
        rule(&mut f, y);
        y += p(14);

        // The voice.
        let read = |n: &str| cred::read(n);
        let shown = self.draft.voice_shown(&read);
        let shown_name = vendor(shown.id).map(|x| t.vendor_name(x)).unwrap_or(shown.id);
        let pick = if self.draft.voice.is_empty() {
            format!("{} ({shown_name})", t.voice_auto)
        } else {
            shown_name.to_string()
        };
        label(&mut f, y, t.voice);
        self.picker(
            &mut f,
            Btn::Voice,
            RECT {
                left: ctl,
                top: y,
                right,
                bottom: y + p(32),
            },
            &pick,
        );
        y += p(40);
        if v.key_env == Some(shown.key_env) {
            small(&mut f, y, fill(t.voice_uses, &[shown_name]), SUB);
            y += p(20);
        } else {
            let url = vendor(shown.id).map(|x| x.key_url).unwrap_or("");
            key(
                &mut f,
                &mut y,
                self.edits.voice_key,
                shown.key_env,
                url,
                self.hover == Some(Btn::VoiceLink),
            );
            if !url.is_empty() {
                f.hits.push((
                    Btn::VoiceLink,
                    RECT {
                        left: ctl,
                        top: y - p(18),
                        right,
                        bottom: y,
                    },
                ));
            }
        }
        let note_h = self.text_height(hdc, t.voice_note, right - ctl - p(2), Font::Small);
        f.items.push(Item::Text {
            r: RECT {
                left: ctl + p(2),
                top: y,
                right,
                bottom: y + note_h,
            },
            s: t.voice_note.into(),
            font: Font::Small,
            color: SUB,
            flags: DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX,
        });
        y += note_h + p(12);
        rule(&mut f, y);
        y += p(14);

        // Drive mode.
        let check = rect(left, y + p(3), p(18), p(18));
        if self.draft.drive_allowed {
            f.items.push(Item::Fill {
                r: check,
                color: ACCENT,
                radius: p(4),
            });
            f.items.push(Item::Tick { r: check, color: WHITE });
        } else {
            let fill = if self.hover == Some(Btn::AllowDrive) {
                FIELD_HOVER
            } else {
                FIELD
            };
            f.items.push(Item::Fill {
                r: check,
                color: fill,
                radius: p(4),
            });
            f.items.push(Item::Frame {
                r: check,
                color: SUB,
                radius: p(4),
            });
        }
        f.items.push(Item::Text {
            r: RECT {
                left: check.right + p(10),
                top: y,
                right,
                bottom: y + p(24),
            },
            s: t.allow_drive.into(),
            font: Font::Main,
            color: TEXT,
            flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        });
        let label_w = self.text_width(hdc, t.allow_drive, Font::Main);
        f.hits.push((
            Btn::AllowDrive,
            RECT {
                left,
                top: y,
                right: (check.right + p(10) + label_w).min(right),
                bottom: y + p(24),
            },
        ));
        y += p(34);
        let tip_h = self.text_height(hdc, t.shortcut, right - left, Font::Small);
        f.items.push(Item::Text {
            r: RECT {
                left,
                top: y,
                right,
                bottom: y + tip_h,
            },
            s: t.shortcut.into(),
            font: Font::Small,
            color: SUB,
            flags: DT_LEFT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX,
        });
        y += tip_h + p(16);

        let save = rect(right - p(100), y, p(100), p(34));
        let cancel = rect(save.left - p(108), y, p(100), p(34));
        self.button(&mut f, Btn::Cancel, cancel, t.cancel, false);
        self.button(&mut f, Btn::Save, save, t.save, true);
        f.h = y + p(34 + 20);
        f
    }

    fn hit(&self, p: POINT) -> Option<Btn> {
        self.hits.iter().rev().find(|(_, r)| inside(r, p)).map(|(b, _)| *b)
    }

    fn paint(&mut self, hdc: HDC) {
        unsafe {
            let mut client = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut client);
            let (w, h) = (client.right, client.bottom);
            let mem = CreateCompatibleDC(Some(hdc));
            let bmp = CreateCompatibleBitmap(hdc, w, h);
            let old_bmp = SelectObject(mem, bmp.into());
            let bg = CreateSolidBrush(COLORREF(BG));
            FillRect(mem, &client, bg);
            let _ = DeleteObject(bg.into());
            let frame = self.build(mem);
            for it in &frame.items {
                draw(mem, it, &self.fonts, self.dpi);
            }
            self.hits = frame.hits;
            let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
            SelectObject(mem, old_bmp);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
        }
    }
}

fn draw(hdc: HDC, it: &Item, fonts: &Fonts, dpi: u32) {
    let px = |v: i32| v * dpi as i32 / 96;
    unsafe {
        match it {
            Item::Fill { r, color, radius } => {
                let brush = CreateSolidBrush(COLORREF(*color));
                if *radius == 0 {
                    FillRect(hdc, r, brush);
                } else {
                    let old_b = SelectObject(hdc, brush.into());
                    let old_p = SelectObject(hdc, GetStockObject(NULL_PEN));
                    let _ = RoundRect(hdc, r.left, r.top, r.right + 1, r.bottom + 1, *radius, *radius);
                    SelectObject(hdc, old_p);
                    SelectObject(hdc, old_b);
                }
                let _ = DeleteObject(brush.into());
            }
            Item::Frame { r, color, radius } => {
                let pen = CreatePen(PS_SOLID, 1, COLORREF(*color));
                let old_p = SelectObject(hdc, pen.into());
                let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, *radius, *radius);
                SelectObject(hdc, old_b);
                SelectObject(hdc, old_p);
                let _ = DeleteObject(pen.into());
            }
            Item::Text {
                r,
                s,
                font,
                color,
                flags,
            } => {
                let mut w: Vec<u16> = s.encode_utf16().collect();
                let mut r = *r;
                let old = SelectObject(hdc, fonts.get(*font).into());
                SetTextColor(hdc, COLORREF(*color));
                SetBkMode(hdc, TRANSPARENT);
                DrawTextW(hdc, &mut w, &mut r, *flags);
                SelectObject(hdc, old);
            }
            Item::Chevron { r, color } | Item::Tick { r, color } => {
                let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
                let pen = CreatePen(PS_SOLID, px(2).max(1), COLORREF(*color));
                let old = SelectObject(hdc, pen.into());
                let pts: &[(i32, i32)] = if matches!(it, Item::Chevron { .. }) {
                    &[(-4, -2), (0, 2), (4, -2)]
                } else {
                    &[(-4, 0), (-1, 3), (4, -3)]
                };
                let _ = MoveToEx(hdc, cx + px(pts[0].0), cy + px(pts[0].1), None);
                for &(x, y) in &pts[1..] {
                    let _ = LineTo(hdc, cx + px(x), cy + px(y));
                }
                SelectObject(hdc, old);
                let _ = DeleteObject(pen.into());
            }
        }
    }
}

/// Lay the page out again: the window's height, the text fields, a repaint.
fn refresh() {
    let Some((hwnd, size, edits, hidden)) = with(|u| unsafe {
        let hdc = GetDC(Some(u.hwnd));
        let f = u.build(hdc);
        ReleaseDC(Some(u.hwnd), hdc);
        u.hits = f.hits;
        let hidden: Vec<HWND> = u
            .edits
            .all()
            .into_iter()
            .filter(|e| !f.edits.iter().any(|(h, _)| h == e))
            .collect();
        let mut r = rect(0, 0, u.px(W), f.h);
        let _ = AdjustWindowRectExForDpi(&mut r, style(), false, WINDOW_EX_STYLE(0), u.dpi);
        (u.hwnd, (r.right - r.left, r.bottom - r.top), f.edits, hidden)
    }) else {
        return;
    };
    unsafe {
        let mut now = RECT::default();
        let _ = GetWindowRect(hwnd, &mut now);
        if now.right - now.left != size.0 || now.bottom - now.top != size.1 {
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                size.0,
                size.1,
                SWP_NOACTIVATE | SWP_NOZORDER | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE,
            );
        }
        for e in hidden {
            let _ = ShowWindow(e, SW_HIDE);
        }
        for (e, r) in edits {
            let _ = MoveWindow(e, r.left, r.top, r.right - r.left, r.bottom - r.top, true);
            if !IsWindowVisible(e).as_bool() {
                let _ = ShowWindow(e, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE);
            }
        }
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn repaint() {
    if let Some(h) = with(|u| u.hwnd) {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

fn style() -> WINDOW_STYLE {
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN
}

/// A popup menu under the field `b`; the chosen item's index from 1, or 0.
fn menu_under(hwnd: HWND, b: Btn, items: &[(String, bool)]) -> usize {
    let Some(r) = with(|u| {
        u.hits
            .iter()
            .find(|(x, _)| *x == b)
            .map(|(_, r)| *r)
            .unwrap_or_default()
    }) else {
        return 0;
    };
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return 0 };
        for (i, (name, on)) in items.iter().enumerate() {
            let name = wide(name);
            let flags = if *on { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(menu, flags, i + 1, PCWSTR(name.as_ptr()));
        }
        let mut p = POINT { x: r.left, y: r.bottom };
        let _ = ClientToScreen(hwnd, &mut p);
        let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, None, hwnd, None).0;
        let _ = DestroyMenu(menu);
        id.max(0) as usize
    }
}

fn pick_vendor(hwnd: HWND) {
    let Some((t, current)) = with(|u| (u.t, u.draft.vendor.clone())) else {
        return;
    };
    let items: Vec<(String, bool)> = VENDORS
        .iter()
        .map(|v| (t.vendor_name(v).to_string(), v.id == current))
        .collect();
    let chosen = menu_under(hwnd, Btn::Vendor, &items);
    if chosen == 0 {
        return;
    }
    let v = &VENDORS[chosen - 1];
    let Some((model, key)) = with(|u| {
        u.draft.vendor = v.id.into();
        u.draft.model = String::new();
        (u.edits.model, u.edits.key)
    }) else {
        return;
    };
    set_text(model, v.model);
    set_text(key, "");
    refresh();
}

fn pick_voice(hwnd: HWND) {
    let Some((t, current)) = with(|u| (u.t, u.draft.voice.clone())) else {
        return;
    };
    let mut items = vec![(t.voice_auto.to_string(), current.is_empty())];
    for v in VOICES {
        let name = vendor(v.id).map(|x| t.vendor_name(x)).unwrap_or(v.id);
        items.push((name.to_string(), v.id == current));
    }
    let chosen = menu_under(hwnd, Btn::Voice, &items);
    if chosen == 0 {
        return;
    }
    let Some(edit) = with(|u| {
        u.draft.voice = if chosen == 1 {
            String::new()
        } else {
            VOICES[chosen - 2].id.into()
        };
        u.edits.voice_key
    }) else {
        return;
    };
    set_text(edit, "");
    refresh();
}

fn toggle_drive(hwnd: HWND) {
    let Some((on, t)) = with(|u| (u.draft.drive_allowed, u.t)) else {
        return;
    };
    let allow = !on && drive_consent(Some(hwnd), t);
    with(|u| u.draft.drive_allowed = allow);
    refresh();
}

fn save(hwnd: HWND) {
    let Some((e, draft, t)) = with(|u| {
        (
            [u.edits.model, u.edits.endpoint, u.edits.key, u.edits.voice_key],
            u.draft.clone(),
            u.t,
        )
    }) else {
        return;
    };
    let v = draft.vendor();
    let read = |n: &str| cred::read(n);
    let shown = draft.voice_shown(&read);
    let mut keys: Vec<(&str, String)> = Vec::new();
    if let Some(name) = v.key_env {
        keys.push((name, text_of(e[2]).trim().to_string()));
    }
    if v.key_env != Some(shown.key_env) {
        keys.push((shown.key_env, text_of(e[3]).trim().to_string()));
    }
    for (name, key) in keys {
        if key.is_empty() {
            continue;
        }
        if let Err(err) = cred::write(name, &key) {
            message_box(Some(hwnd), &err, t.settings_title, false);
            return;
        }
    }
    let model = text_of(e[0]).trim().to_string();
    let endpoint = text_of(e[1]).trim().to_string();
    let mut s = draft;
    s.model = if model == v.model { String::new() } else { model };
    s.endpoint = endpoint;
    let Some(on_save) = with(|u| u.on_save) else { return };
    on_save(s);
    close();
}

pub fn close() {
    if let Some(h) = with(|u| u.hwnd) {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
}

pub fn is_open() -> bool {
    with(|_| ()).is_some()
}

fn click(hwnd: HWND, b: Btn) {
    match b {
        Btn::Vendor => pick_vendor(hwnd),
        Btn::Voice => pick_voice(hwnd),
        Btn::Link => {
            if let Some(url) = with(|u| u.draft.vendor().key_url) {
                open_link(url);
            }
        }
        Btn::VoiceLink => {
            let read = |n: &str| cred::read(n);
            if let Some(url) = with(|u| vendor(u.draft.voice_shown(&read).id).map(|v| v.key_url).unwrap_or("")) {
                if !url.is_empty() {
                    open_link(url);
                }
            }
        }
        Btn::AllowDrive => toggle_drive(hwnd),
        Btn::Save => save(hwnd),
        Btn::Cancel => close(),
    }
}

/// Enter, Esc, Tab and Ctrl+A in the text fields, before the fields see them.
pub fn key(msg: &MSG) -> bool {
    let Some((hwnd, e)) = with(|u| (u.hwnd, u.edits.all())) else {
        return false;
    };
    if !e.contains(&msg.hwnd) {
        return false;
    }
    let vk = msg.wParam.0 as u16;
    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
    if ctrl && vk == b'A' as u16 {
        unsafe {
            SendMessageW(msg.hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
        return true;
    }
    match vk {
        v if v == VK_RETURN.0 => {
            save(hwnd);
            true
        }
        v if v == VK_ESCAPE.0 => {
            close();
            true
        }
        v if v == VK_TAB.0 => {
            let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
            let shown: Vec<HWND> = e
                .iter()
                .copied()
                .filter(|h| unsafe { IsWindowVisible(*h) }.as_bool())
                .collect();
            if let Some(i) = shown.iter().position(|h| *h == msg.hwnd) {
                let n = shown.len();
                let next = shown[if shift { (i + n - 1) % n } else { (i + 1) % n }];
                unsafe {
                    let _ = SetFocus(Some(next));
                    SendMessageW(next, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                }
            }
            true
        }
        _ => false,
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_SETCURSOR => {
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut p);
                if with(|u| u.hit(p)).flatten().is_some() {
                    if let Ok(hand) = LoadCursorW(None, IDC_HAND) {
                        SetCursor(Some(hand));
                    }
                    return LRESULT(1);
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_MOUSEMOVE => {
                let p = lparam_point(lp);
                if let Some((changed, start)) = with(|u| {
                    let h = u.hit(p);
                    let changed = h != u.hover;
                    u.hover = h;
                    let start = !u.tracking;
                    u.tracking = true;
                    (changed, start)
                }) {
                    if start {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    if changed {
                        repaint();
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                with(|u| {
                    u.hover = None;
                    u.tracking = false;
                });
                repaint();
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                if let Some(Some(b)) = with(|u| u.hit(lparam_point(lp))) {
                    click(hwnd, b);
                }
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                with(|u| u.paint(hdc));
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_CTLCOLOREDIT => {
                let hdc = HDC(wp.0 as *mut c_void);
                SetTextColor(hdc, COLORREF(TEXT));
                SetBkColor(hdc, COLORREF(FIELD));
                LRESULT(with(|u| u.field_brush.0 as isize).unwrap_or(0))
            }
            WM_COMMAND => LRESULT(0),
            WM_DPICHANGED => {
                let dpi = (wp.0 & 0xFFFF) as u32;
                let suggested = *(lp.0 as *const RECT);
                if let Some((font, edits)) = with(|u| {
                    u.fonts.delete();
                    u.dpi = dpi.max(96);
                    u.fonts = Fonts::new(u.dpi);
                    (u.fonts.main, u.edits.all())
                }) {
                    for e in edits {
                        set_font(e, font, dpi);
                    }
                }
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                refresh();
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                if let Some(page) = PAGE.with(|cell| cell.try_borrow_mut().ok().and_then(|mut p| p.take())) {
                    page.fonts.delete();
                    let _ = DeleteObject(page.field_brush.into());
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn set_font(edit: HWND, font: HFONT, dpi: u32) {
    let margin = (4 * dpi / 96) as isize;
    unsafe {
        SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        SendMessageW(
            edit,
            EM_SETMARGINS,
            Some(WPARAM(EC_BOTH_MARGINS)),
            Some(LPARAM(margin | margin << 16)),
        );
    }
}

fn edit(parent: HWND, hinst: HINSTANCE, id: usize, password: bool) -> windows::core::Result<HWND> {
    let style = WS_CHILD.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL | if password { ES_PASSWORD } else { 0 };
    let h = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            PCWSTR::null(),
            WINDOW_STYLE(style),
            0,
            0,
            10,
            10,
            Some(parent),
            Some(HMENU(id as *mut c_void)),
            Some(hinst),
            None,
        )?
    };
    if password {
        unsafe {
            SendMessageW(h, EM_SETPASSWORDCHAR, Some(WPARAM(0x2022)), Some(LPARAM(0)));
        }
    }
    Ok(h)
}

/// Show Settings for `s` (bring it to the front if it is open). Save calls
/// `on_save` with what the user chose; the keys are already stored.
pub fn open(hinst: HINSTANCE, t: &'static Text, s: &Settings, on_save: fn(Settings)) -> Result<(), String> {
    if let Some(h) = with(|u| u.hwnd) {
        unsafe {
            let _ = ShowWindow(h, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(h);
        }
        return Ok(());
    }
    unsafe {
        if !REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: hinst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: CLASS,
                hIcon: Default::default(),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                REGISTERED.store(false, Ordering::SeqCst);
                return Err(format!("window class: {}", std::io::Error::last_os_error()));
            }
        }
    }
    // Centred on the screen with the pointer.
    let work = unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let m = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(m, &mut info).as_bool() {
            info.rcWork
        } else {
            rect(0, 0, 1280, 720)
        }
    };
    let title = wide(t.settings_title);
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            PCWSTR(title.as_ptr()),
            style(),
            work.left + (work.right - work.left) / 2 - 260,
            work.top + (work.bottom - work.top) / 2 - 300,
            520,
            600,
            None,
            None,
            Some(hinst),
            None,
        )
        .map_err(|e| format!("window: {e}"))?
    };
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const c_void,
            size_of::<i32>() as u32,
        );
    }
    let mk = |id, password| edit(hwnd, hinst, id, password).map_err(|e| e.to_string());
    let edits = Edits {
        model: mk(201, false)?,
        endpoint: mk(202, false)?,
        key: mk(203, true)?,
        voice_key: mk(204, true)?,
    };
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let fonts = Fonts::new(dpi);
    for e in edits.all() {
        set_font(e, fonts.main, dpi);
    }
    set_text(edits.model, &s.model());
    set_text(edits.endpoint, &s.endpoint);
    let first = if s.vendor().key_env.is_some_and(|n| !saved(n)) {
        edits.key
    } else {
        edits.model
    };
    let field_brush = unsafe { CreateSolidBrush(COLORREF(FIELD)) };
    PAGE.with(|cell| {
        *cell.borrow_mut() = Some(Page {
            hwnd,
            t,
            draft: s.clone(),
            dpi,
            fonts,
            field_brush,
            edits,
            hits: Vec::new(),
            hover: None,
            tracking: false,
            on_save,
        })
    });
    refresh();
    // Centre again now that the height is known.
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let x = work.left + ((work.right - work.left) - w) / 2;
        let y = (work.top + ((work.bottom - work.top) - h) / 2).max(work.top);
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOZORDER | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(first));
        SendMessageW(first, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
    }
    Ok(())
}
