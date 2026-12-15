//! X11: monitors (RandR), the top-level windows and the app instance that
//! owns each, full-screen capture from the root window, Private-mode capture
//! from the target's own windows, and finding a target app by name.
//!
//! Window owners come from the X server itself (XRes: the pid of the client
//! that created the window, so an app cannot claim another app's pid), else
//! from `_NET_WM_PID`, and are pinned with the /proc start time.
//!
//! Private-mode frames hold the target's pixels only:
//! - A window whose frame has its own pixmap (Composite: every window under a
//!   compositing manager) is read from that pixmap. Other windows on top of
//!   it never show; its covered parts do.
//! - Otherwise only the parts of it that no other app's window covers are
//!   read from the screen. Covered parts stay black.
//! - A window is used once it has kept its size for [`SETTLE`]: a new or
//!   resized window starts as a copy of what was under it until the app
//!   repaints.
//!
//! [`InputMonitor`] watches the user's keyboard and pointer (XInput2 raw
//! events) on a connection of its own, so Esc twice can stop a session.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::cookie::Cookie;
use x11rb::protocol::composite::{self, ConnectionExt as _};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::Event;
use x11rb::protocol::res::{self, ClientIdMask, ClientIdSpec, ConnectionExt as _, QueryClientIdsReply};
use x11rb::protocol::xinput::{self, ConnectionExt as _, XIEventMask};
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, GetGeometryReply, GetPropertyReply, GetWindowAttributesReply, ImageFormat, ImageOrder,
    MapState, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use freefall_client_core::backend::{Capture, Frame, Monitor};
use freefall_client_core::privacy::{CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use freefall_client_core::protocol::DisplayInfo;
use freefall_client_core::safety::{UserEvent, UserEventKind};

use freefall_client_core::image::{self, PixelFormat, Rect, Rgb};
use crate::proc::{self, ProcProbe};

/// How long a new or resized window must keep its size before it is captured.
pub const SETTLE: Duration = Duration::from_millis(250);
/// GetImage requests are split into strips of at most this many bytes.
const STRIP_BYTES: usize = 8 << 20;
/// Children searched per window and level when looking for an app window.
const MAX_CHILDREN: usize = 64;

fn err(e: impl std::fmt::Display) -> String {
    format!("X11: {e}")
}

struct Atoms {
    wm_state: u32,
    net_wm_pid: u32,
    net_wm_state: u32,
    hidden: u32,
    active_window: u32,
}

/// One top-level window, as the window manager shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct TopLevel {
    /// The child of the root window: a window manager frame, or the app's
    /// own window when nothing reparents it.
    pub frame: Window,
    /// The app's window: the frame's descendant with WM_STATE, else the frame.
    pub client: Window,
    /// Frame rectangle in root coordinates, border included.
    pub frame_rect: Rect,
    /// The app window's rectangle in root coordinates.
    pub rect: Rect,
    /// Where the app window sits in the frame's pixmap.
    pub offset: (i64, i64),
    pub frame_depth: u8,
    pub frame_visual: u32,
    pub override_redirect: bool,
    pub viewable: bool,
    /// Minimized (_NET_WM_STATE_HIDDEN).
    pub hidden: bool,
    pub owner: Option<TargetBinding>,
    /// WM_CLASS instance and class.
    pub class: Vec<String>,
}

pub struct X11 {
    conn: RustConnection,
    screen: usize,
    root: Window,
    atoms: Atoms,
    res: bool,
    composite: bool,
    randr: bool,
    /// Target windows seen: size, and since when they have had it.
    seen: HashMap<Window, ((i64, i64), Instant)>,
}

