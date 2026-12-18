//! Monitors, top-level windows and capture.
//!
//! Full screen is a BitBlt of the monitor from the screen. Private mode never
//! reads the screen: each of the bound app's windows draws itself into its
//! own bitmap (PrintWindow, with the DWM content so GPU-drawn windows are not
//! black), and those bitmaps are composited bottom to top onto a black canvas
//! masked to the app's windows. Another app's window that covers the target
//! therefore never shows in its frames, and neither does a child window
//! another process shows inside the target's (a WebView2 page, a preview
//! handler): it is blacked out, as its elements are left out of the table.
//! A window that does not answer within 200 ms is skipped: drawing a hung
//! window would hold the session.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;

use freefall_client_core::backend::{Capture, Frame};
use freefall_client_core::image::{PixelFormat, Rect, Rgb};
use freefall_client_core::privacy::{CapturePlan, TargetBinding, WindowInfo};
use freefall_client_core::protocol::DisplayInfo;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, EnumDisplayMonitors, GdiFlush, GetDC, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR,
    MONITORINFO, ROP_CODE, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GA_PARENT, GetAncestor, GetDesktopWindow, GetForegroundWindow, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL,
};
use windows::core::BOOL;

use super::proc;
use crate::target::{self, Candidate};
use crate::uia::xywh;

/// PrintWindow with the window's DWM content (Windows 8.1 and later).
const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
/// MONITORINFO.dwFlags for the primary monitor.
const MONITORINFOF_PRIMARY: u32 = 1;

fn rect_of(r: RECT) -> [i32; 4] {
    xywh(r.left, r.top, r.right, r.bottom)
}

/// One monitor: ids from 1, the primary first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    pub id: u32,
    pub rect: [i32; 4],
}

unsafe extern "system" fn monitor_found(hmon: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    let list = unsafe { &mut *(data.0 as *mut Vec<(bool, [i32; 4])>) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(hmon, &mut info) }.as_bool() {
        list.push((info.dwFlags & MONITORINFOF_PRIMARY != 0, rect_of(info.rcMonitor)));
    }
    true.into()
}

pub fn monitors() -> Vec<MonitorRect> {
    let mut list: Vec<(bool, [i32; 4])> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(monitor_found), LPARAM(&mut list as *mut _ as isize));
    }
    list.sort_by_key(|(primary, r)| (!primary, r[0], r[1]));
    list.into_iter()
        .enumerate()
        .map(|(i, (_, rect))| MonitorRect { id: i as u32 + 1, rect })
        .collect()
}

/// A visible top-level window.
#[derive(Debug, Clone)]
pub struct TopLevel {
    pub hwnd: HWND,
    pub pid: u32,
    /// None when the process cannot be identified (it exited meanwhile).
    pub owner: Option<TargetBinding>,
    /// The visible frame (DWM extended frame bounds), screen pixels.
    pub rect: [i32; 4],
    /// GetWindowRect, invisible resize borders included: what PrintWindow draws.
    pub window: [i32; 4],
    /// Neither minimized nor cloaked (another virtual desktop, a suspended app).
    pub on_screen: bool,
}

/// How long a window has to answer before it is taken for hung.
const ANSWER_MS: u32 = 200;

/// The window's thread answers a message within 200 ms (a hung app's
/// windows are left out rather than waited for).
pub fn responsive(hwnd: HWND) -> bool {
    let mut result = 0usize;
    unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            ANSWER_MS,
            Some(&mut result),
        )
    }
    .0 != 0
}

/// A top-level window (its parent is the desktop), owned or not.
pub fn is_top_level(hwnd: HWND) -> bool {
    unsafe { GetAncestor(hwnd, GA_PARENT) == GetDesktopWindow() }
}

/// Visible child windows of `parent`, at any depth, that another process
/// owns: global pixels `[x, y, w, h]`.
fn foreign_children(parent: HWND, pid: u32) -> Vec<[i32; 4]> {
    let mut kids: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumChildWindows(Some(parent), Some(window_found), LPARAM(&mut kids as *mut _ as isize));
    }
    kids.into_iter()
        .filter_map(|h| unsafe {
            let mut owner = 0u32;
            GetWindowThreadProcessId(h, Some(&mut owner));
            let mut r = RECT::default();
            (owner != pid && IsWindowVisible(h).as_bool() && GetWindowRect(h, &mut r).is_ok()).then(|| rect_of(r))
        })
        .collect()
}

unsafe extern "system" fn window_found(hwnd: HWND, data: LPARAM) -> BOOL {
    let list = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
    list.push(hwnd);
    true.into()
}

