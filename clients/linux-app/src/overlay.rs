//! The X side of the app: the Drop's window, the talk keys, the pointer,
//! the screens, the app in front. One connection, the UI thread's.
//!
//! The Drop's window is an ARGB (depth 32) override-redirect window: no
//! window manager frames, moves or focuses it, and a click on it leaves the
//! keyboard where it was. Each frame is put into a pixmap and copied to the
//! window in one request, so a compositor never shows half a frame. Clicks
//! reach it only over what takes them (the SHAPE extension's input region:
//! the buttons, the Drop's body, the open menu); elsewhere they go to the
//! window below. Without a compositor an ARGB window shows no transparency,
//! so its bounding region is then cut to the Drop's own pixels.
//!
//! X11 has no way to keep a window out of screenshots, so the session's
//! full-screen grabs hide it: [`hide_for_grab`] empties its bounding region
//! from the worker's connection, waits for the screen to repaint, and puts
//! it back after the grab. [`shield`] empties its input region while the
//! agent clicks (Drive mode), so the agent's clicks never land on the Drop.
//! Both go through [`SHAPES`], which the UI updates too.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use freefall_app_core::drop::{Canvas, P, Rect};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::errors::ConnectionError;
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::{
    AtomEnum, ClipOrdering, ColormapAlloc, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux,
    EventMask, Grab, GrabMode, GrabStatus, Gravity, ImageFormat, ImageOrder, KeyButMask, ModMask, PropMode, Rectangle,
    StackMode, VisualClass, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};

fn e(err: impl std::fmt::Display) -> String {
    format!("x11: {err}")
}

/// The Drop's window, for the worker's connection; 0 until it exists.
static WINDOW: AtomicU32 = AtomicU32::new(0);
/// The window is mapped and has something drawn.
static VISIBLE: AtomicBool = AtomicBool::new(false);
static SHAPES: Mutex<Shapes> = Mutex::new(Shapes::new());

/// How long a full-screen grab waits for the screen to repaint without the
/// Drop (a compositor's next frame, or the apps below redrawing).
const REPAINT: Duration = Duration::from_millis(45);
/// How long the agent's clicks keep the Drop from taking clicks.
pub const SHIELD: Duration = Duration::from_millis(1500);

/// The window's regions: what the UI wants, and what overrides it.
struct Shapes {
    /// What shows; None: the whole window (with a compositor).
    bounding: Option<Vec<Rectangle>>,
    /// What takes clicks.
    input: Vec<Rectangle>,
    /// A screenshot is being taken: nothing shows, nothing takes clicks.
    grabbing: bool,
    /// The agent clicks until then: nothing takes clicks.
    shield_until: Option<Instant>,
}

impl Shapes {
    const fn new() -> Shapes {
        Shapes {
            bounding: None,
            input: Vec::new(),
            grabbing: false,
            shield_until: None,
        }
    }

    fn shielded(&self, now: Instant) -> bool {
        self.shield_until.is_some_and(|t| now < t)
    }
}

fn lock() -> std::sync::MutexGuard<'static, Shapes> {
    SHAPES.lock().unwrap_or_else(|p| p.into_inner())
}

/// Put `s` on `win` from `conn`, then wait for the server to have it.
fn apply(conn: &RustConnection, win: Window, s: &Shapes) -> Result<(), ConnectionError> {
    if s.grabbing {
        conn.shape_rectangles(SO::SET, SK::BOUNDING, ClipOrdering::UNSORTED, win, 0, 0, &[])?;
    } else {
        match &s.bounding {
            None => conn.shape_mask(SO::SET, SK::BOUNDING, win, 0, 0, NONE)?,
            Some(r) => conn.shape_rectangles(SO::SET, SK::BOUNDING, ClipOrdering::UNSORTED, win, 0, 0, r)?,
        };
    }
    let input: &[Rectangle] = if s.grabbing || s.shielded(Instant::now()) {
        &[]
    } else {
        &s.input
    };
    conn.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, win, 0, 0, input)?;
    conn.sync().map_err(|_| ConnectionError::UnknownError)
}

/// The Drop out of a screenshot: hidden until this is dropped.
pub struct Hidden<'a> {
    conn: &'a RustConnection,
    win: Window,
}

impl Drop for Hidden<'_> {
    fn drop(&mut self) {
        let mut s = lock();
        s.grabbing = false;
        let _ = apply(self.conn, self.win, &s);
    }
}

/// Hide the Drop for a full-screen grab, from the grabbing thread's own
/// connection; None when nothing shows. Waits until the screen no longer
/// shows it.
pub fn hide_for_grab(conn: &RustConnection) -> Option<Hidden<'_>> {
    let win = WINDOW.load(Ordering::SeqCst);
    if win == 0 || !VISIBLE.load(Ordering::SeqCst) {
        return None;
    }
    {
        let mut s = lock();
        s.grabbing = true;
        if apply(conn, win, &s).is_err() {
            s.grabbing = false;
            return None;
        }
    }
    std::thread::sleep(REPAINT);
    Some(Hidden { conn, win })
}