enum PidCookie<'a> {
    Res(Cookie<'a, RustConnection, QueryClientIdsReply>),
    Prop(Cookie<'a, RustConnection, GetPropertyReply>),
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let (x0, y0) = (a[0].max(b[0]), a[1].max(b[1]));
    let (x1, y1) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

/// A rectangle in global points to whole pixels (X11 points are pixels).
fn to_rect(r: [f64; 4]) -> Rect {
    [r[0].round() as i64, r[1].round() as i64, r[2].round() as i64, r[3].round() as i64]
}

/// The pixels fully inside `k` (global points), relative to `origin`.
fn inner(k: [f64; 4], origin: Rect) -> Rect {
    let (x0, y0) = ((k[0] - origin[0] as f64).ceil() as i64, (k[1] - origin[1] as f64).ceil() as i64);
    let (x1, y1) = ((k[0] + k[2] - origin[0] as f64).floor() as i64, (k[1] + k[3] - origin[1] as f64).floor() as i64);
    [x0, y0, (x1 - x0).max(0), (y1 - y0).max(0)]
}

impl X11 {
    /// Connect to `$DISPLAY`.
    pub fn connect() -> Result<X11, String> {
        X11::connect_to(None)
    }

    /// Connect to `display` (such as ":1"), or `$DISPLAY`.
    pub fn connect_to(display: Option<&str>) -> Result<X11, String> {
        let (conn, screen) = x11rb::connect(display).map_err(|e| format!("cannot open the X display: {e}"))?;
        let root = conn.setup().roots.get(screen).ok_or("X11: no such screen")?.root;
        let names = ["WM_STATE", "_NET_WM_PID", "_NET_WM_STATE", "_NET_WM_STATE_HIDDEN", "_NET_ACTIVE_WINDOW"];
        let cookies = names.map(|n| conn.intern_atom(false, n.as_bytes()));
        let mut ids = [0u32; 5];
        for (id, c) in ids.iter_mut().zip(cookies) {
            *id = c.map_err(err)?.reply().map_err(err)?.atom;
        }
        let has = |name: &'static str| conn.extension_information(name).ok().flatten().is_some();
        let res = has(res::X11_EXTENSION_NAME)
            && conn.res_query_version(1, 2).ok().and_then(|c| c.reply().ok()).is_some_and(|r| (r.server_major, r.server_minor) >= (1, 2));
        let composite = has(composite::X11_EXTENSION_NAME)
            && conn
                .composite_query_version(0, 4)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|r| (r.major_version, r.minor_version) >= (0, 2));
        let randr = has(randr::X11_EXTENSION_NAME)
            && conn
                .randr_query_version(1, 5)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|r| (r.major_version, r.minor_version) >= (1, 5));
        let atoms = Atoms { wm_state: ids[0], net_wm_pid: ids[1], net_wm_state: ids[2], hidden: ids[3], active_window: ids[4] };
        Ok(X11 { conn, screen, root, atoms, res, composite, randr, seen: HashMap::new() })
    }

    /// Whether window owners come from the server (XRes) rather than from
    /// what each app claims (`_NET_WM_PID`).
    pub fn owners_from_server(&self) -> bool {
        self.res
    }

    pub fn root(&self) -> Window {
        self.root
    }

    /// A text property of the root window (such as `AT_SPI_BUS`), if set.
    pub fn root_string(&self, name: &str) -> Option<String> {
        let atom = self.conn.intern_atom(true, name.as_bytes()).ok()?.reply().ok()?.atom;
        if atom == 0 {
            return None;
        }
        let r = self.prop(self.root, atom, AtomEnum::ANY.into(), 1024).ok()?.reply().ok()?;
        String::from_utf8(r.value).ok().map(|s| s.trim_end_matches('\0').to_string()).filter(|s| !s.is_empty())
    }

    fn format(&self, depth: u8, visual: u32) -> Result<PixelFormat, String> {
        let setup = self.conn.setup();
        let f = setup.pixmap_formats.iter().find(|f| f.depth == depth).ok_or_else(|| err(format!("no format for depth {depth}")))?;
        let v = setup.roots[self.screen]
            .allowed_depths
            .iter()
            .flat_map(|d| &d.visuals)
            .find(|v| v.visual_id == visual)
            .ok_or_else(|| err(format!("unknown visual {visual:#x}")))?;
        Ok(PixelFormat {
            bits_per_pixel: f.bits_per_pixel,
            scanline_pad: f.scanline_pad,
            msb_first: setup.image_byte_order == ImageOrder::MSB_FIRST,
            red_mask: v.red_mask,
            green_mask: v.green_mask,
            blue_mask: v.blue_mask,
        })
    }

    /// The monitors, primary first, numbered from 1. Without RandR 1.5, the
    /// whole screen is display 1.
    pub fn monitors(&self) -> Vec<DisplayInfo> {
        let screen = &self.conn.setup().roots[self.screen];
        let mut found: Vec<(bool, Rect)> = Vec::new();
        if self.randr
            && let Ok(reply) = self.conn.randr_get_monitors(self.root, true).map_err(err).and_then(|c| c.reply().map_err(err))
        {
            found = reply
                .monitors
                .iter()
                .filter(|m| m.width > 0 && m.height > 0)
                .map(|m| (m.primary, [m.x as i64, m.y as i64, m.width as i64, m.height as i64]))
                .collect();
        }
        if found.is_empty() {
            found.push((true, [0, 0, screen.width_in_pixels as i64, screen.height_in_pixels as i64]));
        }
        found.sort_by_key(|(primary, r)| (!primary, r[0], r[1]));
        found
            .iter()
            .enumerate()
            .map(|(i, (_, r))| DisplayInfo {
                id: i as u32 + 1,
                width_pt: r[2] as f64,
                height_pt: r[3] as f64,
                scale: 1.0,
                origin: [r[0] as f64, r[1] as f64],
            })
            .collect()
    }

    fn prop(&self, w: Window, prop: u32, ty: u32, long_len: u32) -> Result<Cookie<'_, RustConnection, GetPropertyReply>, String> {
        self.conn.get_property(false, w, prop, ty, 0, long_len).map_err(err)
    }

    fn pid_cookie(&self, w: Window) -> Result<PidCookie<'_>, String> {
        Ok(if self.res {
            PidCookie::Res(
                self.conn
                    .res_query_client_ids(&[ClientIdSpec { client: w, mask: ClientIdMask::LOCAL_CLIENT_PID }])
                    .map_err(err)?,
            )
        } else {
            PidCookie::Prop(self.prop(w, self.atoms.net_wm_pid, AtomEnum::CARDINAL.into(), 1)?)
        })
    }

    /// Every top-level window, bottom of the stack first.
    pub fn top_levels(&self) -> Result<Vec<TopLevel>, String> {
        let c = &self.conn;
        let children = c.query_tree(self.root).map_err(err)?.reply().map_err(err)?.children;
        let any: u32 = AtomEnum::ANY.into();
        // 1) Every root child: attributes, geometry, and whether it is an app window.
        let first = children
            .iter()
            .map(|&w| {
                Ok((
                    w,
                    c.get_window_attributes(w).map_err(err)?,
                    c.get_geometry(w).map_err(err)?,
                    self.prop(w, self.atoms.wm_state, any, 1)?,
                ))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut tops: Vec<(Window, GetWindowAttributesReply, GetGeometryReply, bool)> = Vec::new();
        for (w, a, g, s) in first {
            let (Ok(a), Ok(g)) = (a.reply(), g.reply()) else { continue }; // gone meanwhile
            let state = s.reply().is_ok_and(|r| r.type_ != 0);
            if a.class != WindowClass::INPUT_ONLY {
                tops.push((w, a, g, state));
            }
        }
        // 2) Under a reparenting window manager the app window is a
        //    descendant of the frame, the one with WM_STATE.
        let mut client: Vec<Window> = tops.iter().map(|t| t.0).collect();
        let mut done: Vec<bool> = tops.iter().map(|t| t.3 || t.1.override_redirect || t.1.map_state != MapState::VIEWABLE).collect();
        let mut frontier: Vec<(usize, Window)> = tops.iter().enumerate().filter(|(i, _)| !done[*i]).map(|(i, t)| (i, t.0)).collect();
        for _level in 0..3 {
            if frontier.is_empty() {
                break;
            }
            let trees = frontier.iter().map(|&(i, w)| Ok((i, c.query_tree(w).map_err(err)?))).collect::<Result<Vec<_>, String>>()?;
            let mut kids = Vec::new();
            for (i, t) in trees {
                if let Ok(r) = t.reply() {
                    kids.extend(r.children.iter().take(MAX_CHILDREN).map(|&k| (i, k)));
                }
            }
            let states = kids.iter().map(|&(i, k)| Ok((i, k, self.prop(k, self.atoms.wm_state, any, 1)?))).collect::<Result<Vec<_>, String>>()?;
            let mut next = Vec::new();
            for (i, k, s) in states {
                if done[i] {
                    continue;
                }
                if s.reply().is_ok_and(|r| r.type_ != 0) {
                    client[i] = k;
                    done[i] = true;
                } else {
                    next.push((i, k));
                }
            }
            frontier = next.into_iter().filter(|(i, _)| !done[*i]).collect();
        }
        // 3) The app windows: state, position, class, minimized, owner.
        let asks = tops
            .iter()
            .zip(&client)
            .map(|(t, &cw)| {
                let own = cw != t.0;
                Ok((
                    if own { Some(c.get_window_attributes(cw).map_err(err)?) } else { None },
                    if own { Some(c.get_geometry(cw).map_err(err)?) } else { None },
                    c.translate_coordinates(cw, self.root, 0, 0).map_err(err)?,
                    self.prop(cw, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into(), 64)?,
                    self.prop(cw, self.atoms.net_wm_state, AtomEnum::ATOM.into(), 32)?,
                    self.pid_cookie(cw)?,
                ))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut out = Vec::new();
        for ((t, &cw), (ca, cg, tr, class, state, pid)) in tops.iter().zip(&client).zip(asks) {
            let (frame, a, g) = (t.0, &t.1, &t.2);
            let ca = match ca.map(|c| c.reply()) {
                Some(Ok(r)) => Some(r),
                Some(Err(_)) => continue,
                None => None,
            };
            let cg = match cg.map(|c| c.reply()) {
                Some(Ok(r)) => Some(r),
                Some(Err(_)) => continue,
                None => None,
            };
            let Ok(tr) = tr.reply() else { continue };
            let bw = g.border_width as i64;
            let frame_rect = [g.x as i64, g.y as i64, g.width as i64 + 2 * bw, g.height as i64 + 2 * bw];
            let (cw_w, cw_h) = cg.as_ref().map_or((g.width, g.height), |cg| (cg.width, cg.height));
            let rect = [tr.dst_x as i64, tr.dst_y as i64, cw_w as i64, cw_h as i64];
            let client_viewable = ca.as_ref().is_none_or(|ca| ca.map_state == MapState::VIEWABLE);
            let class = class
                .reply()
                .map(|r| r.value.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect())
                .unwrap_or_default();
            let hidden = state.reply().ok().and_then(|r| r.value32().map(|mut v| v.any(|a| a == self.atoms.hidden))).unwrap_or(false);
            let pid = match pid {
                PidCookie::Res(c) => c.reply().ok().and_then(|r| r.ids.first().and_then(|v| v.value.first().copied())),
                PidCookie::Prop(c) => c.reply().ok().and_then(|r| r.value32().and_then(|mut v| v.next())),
            };
            let owner = pid.filter(|p| *p > 0).and_then(|pid| ProcProbe.start_time(pid).map(|start_time| TargetBinding { pid, start_time }));
            out.push(TopLevel {
                frame,
                client: cw,
                frame_rect,
                rect,
                offset: (rect[0] - frame_rect[0], rect[1] - frame_rect[1]),
                frame_depth: g.depth,
                frame_visual: a.visual,
                override_redirect: a.override_redirect,
                viewable: a.map_state == MapState::VIEWABLE && client_viewable,
                hidden,
                owner,
                class,
            });
        }
        Ok(out)
    }

    /// The app instance that owns the active window, per the window manager.
    pub fn active_owner(&self, tops: &[TopLevel]) -> Option<TargetBinding> {
        let reply = self.prop(self.root, self.atoms.active_window, AtomEnum::WINDOW.into(), 1).ok()?.reply().ok()?;
        let w = reply.value32()?.next()?;
        tops.iter().find(|t| t.client == w || t.frame == w).and_then(|t| t.owner)
    }

    /// Pixels of `r` from a drawable, in strips so no reply gets huge.
    fn read(&self, drawable: u32, r: Rect, fmt: PixelFormat) -> Result<Rgb, String> {
        if r[2] <= 0 || r[3] <= 0 || r[2] > u16::MAX as i64 || r[3] > u16::MAX as i64 {
            return Err(err(format!("bad capture size {}x{}", r[2], r[3])));
        }
        let coord = |v: i64| i16::try_from(v).map_err(|_| err("capture outside the X11 coordinate range"));
        let (w, h) = (r[2] as u32, r[3] as u32);
        let mut out = Rgb::black(w, h)?;
        let rows = (STRIP_BYTES / fmt.stride(w).max(1)).clamp(1, h as usize) as i64;
        let mut asks = Vec::new();
        let mut y = 0;
        while y < r[3] {
            let n = rows.min(r[3] - y);
            asks.push((y, n, self.conn.get_image(ImageFormat::Z_PIXMAP, drawable, coord(r[0])?, coord(r[1] + y)?, w as u16, n as u16, !0).map_err(err)?));
            y += n;
        }
        for (y, n, ask) in asks {
            let img = ask.reply().map_err(err)?;
            let strip = Rgb::from_zpixmap(&img.data, w, n as u32, &fmt)?;
            out.paint(&strip, 0, y, [0, 0, w as i64, h as i64]);
        }
        Ok(out)
    }

    /// What the screen shows in `r` (root coordinates).
    pub fn grab_root(&self, r: Rect) -> Result<Rgb, String> {
        let screen = &self.conn.setup().roots[self.screen];
        let fmt = self.format(screen.root_depth, screen.root_visual)?;
        self.read(self.root, r, fmt)
    }

    /// The app window's own pixels, from its frame's pixmap. None when the
    /// frame has no pixmap of its own (nothing redirects it).
    fn own_pixels(&self, t: &TopLevel) -> Option<Rgb> {
        if !self.composite {
            return None;
        }
        let fmt = self.format(t.frame_depth, t.frame_visual).ok()?;
        let pixmap = self.conn.generate_id().ok()?;
        // Errors of these two come back on the GetImage, which then fails.
        drop(self.conn.composite_name_window_pixmap(t.frame, pixmap).ok()?);
        let img = self.read(pixmap, [t.offset.0, t.offset.1, t.rect[2], t.rect[3]], fmt).ok();
        drop(self.conn.free_pixmap(pixmap));
        img
    }

    /// Note the size of each window of `owner` and how long until every one
    /// has kept its size for SETTLE.
    fn settle_wait(&mut self, tops: &[TopLevel], owner: TargetBinding, now: Instant) -> Duration {
        let mine: Vec<&TopLevel> = tops.iter().filter(|t| t.owner == Some(owner) && t.viewable && !t.hidden).collect();
        self.seen.retain(|w, _| mine.iter().any(|t| t.client == *w));
        let mut wait = Duration::ZERO;
        for t in mine {
            let size = (t.rect[2], t.rect[3]);
            let e = self.seen.entry(t.client).or_insert((size, now));
            if e.0 != size {
                *e = (size, now);
            }
            wait = wait.max(SETTLE.saturating_sub(now - e.1));
        }
        wait
    }

    fn settled(&self, t: &TopLevel, now: Instant) -> bool {
        self.seen.get(&t.client).is_some_and(|(size, since)| *size == (t.rect[2], t.rect[3]) && now - *since >= SETTLE)
    }

    /// Private mode: the target's windows only, on black, masked to `keep`.
    pub fn grab_private(&mut self, plan: &CapturePlan, owner: TargetBinding) -> Result<(Rgb, u32), String> {
        let region = to_rect(plan.region);
        let mut tops = self.top_levels()?;
        let wait = self.settle_wait(&tops, owner, Instant::now());
        if !wait.is_zero() {
            std::thread::sleep(wait);
            tops = self.top_levels()?;
            self.settle_wait(&tops, owner, Instant::now());
        }
        let now = Instant::now();
        let mut canvas = Rgb::black(region[2].max(1) as u32, region[3].max(1) as u32)?;
        let mut shown = 0;
        for (i, t) in tops.iter().enumerate() {
            if t.owner != Some(owner) || !t.viewable || t.hidden || !self.settled(t, now) {
                continue;
            }
            let at = [t.rect[0] - region[0], t.rect[1] - region[1], t.rect[2], t.rect[3]];
            shown += 1;
            if let Some(img) = self.own_pixels(t) {
                canvas.paint(&img, at[0], at[1], at);
                continue;
            }
            let above: Vec<Rect> = tops[i + 1..].iter().filter(|o| o.viewable && o.owner != Some(owner)).map(|o| o.frame_rect).collect();
            for part in image::uncovered(t.rect, &above) {
                if let Some(part) = intersect(part, region) {
                    let img = self.grab_root(part)?;
                    canvas.paint(&img, part[0] - region[0], part[1] - region[1], at);
                }
            }
        }
        let keep: Vec<Rect> = plan.keep.iter().flatten().map(|k| inner(*k, region)).collect();
        canvas.keep_only(&keep);
        Ok((canvas, shown))
    }

    /// The app instance `name` stands for: `pid:N`, or the WM_CLASS, command
    /// or executable name of an app with a window on screen (any case).
    pub fn find(&self, name: &str) -> Result<TargetBinding, String> {
        if let Some(pid) = name.strip_prefix("pid:") {
            let pid: u32 = pid.trim().parse().map_err(|_| format!("bad pid in {name}"))?;
            let start_time = ProcProbe.start_time(pid).ok_or(format!("no process {pid}"))?;
            return Ok(TargetBinding { pid, start_time });
        }
        let want = name.trim().to_lowercase();
        let tops = self.top_levels()?;
        let me = std::process::id();
        let mut found: Vec<TargetBinding> = Vec::new();
        for t in tops.iter().filter(|t| t.viewable && !t.hidden) {
            let Some(owner) = t.owner else { continue };
            if owner.pid == me || found.contains(&owner) {
                continue;
            }
            let names = t.class.iter().cloned().chain(proc::names(owner.pid));
            if names.map(|n| n.to_lowercase()).any(|n| n == want) {
                found.push(owner);
            }
        }
        match found.len() {
            0 => Err(format!("no app named {name} has a window on this screen (or use pid:N)")),
            1 => Ok(found[0]),
            n => self.active_owner(&tops).filter(|a| found.contains(a)).ok_or_else(|| {
                let pids: Vec<String> = found.iter().map(|b| b.pid.to_string()).collect();
                format!("{n} apps are named {name} (pids {}); pick one with pid:N", pids.join(", "))
            }),
        }
    }
}

impl Capture for X11 {
    fn displays(&self) -> Vec<DisplayInfo> {
        self.monitors()
    }

    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        self.monitors().into_iter().find(|d| d.id == display).map(|d| [d.origin[0], d.origin[1], d.width_pt, d.height_pt])
    }

    /// App windows with a known owner. On an X11 error: none, so Private
    /// mode captures nothing.
    fn windows(&self) -> Vec<WindowInfo> {
        self.top_levels()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|t| {
                let owner = t.owner?;
                let r = t.rect;
                Some(WindowInfo { owner, rect: [r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64], on_screen: t.viewable && !t.hidden })
            })
            .collect()
    }

    fn grab(&mut self, _display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        let (canvas, owner) = match plan.owner {
            Some(owner) => (self.grab_private(plan, owner)?.0, Some(owner)),
            None => (self.grab_root(to_rect(plan.region))?, None),
        };
        let (jpeg, width, height) = canvas.frame()?;
        Ok(Frame { jpeg, width, height, owner })
    }

    fn find_target(&mut self, name: &str) -> Result<TargetBinding, String> {
        self.find(name)
    }
}

/// Mouse motion reported at most this often.
const MOTION_EVERY_MS: u32 = 40;
/// XK_Escape.
const ESCAPE_KEYSYM: u32 = 0xff1b;

/// The user's keyboard and pointer, from XInput2 raw events on the root
/// window: they arrive whichever window has the focus, even while another
/// client grabs the keyboard. A thread reads them on a connection of its own.
pub struct InputMonitor {
    rx: Receiver<UserEvent>,
    gone: bool,
}

/// The keycodes that type Escape in the current keyboard mapping.
fn escape_keycodes(conn: &RustConnection) -> Vec<u32> {
    let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let found: Option<Vec<u32>> = (|| {
        let r = conn.get_keyboard_mapping(min, max.checked_sub(min)? + 1).ok()?.reply().ok()?;
        let per = (r.keysyms_per_keycode as usize).max(1);
        Some(r.keysyms.chunks(per).enumerate().filter(|(_, syms)| syms.contains(&ESCAPE_KEYSYM)).map(|(i, _)| min as u32 + i as u32).collect())
    })();
    found.filter(|k| !k.is_empty()).unwrap_or(vec![9]) // 9: Escape under evdev
}

/// X server time (milliseconds, wraps after 49 days) to seconds.
#[derive(Default)]
struct ServerClock {
    last: Option<u32>,
    wraps: u64,
}

impl ServerClock {
    fn seconds(&mut self, ms: u32) -> f64 {
        if let Some(last) = self.last
            && ms < last
            && last - ms > u32::MAX / 2
        {
            self.wraps += 1;
        }
        self.last = Some(ms);
        ((self.wraps << 32) + ms as u64) as f64 / 1000.0
    }
}

fn watch(conn: RustConnection, tx: Sender<UserEvent>) {
    let mut escapes = escape_keycodes(&conn);
    let mut clock = ServerClock::default();
    let mut last_motion: Option<u32> = None;
    // Buttons 4 to 7 are wheel steps.
    let wheel = |b: u32| (4..=7).contains(&b);
    loop {
        let Ok(event) = conn.wait_for_event() else { return }; // the display went away
        let (kind, time) = match event {
            Event::XinputRawKeyPress(e) => (UserEventKind::KeyDown { escape: escapes.contains(&e.detail) }, e.time),
            Event::XinputRawKeyRelease(e) => (UserEventKind::KeyUp, e.time),
            Event::XinputRawButtonPress(e) if wheel(e.detail) => (UserEventKind::Scroll, e.time),
            Event::XinputRawButtonPress(e) => (UserEventKind::MouseDown, e.time),
            Event::XinputRawButtonRelease(e) if !wheel(e.detail) => (UserEventKind::MouseUp, e.time),
            Event::XinputRawMotion(e) => {
                if last_motion.is_some_and(|t| e.time.wrapping_sub(t) < MOTION_EVERY_MS) {
                    continue;
                }
                last_motion = Some(e.time);
                (UserEventKind::MouseMove, e.time)
            }
            Event::MappingNotify(_) => {
                escapes = escape_keycodes(&conn);
                continue;
            }
            _ => continue,
        };
        if tx.send(UserEvent { kind, tag: 0, t: clock.seconds(time) }).is_err() {
            return; // the monitor was dropped
        }
    }
}

impl InputMonitor {
    /// Watch `$DISPLAY`. Fails without XInput 2.
    pub fn start() -> Result<InputMonitor, String> {
        InputMonitor::start_on(None)
    }

    /// Watch `display` (such as ":1"), or `$DISPLAY`.
    pub fn start_on(display: Option<&str>) -> Result<InputMonitor, String> {
        let (conn, screen) = x11rb::connect(display).map_err(|e| format!("cannot open the X display: {e}"))?;
        let root = conn.setup().roots.get(screen).ok_or("X11: no such screen")?.root;
        let v = conn.xinput_xi_query_version(2, 2).map_err(err)?.reply().map_err(|_| "X11: the server has no XInput 2".to_string())?;
        if v.major_version < 2 {
            return Err("X11: the server has no XInput 2".into());
        }
        let mask = XIEventMask::RAW_KEY_PRESS
            | XIEventMask::RAW_KEY_RELEASE
            | XIEventMask::RAW_BUTTON_PRESS
            | XIEventMask::RAW_BUTTON_RELEASE
            | XIEventMask::RAW_MOTION;
        // Device 1: XIAllMasterDevices.
        conn.xinput_xi_select_events(root, &[xinput::EventMask { deviceid: 1, mask: vec![mask] }])
            .map_err(err)?
            .check()
            .map_err(err)?;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("freefall-input".into()).spawn(move || watch(conn, tx)).map_err(err)?;
        Ok(InputMonitor { rx, gone: false })
    }
}

impl Monitor for InputMonitor {
    /// When the watcher stops (the display went away), Esc twice, once: the
    /// session must not run on without its stop key.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rects_round_inward_for_masks() {
        assert_eq!(to_rect([1.4, 2.6, 10.0, 20.0]), [1, 3, 10, 20]);
        assert_eq!(inner([10.5, 20.0, 5.0, 5.5], [10, 20, 100, 100]), [1, 0, 4, 5]);
        assert_eq!(inner([0.0, 0.0, 1.0, 1.0], [5, 5, 10, 10]), [-5, -5, 1, 1]);
        assert_eq!(intersect([0, 0, 10, 10], [5, 5, 10, 10]), Some([5, 5, 5, 5]));
        assert_eq!(intersect([0, 0, 10, 10], [10, 0, 5, 5]), None);
    }

    #[test]
    fn server_time_counts_across_the_wrap() {
        let mut c = ServerClock::default();
        assert_eq!(c.seconds(1_500), 1.5);
        assert_eq!(c.seconds(u32::MAX - 999), (u32::MAX - 999) as f64 / 1000.0);
        assert_eq!(c.seconds(500), ((1u64 << 32) + 500) as f64 / 1000.0);
        assert_eq!(c.seconds(400), ((1u64 << 32) + 400) as f64 / 1000.0); // a little back: no wrap
    }
}