/// Visible top-level windows, topmost first.
pub fn top_levels() -> Vec<TopLevel> {
    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(window_found), LPARAM(&mut hwnds as *mut _ as isize));
    }
    let mut owners: HashMap<u32, Option<TargetBinding>> = HashMap::new();
    let mut out = Vec::new();
    for hwnd in hwnds {
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                continue;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let mut window = RECT::default();
            if GetWindowRect(hwnd, &mut window).is_err() {
                continue;
            }
            let mut frame = RECT::default();
            let framed = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut frame as *mut RECT as *mut c_void,
                size_of::<RECT>() as u32,
            );
            let rect = if framed.is_ok() {
                rect_of(frame)
            } else {
                rect_of(window)
            };
            if rect[2] <= 0 || rect[3] <= 0 {
                continue;
            }
            let mut cloaked = 0u32;
            let is_cloaked = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut c_void, 4)
                .is_ok()
                && cloaked != 0;
            let owner = *owners.entry(pid).or_insert_with(|| proc::binding(pid));
            out.push(TopLevel {
                hwnd,
                pid,
                owner,
                rect,
                window: rect_of(window),
                on_screen: !is_cloaked && !IsIconic(hwnd).as_bool(),
            });
        }
    }
    out
}

/// A 32-bit top-down DIB section selected into a memory DC.
struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
    width: i32,
    height: i32,
}