/// The agent is about to click: the Drop takes no clicks for [`SHIELD`].
pub fn shield(conn: &RustConnection) {
    let win = WINDOW.load(Ordering::SeqCst);
    if win == 0 {
        return;
    }
    let mut s = lock();
    s.shield_until = Some(Instant::now() + SHIELD);
    let _ = apply(conn, win, &s);
}

// ----- pure helpers -----

/// `Xft.dpi` from the RESOURCE_MANAGER string, as pixels per point (1 at 96).
pub fn scale_from_resources(text: &str) -> Option<f64> {
    text.lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim() == "Xft.dpi")
        .and_then(|(_, v)| v.trim().parse::<f64>().ok())
        .filter(|d| (48.0..=480.0).contains(d))
        .map(|d| (d / 96.0).max(1.0))
}

/// Where a window of size `size` must be to hold `want`, given where it
/// is: it stays while `want` fits (no move, no resize, nothing for a
/// compositor to catch half done), else it takes `want` with room around
/// it, so a moving Drop rarely needs another move. Once it has been much
/// bigger than needed for `shrink_after`, it shrinks.
pub fn place(
    have: Option<Rect>,
    want: Rect,
    room: f64,
    bigger_since: Option<f64>,
    now: f64,
    shrink_after: f64,
) -> Rect {
    let roomy = Rect {
        x: (want.x - room).floor(),
        y: (want.y - room).floor(),
        w: (want.w + 2.0 * room).ceil(),
        h: (want.h + 2.0 * room).ceil(),
    };
    let Some(have) = have else { return roomy };
    let fits = want.x >= have.x && want.y >= have.y && want.right() <= have.right() && want.bottom() <= have.bottom();
    let oversized = have.w * have.h > 2.0 * roomy.w * roomy.h;
    if !fits || oversized && bigger_since.is_some_and(|t| now - t >= shrink_after) {
        roomy
    } else {
        have
    }
}

/// Runs of pixels at least half opaque, row by row, as rectangles: the
/// bounding region without a compositor. `bgra` is `w` pixels wide.
pub fn opaque_runs(bgra: &[u8], w: usize) -> Vec<Rectangle> {
    let mut out = Vec::new();
    if w == 0 {
        return out;
    }
    for (y, row) in bgra.chunks_exact(w * 4).enumerate() {
        let mut start: Option<usize> = None;
        for x in 0..=w {
            let solid = x < w && row[x * 4 + 3] >= 128;
            match (solid, start) {
                (true, None) => start = Some(x),
                (false, Some(s)) => {
                    out.push(Rectangle {
                        x: s as i16,
                        y: y as i16,
                        width: (x - s) as u16,
                        height: 1,
                    });
                    start = None;
                }
                _ => {}
            }
        }
    }
    out
}

/// Without a compositor the colours show as they are: undo the
/// premultiplication of what stays (half opaque and more).
pub fn unpremultiply(bgra: &mut [u8]) {
    for p in bgra.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if (128..255).contains(&a) {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

/// A rectangle as plain numbers (x11rb's has no `==`).
pub fn plain(r: &Rectangle) -> (i16, i16, u16, u16) {
    (r.x, r.y, r.width, r.height)
}

fn same(a: &[Rectangle], b: &[Rectangle]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(p, q)| plain(p) == plain(q))
}

fn same_bounding(a: &Option<Vec<Rectangle>>, b: &Option<Vec<Rectangle>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => same(a, b),
        _ => false,
    }
}

/// `r` inside a window at `origin`, cut to its `w` x `h`.
pub fn to_window(r: Rect, origin: (i32, i32), w: u32, h: u32) -> Option<Rectangle> {
    let x0 = (r.x.floor() as i64 - origin.0 as i64).max(0);
    let y0 = (r.y.floor() as i64 - origin.1 as i64).max(0);
    let x1 = (r.right().ceil() as i64 - origin.0 as i64).min(w as i64);
    let y1 = (r.bottom().ceil() as i64 - origin.1 as i64).min(h as i64);
    (x1 > x0 && y1 > y0).then(|| Rectangle {
        x: x0 as i16,
        y: y0 as i16,
        width: (x1 - x0) as u16,
        height: (y1 - y0) as u16,
    })
}

/// A monitor's work area: the monitor less the panels, from the desktop's
/// `_NET_WORKAREA` (one rectangle over all monitors).
pub fn work_area(monitor: Rect, workarea: Option<Rect>) -> Rect {
    let Some(w) = workarea else { return monitor };
    let x = monitor.x.max(w.x);
    let y = monitor.y.max(w.y);
    let r = monitor.right().min(w.right());
    let b = monitor.bottom().min(w.bottom());
    if r - x < monitor.w / 2.0 || b - y < monitor.h / 2.0 {
        monitor
    } else {
        Rect {
            x,
            y,
            w: r - x,
            h: b - y,
        }
    }
}

// ----- the connection -----