impl Dib {
    fn new(width: i32, height: i32) -> Result<Dib, String> {
        if width <= 0 || height <= 0 || width > 16_384 || height > 16_384 {
            return Err(format!("refusing a {width}x{height} bitmap"));
        }
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            if dc.is_invalid() {
                return Err("CreateCompatibleDC failed".into());
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down rows
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(dc);
                    return Err(format!("CreateDIBSection {width}x{height} failed"));
                }
            };
            let old = SelectObject(dc, bitmap.into());
            Ok(Dib {
                dc,
                bitmap,
                old,
                bits,
                width,
                height,
            })
        }
    }

    fn rgb(&self) -> Result<Rgb, String> {
        unsafe {
            let _ = GdiFlush();
            let data =
                std::slice::from_raw_parts(self.bits as *const u8, self.width as usize * self.height as usize * 4);
            Rgb::from_zpixmap(data, self.width as u32, self.height as u32, &PixelFormat::BGRX)
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// The screen's pixels in `region` (`[x, y, w, h]`, screen pixels).
pub fn grab_screen(region: [i32; 4]) -> Result<Rgb, String> {
    let dib = Dib::new(region[2], region[3])?;
    unsafe {
        let screen = GetDC(None);
        let copied = BitBlt(
            dib.dc,
            0,
            0,
            region[2],
            region[3],
            Some(screen),
            region[0],
            region[1],
            ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
        );
        ReleaseDC(None, screen);
        copied.map_err(|e| format!("BitBlt: {e}"))?;
    }
    dib.rgb()
}

/// The part of `r` inside `within`, if any.
fn clip(r: Rect, within: Rect) -> Option<Rect> {
    let (x0, y0) = (r[0].max(within[0]), r[1].max(within[1]));
    let (x1, y1) = (
        (r[0] + r[2]).min(within[0] + within[2]),
        (r[1] + r[3]).min(within[1] + within[3]),
    );
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

/// `r` (global pixels) in the pixels of a canvas whose top-left is `origin`.
fn in_canvas(r: [i32; 4], origin: [i32; 2]) -> Rect {
    [
        (r[0] - origin[0]) as i64,
        (r[1] - origin[1]) as i64,
        r[2] as i64,
        r[3] as i64,
    ]
}

/// Private mode: `region` showing only `owner`'s windows, each drawn by
/// itself (PrintWindow), bottom to top, then masked to `keep` (global
/// rects). Returns the canvas and how many windows drew.
pub fn grab_private(region: [i32; 4], owner: TargetBinding, keep: Option<&[[f64; 4]]>) -> Result<(Rgb, u32), String> {
    let mut canvas = Rgb::black(region[2].max(0) as u32, region[3].max(0) as u32)?;
    let origin = [region[0], region[1]];
    let mine: Vec<TopLevel> = top_levels()
        .into_iter()
        .filter(|t| t.on_screen && t.owner == Some(owner))
        .collect();
    if mine.is_empty() {
        return Err("no_target_window: the target app has no window on screen".into());
    }
    let mut drawn = 0;
    for t in mine.iter().rev() {
        if !responsive(t.hwnd) {
            continue;
        }
        let Ok(dib) = Dib::new(t.window[2], t.window[3]) else {
            continue;
        };
        if !unsafe { PrintWindow(t.hwnd, dib.dc, PW_RENDERFULLCONTENT) }.as_bool() {
            continue;
        }
        let image = dib.rgb()?;
        let at = in_canvas(t.window, origin);
        let within = in_canvas(t.rect, origin);
        canvas.paint(&image, at[0], at[1], within);
        for kid in foreign_children(t.hwnd, t.pid) {
            if let Some(r) = clip(in_canvas(kid, origin), within) {
                canvas.black_out(r);
            }
        }
        drawn += 1;
    }
    if drawn == 0 {
        return Err("none of the target app's windows could draw itself (PrintWindow)".into());
    }
    if let Some(keep) = keep {
        // Whole pixels only: a mask edge never takes in a neighbour's pixel.
        let rects: Vec<Rect> = keep
            .iter()
            .map(|k| {
                let (x0, y0) = (
                    (k[0] - origin[0] as f64).ceil() as i64,
                    (k[1] - origin[1] as f64).ceil() as i64,
                );
                let (x1, y1) = (
                    (k[0] + k[2] - origin[0] as f64).floor() as i64,
                    (k[1] + k[3] - origin[1] as f64).floor() as i64,
                );
                [x0, y0, (x1 - x0).max(0), (y1 - y0).max(0)]
            })
            .collect();
        canvas.keep_only(&rects);
    }
    Ok((canvas, drawn))
}

/// The Capture seam over GDI.
pub struct Screen {
    own_pid: u32,
    /// The app instance `find_target` bound: a Private-mode frame shows only
    /// its windows.
    bound: Option<TargetBinding>,
}

impl Screen {
    pub fn new() -> Screen {
        Screen {
            own_pid: std::process::id(),
            bound: None,
        }
    }

    /// Bind Private-mode frames to `target` (`find_target` does it too).
    pub fn bind(&mut self, target: TargetBinding) {
        self.bound = Some(target);
    }
}

impl Default for Screen {
    fn default() -> Self {
        Screen::new()
    }
}

impl Capture for Screen {
    fn displays(&self) -> Vec<DisplayInfo> {
        monitors()
            .into_iter()
            .map(|m| DisplayInfo {
                id: m.id,
                width_pt: m.rect[2] as f64,
                height_pt: m.rect[3] as f64,
                scale: 1.0,
                origin: [m.rect[0] as f64, m.rect[1] as f64],
            })
            .collect()
    }

    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        monitors()
            .into_iter()
            .find(|m| m.id == display)
            .map(|m| m.rect.map(f64::from))
    }

    fn windows(&self) -> Vec<WindowInfo> {
        top_levels()
            .into_iter()
            .filter_map(|t| {
                Some(WindowInfo {
                    owner: t.owner?,
                    rect: t.rect.map(f64::from),
                    on_screen: t.on_screen,
                })
            })
            .collect()
    }

    fn grab(&mut self, _display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        let region = plan.region.map(|v| v.round() as i32);
        // A plan that keeps only some rects is Private mode: only the bound
        // instance's own windows, and without one nothing.
        let (image, owner) = match &plan.keep {
            Some(keep) => {
                let owner = self.bound.ok_or("capture: Private mode without a bound target")?;
                (grab_private(region, owner, Some(keep.as_slice()))?.0, Some(owner))
            }
            None => (grab_screen(region)?, None),
        };
        let (jpeg, width, height) = image.frame()?;
        Ok(Frame {
            jpeg,
            width,
            height,
            owner,
        })
    }

    fn find_target(&mut self, name: &str) -> Result<TargetBinding, String> {
        let mut front = 0u32;
        unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut front));
        }
        let mut exes: HashMap<u32, Option<String>> = HashMap::new();
        let candidates: Vec<Candidate> = top_levels()
            .into_iter()
            .filter(|t| t.on_screen)
            .filter_map(|t| {
                let exe = exes.entry(t.pid).or_insert_with(|| proc::exe_name(t.pid)).clone()?;
                Some(Candidate {
                    pid: t.pid,
                    exe,
                    foreground: t.pid == front,
                })
            })
            .collect();
        let pid = target::pick(name, &candidates, self.own_pid)?;
        let binding = proc::binding(pid).ok_or(format!("no running process with pid {pid}"))?;
        self.bound = Some(binding);
        Ok(binding)
    }
}