/// Which keys talk.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Talk {
    CtrlSpace,
    CtrlShiftSpace,
    /// Other programs hold both: the Drop takes a click instead.
    Nothing,
}

/// A key pressed while the menu has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    Enter,
    Escape,
    /// Any other key but a modifier: the menu closes, as a menu does.
    Other,
}

/// What happened on the X side since the last look.
#[derive(Debug, PartialEq)]
pub enum XEvent {
    /// The talk keys went down.
    Talk,
    /// A key went down while this app had the keyboard (the menu is open,
    /// or the talk keys are held).
    Key(Nav),
    /// A button went down: 1 left, 3 right; where, on the screen.
    Click(u8, P),
    /// The window in front changed.
    Front,
    /// The screens, the panels or the scale changed.
    Screens,
}

struct Atoms {
    active: u32,
    wm_pid: u32,
    wm_type: u32,
    type_desktop: u32,
    type_dock: u32,
    wm_state: u32,
    fullscreen: u32,
    workarea: u32,
    current_desktop: u32,
    resource_manager: u32,
    cm: u32,
}

/// The app's connection to the X server, with the Drop's window.
pub struct Overlay {
    conn: RustConnection,
    root: Window,
    win: Window,
    gc: u32,
    /// The pixmap frames are put into, and its size.
    pixmap: Option<(u32, u16, u16)>,
    /// Where the window is, on the screen.
    geo: Option<Rect>,
    mapped: bool,
    msb: bool,
    atoms: Atoms,
    composited: bool,
    /// Since when the window has been bigger than it needs.
    bigger_since: Option<f64>,
    /// The regions last given to [`SHAPES`].
    input: Vec<Rectangle>,
    bounding: Option<Vec<Rectangle>>,
    space: Vec<u8>,
    escape: Vec<u8>,
    control: Vec<u8>,
    shift: Vec<u8>,
    up: Vec<u8>,
    down: Vec<u8>,
    enter: Vec<u8>,
    /// Every key that is a modifier (Shift, Ctrl, Alt, Super, the locks).
    modifiers: Vec<u8>,
    talk: Talk,
    grabbed_pointer: bool,
    grabbed_keyboard: bool,
    clock: Instant,
}

const ROOM: f64 = 48.0;
const SHRINK_AFTER: f64 = 3.0;

impl Overlay {
    /// Connect, make the window (unmapped) and learn the keys.
    pub fn open() -> Result<Overlay, String> {
        let (conn, screen_num) = x11rb::connect(None).map_err(e)?;
        let screen = conn.setup().roots[screen_num].clone();
        let root = screen.root;
        if conn
            .extension_information(shape::X11_EXTENSION_NAME)
            .map_err(e)?
            .is_none()
        {
            return Err("the X server lacks the SHAPE extension".into());
        }
        let v = conn.shape_query_version().map_err(e)?.reply().map_err(e)?;
        if (v.major_version, v.minor_version) < (1, 1) {
            return Err("the X server's SHAPE extension is too old (input regions need 1.1)".into());
        }
        let visual = screen
            .allowed_depths
            .iter()
            .filter(|d| d.depth == 32)
            .flat_map(|d| d.visuals.iter())
            .find(|v| {
                v.class == VisualClass::TRUE_COLOR
                    && v.red_mask == 0xff0000
                    && v.green_mask == 0xff00
                    && v.blue_mask == 0xff
            })
            .map(|v| v.visual_id)
            .ok_or("the X server has no 32-bit visual for a see-through window")?;
        let atom = |name: &str| -> Result<u32, String> {
            Ok(conn
                .intern_atom(false, name.as_bytes())
                .map_err(e)?
                .reply()
                .map_err(e)?
                .atom)
        };
        let atoms = Atoms {
            active: atom("_NET_ACTIVE_WINDOW")?,
            wm_pid: atom("_NET_WM_PID")?,
            wm_type: atom("_NET_WM_WINDOW_TYPE")?,
            type_desktop: atom("_NET_WM_WINDOW_TYPE_DESKTOP")?,
            type_dock: atom("_NET_WM_WINDOW_TYPE_DOCK")?,
            wm_state: atom("_NET_WM_STATE")?,
            fullscreen: atom("_NET_WM_STATE_FULLSCREEN")?,
            workarea: atom("_NET_WORKAREA")?,
            current_desktop: atom("_NET_CURRENT_DESKTOP")?,
            resource_manager: atom("RESOURCE_MANAGER")?,
            cm: atom(&format!("_NET_WM_CM_S{screen_num}"))?,
        };
        let cmap = conn.generate_id().map_err(e)?;
        conn.create_colormap(ColormapAlloc::NONE, cmap, root, visual)
            .map_err(e)?;
        // The hand over what takes clicks (the cursor font's hand2).
        let font = conn.generate_id().map_err(e)?;
        conn.open_font(font, b"cursor").map_err(e)?;
        let cursor = conn.generate_id().map_err(e)?;
        conn.create_glyph_cursor(cursor, font, font, 60, 61, 0, 0, 0, 0xffff, 0xffff, 0xffff)
            .map_err(e)?;
        let _ = conn.close_font(font);
        let win = conn.generate_id().map_err(e)?;
        conn.create_window(
            32,
            win,
            root,
            -100,
            -100,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &CreateWindowAux::new()
                .background_pixel(0)
                .border_pixel(0)
                .bit_gravity(Gravity::NORTH_WEST)
                .colormap(cmap)
                .override_redirect(1)
                .cursor(cursor)
                .event_mask(EventMask::BUTTON_PRESS | EventMask::EXPOSURE),
        )
        .map_err(e)?
        .check()
        .map_err(e)?;
        conn.change_property8(
            PropMode::REPLACE,
            win,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"freefall\0Freefall\0",
        )
        .map_err(e)?;
        let utf8 = atom("UTF8_STRING")?;
        conn.change_property8(PropMode::REPLACE, win, atom("_NET_WM_NAME")?, utf8, b"Freefall")
            .map_err(e)?;
        conn.change_property32(
            PropMode::REPLACE,
            win,
            atoms.wm_type,
            AtomEnum::ATOM,
            &[atom("_NET_WM_WINDOW_TYPE_NOTIFICATION")?],
        )
        .map_err(e)?;
        // No shadow under a see-through window; never unredirected.
        conn.change_property32(
            PropMode::REPLACE,
            win,
            atom("_COMPTON_SHADOW")?,
            AtomEnum::CARDINAL,
            &[0],
        )
        .map_err(e)?;
        conn.change_property32(
            PropMode::REPLACE,
            win,
            atom("_NET_WM_BYPASS_COMPOSITOR")?,
            AtomEnum::CARDINAL,
            &[2],
        )
        .map_err(e)?;
        conn.change_property32(
            PropMode::REPLACE,
            win,
            atoms.wm_pid,
            AtomEnum::CARDINAL,
            &[std::process::id()],
        )
        .map_err(e)?;
        // Nothing takes clicks until something is drawn.
        conn.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, win, 0, 0, &[])
            .map_err(e)?;
        let gc = conn.generate_id().map_err(e)?;
        conn.create_gc(gc, win, &CreateGCAux::new().graphics_exposures(0))
            .map_err(e)?;
        // The window in front, the panels and the scale, as they change.
        conn.change_window_attributes(
            root,
            &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .map_err(e)?;
        let msb = conn.setup().image_byte_order == ImageOrder::MSB_FIRST;
        conn.flush().map_err(e)?;
        WINDOW.store(win, Ordering::SeqCst);
        let mut o = Overlay {
            conn,
            root,
            win,
            gc,
            pixmap: None,
            geo: None,
            mapped: false,
            msb,
            atoms,
            composited: false,
            bigger_since: None,
            input: Vec::new(),
            bounding: None,
            space: Vec::new(),
            escape: Vec::new(),
            control: Vec::new(),
            shift: Vec::new(),
            up: Vec::new(),
            down: Vec::new(),
            enter: Vec::new(),
            modifiers: Vec::new(),
            talk: Talk::Nothing,
            grabbed_pointer: false,
            grabbed_keyboard: false,
            clock: Instant::now(),
        };
        o.space = o.keycodes(&[0x20]);
        o.escape = o.keycodes(&[0xff1b]);
        o.control = o.keycodes(&[0xffe3, 0xffe4]);
        o.shift = o.keycodes(&[0xffe1, 0xffe2]);
        // Up, Down, Return, and the keypad's.
        o.up = o.keycodes(&[0xff52, 0xff97]);
        o.down = o.keycodes(&[0xff54, 0xff99]);
        o.enter = o.keycodes(&[0xff0d, 0xff8d]);
        o.modifiers = o
            .conn
            .get_modifier_mapping()
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.keycodes.into_iter().filter(|&c| c != 0).collect())
            .unwrap_or_default();
        o.composited = o.compositor();
        Ok(o)
    }

    fn keycodes(&self, syms: &[u32]) -> Vec<u8> {
        let s = self.conn.setup();
        let (min, max) = (s.min_keycode, s.max_keycode);
        let Ok(Ok(map)) = self.conn.get_keyboard_mapping(min, max - min + 1).map(|c| c.reply()) else {
            return Vec::new();
        };
        let per = map.keysyms_per_keycode.max(1) as usize;
        map.keysyms
            .chunks(per)
            .enumerate()
            .filter(|(_, c)| c.iter().take(2).any(|k| syms.contains(k)))
            .map(|(i, _)| min + i as u8)
            .collect()
    }

    /// Take the talk keys: Ctrl+Space, else Ctrl+Shift+Space (input methods
    /// such as fcitx often hold Ctrl+Space), with Caps Lock and Num Lock on
    /// or off.
    pub fn grab_talk(&mut self) -> Talk {
        for (talk, mods) in [
            (Talk::CtrlSpace, ModMask::CONTROL),
            (Talk::CtrlShiftSpace, ModMask::CONTROL | ModMask::SHIFT),
        ] {
            let mut ok = !self.space.is_empty();
            let mut taken = Vec::new();
            'grab: for &code in &self.space {
                for extra in [
                    ModMask::from(0u16),
                    ModMask::LOCK,
                    ModMask::M2,
                    ModMask::LOCK | ModMask::M2,
                ] {
                    let m = mods | extra;
                    let r = self
                        .conn
                        .grab_key(false, self.root, m, code, GrabMode::ASYNC, GrabMode::ASYNC)
                        .map(|c| c.check());
                    if !matches!(r, Ok(Ok(()))) {
                        ok = false;
                        break 'grab;
                    }
                    taken.push((code, m));
                }
            }
            if ok {
                self.talk = talk;
                return talk;
            }
            for (code, m) in taken {
                let _ = self.conn.ungrab_key(code, self.root, m);
            }
        }
        let _ = self.conn.flush();
        self.talk = Talk::Nothing;
        Talk::Nothing
    }

    /// Let go of the talk keys, and wait until the X server has: a newer
    /// Freefall taking over grabs them the moment this one says it is done.
    pub fn release_talk(&mut self) {
        if self.talk != Talk::Nothing {
            let _ = self.conn.ungrab_key(Grab::ANY, self.root, ModMask::ANY);
            self.talk = Talk::Nothing;
        }
        let _ = self.conn.sync();
    }

    fn down(keys: &[u8; 32], codes: &[u8]) -> bool {
        codes.iter().any(|&c| keys[(c / 8) as usize] & (1 << (c % 8)) != 0)
    }

    /// While talking: are the talk keys still held, and is Esc down?
    pub fn talk_keys(&self) -> (bool, bool) {
        let Ok(Ok(r)) = self.conn.query_keymap().map(|c| c.reply()) else {
            return (false, false);
        };
        let held = Self::down(&r.keys, &self.space)
            && Self::down(&r.keys, &self.control)
            && (self.talk != Talk::CtrlShiftSpace || Self::down(&r.keys, &self.shift));
        (held, Self::down(&r.keys, &self.escape))
    }

    /// Is Esc down now?
    pub fn escape_down(&self) -> bool {
        self.talk_keys().1
    }

    /// What a key pressed means to the menu; None for a modifier.
    fn nav(&self, code: u8) -> Option<Nav> {
        let is = |codes: &[u8]| codes.contains(&code);
        Some(if is(&self.up) {
            Nav::Up
        } else if is(&self.down) {
            Nav::Down
        } else if is(&self.enter) || is(&self.space) {
            Nav::Enter
        } else if is(&self.escape) {
            Nav::Escape
        } else if is(&self.modifiers) || is(&self.control) || is(&self.shift) {
            return None;
        } else {
            Nav::Other
        })
    }

    pub fn pointer(&self) -> P {
        match self.conn.query_pointer(self.root).map(|c| c.reply()) {
            Ok(Ok(r)) => P::new(r.root_x as f64, r.root_y as f64),
            _ => P::new(0.0, 0.0),
        }
    }

    fn prop32(&self, w: Window, prop: u32, kind: impl Into<u32>, max: u32) -> Vec<u32> {
        self.conn
            .get_property(false, w, prop, kind.into(), 0, max)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }

    /// The screen's pixels per point (`Xft.dpi` / 96).
    pub fn scale(&self) -> f64 {
        self.conn
            .get_property(
                false,
                self.root,
                self.atoms.resource_manager,
                AtomEnum::STRING,
                0,
                1 << 16,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| scale_from_resources(&String::from_utf8_lossy(&r.value)))
            .unwrap_or(1.0)
    }

    /// The monitors (primary first), each with its work area.
    pub fn monitors(&self) -> Vec<(Rect, Rect)> {
        let mut list: Vec<(bool, Rect)> = self
            .conn
            .randr_get_monitors(self.root, true)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| {
                r.monitors
                    .iter()
                    .map(|m| {
                        (
                            m.primary,
                            Rect {
                                x: m.x as f64,
                                y: m.y as f64,
                                w: m.width as f64,
                                h: m.height as f64,
                            },
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        list.sort_by_key(|(primary, _)| !*primary);
        if list.is_empty() {
            // No RandR monitors: the root window is the one screen.
            let (w, h) = match self.conn.get_geometry(self.root).map(|c| c.reply()) {
                Ok(Ok(g)) => (g.width, g.height),
                _ => (1280, 720),
            };
            list.push((
                true,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w: w as f64,
                    h: h as f64,
                },
            ));
        }
        let desktop = self
            .prop32(self.root, self.atoms.current_desktop, AtomEnum::CARDINAL, 1)
            .first()
            .copied()
            .unwrap_or(0) as usize;
        let areas = self.prop32(self.root, self.atoms.workarea, AtomEnum::CARDINAL, 4 * 64);
        let area = areas
            .chunks_exact(4)
            .nth(desktop)
            .or(areas.chunks_exact(4).next())
            .map(|a| Rect {
                x: a[0] as f64,
                y: a[1] as f64,
                w: a[2] as f64,
                h: a[3] as f64,
            });
        list.into_iter().map(|(_, m)| (m, work_area(m, area))).collect()
    }

    /// The window in front, unless it is ours, the desktop or a panel: its
    /// id, its process and the app's name (WM_CLASS, else the process's).
    pub fn front(&self) -> Option<(Window, u32, String)> {
        let w = *self.prop32(self.root, self.atoms.active, AtomEnum::WINDOW, 1).first()?;
        if w == 0 || w == self.win {
            return None;
        }
        let types = self.prop32(w, self.atoms.wm_type, AtomEnum::ATOM, 16);
        if types.contains(&self.atoms.type_desktop) || types.contains(&self.atoms.type_dock) {
            return None;
        }
        let pid = *self.prop32(w, self.atoms.wm_pid, AtomEnum::CARDINAL, 1).first()?;
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let class = self
            .conn
            .get_property(false, w, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.value)
            .unwrap_or_default();
        let parts: Vec<String> = class
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        let name = parts
            .last()
            .cloned()
            .or_else(|| freefall_linux::proc::names(pid).into_iter().next())?;
        Some((w, pid, name))
    }

    /// Whether the window `w` still exists.
    pub fn exists(&self, w: Window) -> bool {
        matches!(self.conn.get_window_attributes(w).map(|c| c.reply()), Ok(Ok(_)))
    }

    /// The window in front fills the screen (a video, a game, slides).
    pub fn front_fullscreen(&self) -> bool {
        let Some(w) = self
            .prop32(self.root, self.atoms.active, AtomEnum::WINDOW, 1)
            .first()
            .copied()
        else {
            return false;
        };
        w != 0
            && self
                .prop32(w, self.atoms.wm_state, AtomEnum::ATOM, 32)
                .contains(&self.atoms.fullscreen)
    }

    fn compositor(&self) -> bool {
        self.conn
            .get_selection_owner(self.atoms.cm)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.owner != NONE)
    }

    /// Look again whether a compositor runs (one may start or stop).
    pub fn check_compositor(&mut self) {
        let on = self.compositor();
        if on != self.composited {
            self.composited = on;
            // The bounding region changes with it: drawn again in full.
            self.geo = None;
        }
    }

    /// Everything the server sent since the last look.
    pub fn events(&mut self) -> Vec<XEvent> {
        let mut out = Vec::new();
        let mut expose = false;
        while let Ok(Some(ev)) = self.conn.poll_for_event() {
            match ev {
                Event::KeyPress(k) => {
                    let ctrl = u16::from(k.state) & u16::from(KeyButMask::CONTROL) != 0;
                    if ctrl && self.space.contains(&k.detail) {
                        out.push(XEvent::Talk);
                    } else if let Some(n) = self.nav(k.detail) {
                        out.push(XEvent::Key(n));
                    }
                }
                Event::ButtonPress(b) => out.push(XEvent::Click(b.detail, P::new(b.root_x as f64, b.root_y as f64))),
                Event::Expose(_) => expose = true,
                Event::PropertyNotify(p) if p.window == self.root => {
                    if p.atom == self.atoms.active {
                        out.push(XEvent::Front);
                    } else if p.atom == self.atoms.workarea || p.atom == self.atoms.resource_manager {
                        out.push(XEvent::Screens);
                    }
                }
                _ => {}
            }
        }
        if expose && let Some((pixmap, w, h)) = self.pixmap {
            let _ = self.conn.copy_area(pixmap, self.win, self.gc, 0, 0, 0, 0, w, h);
            let _ = self.conn.flush();
        }
        // Key repeats of the talk keys, and a burst of the same change, once;
        // every click and every other key counts.
        out.dedup_by(|a, b| a == b && !matches!(a, XEvent::Click(..) | XEvent::Key(_)));
        out
    }

    pub fn shown(&self) -> bool {
        self.mapped
    }

    /// Show `c` (a frame of the Drop), with `clickable` taking clicks.
    pub fn show(&mut self, c: &Canvas, clickable: &[Rect]) -> Result<(), String> {
        let now = self.clock.elapsed().as_secs_f64();
        let want = Rect {
            x: c.x as f64,
            y: c.y as f64,
            w: c.w as f64,
            h: c.h as f64,
        };
        let room = ROOM * (c.w.max(c.h) as f64 / 400.0).clamp(0.5, 2.0);
        let geo = place(self.geo, want, room, self.bigger_since, now, SHRINK_AFTER);
        let roomy_area = (want.w + 2.0 * room) * (want.h + 2.0 * room);
        self.bigger_since = if geo.w * geo.h > 2.0 * roomy_area {
            self.bigger_since.or(Some(now))
        } else {
            None
        };
        let (gx, gy) = (geo.x as i32, geo.y as i32);
        let (gw, gh) = (geo.w.clamp(1.0, 8192.0) as u16, geo.h.clamp(1.0, 8192.0) as u16);
        let moved = self.geo != Some(geo);
        // The frame, at its place in the window, clear around it.
        let (w, h) = (gw as usize, gh as usize);
        let mut buf = vec![0u8; w * h * 4];
        let src = c.bgra();
        let (ox, oy) = ((c.x - gx) as usize, (c.y - gy) as usize);
        for row in 0..c.h.min(h.saturating_sub(oy)) {
            let n = c.w.min(w.saturating_sub(ox)) * 4;
            let from = row * c.w * 4;
            let to = ((oy + row) * w + ox) * 4;
            buf[to..to + n].copy_from_slice(&src[from..from + n]);
        }
        let bounding = if self.composited {
            None
        } else {
            unpremultiply(&mut buf);
            Some(opaque_runs(&buf, w))
        };
        if self.msb {
            for p in buf.chunks_exact_mut(4) {
                p.reverse();
            }
        }
        if self.pixmap.is_none_or(|(_, pw, ph)| (pw, ph) != (gw, gh)) {
            if let Some((old, _, _)) = self.pixmap.take() {
                let _ = self.conn.free_pixmap(old);
            }
            let p = self.conn.generate_id().map_err(e)?;
            self.conn.create_pixmap(32, p, self.win, gw, gh).map_err(e)?;
            self.pixmap = Some((p, gw, gh));
        }
        let (pixmap, _, _) = self.pixmap.expect("made above");
        let max = self.conn.maximum_request_bytes().min(256 * 1024).saturating_sub(64);
        let rows = (max / (w * 4)).max(1);
        for (i, chunk) in buf.chunks(rows * w * 4).enumerate() {
            let y = (i * rows) as i16;
            let ch = (chunk.len() / (w * 4)) as u16;
            self.conn
                .put_image(ImageFormat::Z_PIXMAP, pixmap, self.gc, gw, ch, 0, y, 0, 32, chunk)
                .map_err(e)?;
        }
        if moved {
            self.conn
                .configure_window(
                    self.win,
                    &ConfigureWindowAux::new()
                        .x(gx)
                        .y(gy)
                        .width(gw as u32)
                        .height(gh as u32)
                        .stack_mode(StackMode::ABOVE),
                )
                .map_err(e)?;
            self.geo = Some(geo);
        }
        // What takes clicks, in the window.
        let input: Vec<Rectangle> = clickable
            .iter()
            .filter_map(|r| to_window(*r, (gx, gy), gw as u32, gh as u32))
            .collect();
        self.set_shapes(bounding, input, moved);
        self.conn
            .copy_area(pixmap, self.win, self.gc, 0, 0, 0, 0, gw, gh)
            .map_err(e)?;
        if !self.mapped {
            self.conn.map_window(self.win).map_err(e)?;
            self.conn
                .configure_window(self.win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))
                .map_err(e)?;
            self.mapped = true;
        }
        self.conn.flush().map_err(e)?;
        VISIBLE.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Give the window its regions, through [`SHAPES`], when they change.
    /// While a grab hides the window, the next frame tries again.
    fn set_shapes(&mut self, bounding: Option<Vec<Rectangle>>, input: Vec<Rectangle>, force: bool) {
        let shield_over = {
            let s = lock();
            s.shield_until.is_some_and(|t| Instant::now() >= t)
        };
        if !force && !shield_over && same_bounding(&bounding, &self.bounding) && same(&input, &self.input) {
            return;
        }
        let Ok(mut s) = SHAPES.try_lock() else { return };
        if shield_over {
            s.shield_until = None;
        }
        s.bounding = bounding.clone();
        s.input = input.clone();
        if apply(&self.conn, self.win, &s).is_ok() {
            self.bounding = bounding;
            self.input = input;
        }
    }

    /// Put the window back above others that were raised over it (only
    /// then: a restack makes a compositor draw the screen again).
    pub fn keep_on_top(&self) {
        if !self.mapped {
            return;
        }
        let top = self
            .conn
            .query_tree(self.root)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.children.last().copied());
        if top != Some(self.win) {
            let _ = self
                .conn
                .configure_window(self.win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
            let _ = self.conn.flush();
        }
    }

    pub fn hide(&mut self) {
        VISIBLE.store(false, Ordering::SeqCst);
        if self.mapped {
            let _ = self.conn.unmap_window(self.win);
            let _ = self.conn.flush();
            self.mapped = false;
        }
    }

    /// While the menu is open: every click and key comes here, so a click
    /// outside it or Esc closes it, and the arrows and Enter pick from it.
    pub fn grab_input(&mut self) {
        let r = self
            .conn
            .grab_pointer(
                true,
                self.win,
                EventMask::BUTTON_PRESS,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                NONE,
                NONE,
                CURRENT_TIME,
            )
            .map(|c| c.reply());
        self.grabbed_pointer = matches!(r, Ok(Ok(g)) if g.status == GrabStatus::SUCCESS);
        let k = self
            .conn
            .grab_keyboard(true, self.win, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)
            .map(|c| c.reply());
        self.grabbed_keyboard = matches!(k, Ok(Ok(g)) if g.status == GrabStatus::SUCCESS);
    }

    /// Whether Esc and the arrows reach the menu (another program may hold
    /// the keyboard).
    pub fn has_keyboard(&self) -> bool {
        self.grabbed_keyboard
    }

    pub fn ungrab_input(&mut self) {
        if self.grabbed_pointer {
            let _ = self.conn.ungrab_pointer(CURRENT_TIME);
            self.grabbed_pointer = false;
        }
        if self.grabbed_keyboard {
            let _ = self.conn.ungrab_keyboard(CURRENT_TIME);
            self.grabbed_keyboard = false;
        }
        let _ = self.conn.flush();
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        WINDOW.store(0, Ordering::SeqCst);
        VISIBLE.store(false, Ordering::SeqCst);
        let _ = self.conn.destroy_window(self.win);
        let _ = self.conn.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_comes_from_xft_dpi() {
        assert_eq!(scale_from_resources("Xft.antialias:\t1\nXft.dpi:\t192\n"), Some(2.0));
        assert_eq!(scale_from_resources("Xft.dpi: 120"), Some(1.25));
        assert_eq!(scale_from_resources("Xft.dpi: 72"), Some(1.0), "never smaller than 1");
        assert_eq!(scale_from_resources("Xcursor.size: 24"), None);
        assert_eq!(scale_from_resources("Xft.dpi: lots"), None);
    }

    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn the_window_stays_while_the_frame_fits_and_shrinks_late() {
        let first = place(None, r(100.0, 100.0, 50.0, 50.0), 10.0, None, 0.0, 3.0);
        assert_eq!(first, r(90.0, 90.0, 70.0, 70.0));
        // Fits: no move.
        assert_eq!(
            place(Some(first), r(95.0, 95.0, 60.0, 60.0), 10.0, None, 1.0, 3.0),
            first
        );
        // Out of it: a new place around the frame.
        assert_eq!(
            place(Some(first), r(200.0, 100.0, 50.0, 50.0), 10.0, None, 1.0, 3.0),
            r(190.0, 90.0, 70.0, 70.0)
        );
        // Much bigger than needed: kept for a while, then shrunk.
        let big = r(0.0, 0.0, 500.0, 500.0);
        let small = r(100.0, 100.0, 20.0, 20.0);
        assert_eq!(place(Some(big), small, 10.0, Some(5.0), 6.0, 3.0), big);
        assert_eq!(
            place(Some(big), small, 10.0, Some(5.0), 8.5, 3.0),
            r(90.0, 90.0, 40.0, 40.0)
        );
    }

    #[test]
    fn without_a_compositor_only_the_drops_own_pixels_show() {
        // 4 x 2: row 0 = clear, solid, solid, half; row 1 = solid, clear x3.
        let px = |a: u8| [a / 2, a / 2, a / 2, a];
        let mut bgra: Vec<u8> = [px(0), px(255), px(255), px(100), px(200), px(0), px(0), px(127)].concat();
        let runs: Vec<_> = opaque_runs(&bgra, 4).iter().map(plain).collect();
        assert_eq!(runs, [(1, 0, 2, 1), (0, 1, 1, 1)]);
        unpremultiply(&mut bgra);
        assert_eq!(&bgra[4..8], &[127, 127, 127, 255], "opaque: as it was");
        assert_eq!(&bgra[16..20], &[128, 128, 128, 200], "half opaque: its own colour");
        assert_eq!(&bgra[12..16], &[50, 50, 50, 100], "hidden anyway: left");
        assert!(opaque_runs(&[], 0).is_empty());
    }

    #[test]
    fn clickable_parts_are_cut_to_the_window() {
        assert_eq!(
            to_window(r(110.5, 95.0, 20.0, 10.0), (100, 100), 50, 50)
                .as_ref()
                .map(plain),
            Some((10, 0, 21, 5))
        );
        assert!(to_window(r(0.0, 0.0, 10.0, 10.0), (100, 100), 50, 50).is_none());
        let a = [Rectangle {
            x: 1,
            y: 2,
            width: 3,
            height: 4,
        }];
        assert!(same(&a, &a) && !same(&a, &[]));
        assert!(same_bounding(&None, &None) && !same_bounding(&None, &Some(a.to_vec())));
    }

    #[test]
    fn the_work_area_is_the_monitor_less_the_panels() {
        let m = r(0.0, 0.0, 1920.0, 1080.0);
        assert_eq!(
            work_area(m, Some(r(0.0, 32.0, 1920.0, 1048.0))),
            r(0.0, 32.0, 1920.0, 1048.0)
        );
        // Over two monitors: cut to this one.
        let right = r(1920.0, 0.0, 1280.0, 1024.0);
        assert_eq!(
            work_area(right, Some(r(0.0, 32.0, 3200.0, 992.0))),
            r(1920.0, 32.0, 1280.0, 992.0)
        );
        // Nonsense: the monitor.
        assert_eq!(work_area(m, Some(r(5000.0, 0.0, 10.0, 10.0))), m);
        assert_eq!(work_area(m, None), m);
    }
}
