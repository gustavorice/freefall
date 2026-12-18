//! The Drop: Freefall's companion. A small orange drop waits in a corner of
//! the screen (or, the Mac's way, sits by the pointer) and shows what the
//! agent does (listening, thinking, working, waiting for you), flies to a
//! spot before the agent acts there, and talks in a bubble beside it. A
//! port of the macOS app's `BuddyModel`, `Flight` and `BuddyViews`: the
//! same shape, colours, sizes and timings.
//!
//! Nothing here touches the OS, so it builds and tests anywhere. Positions
//! are screen pixels, `k` is pixels per point (DPI / 96), times
//! are seconds. Each frame the window calls [`Model::advance`] with the
//! pointer, [`layout`] to place the parts, and [`paint`] to draw them into a
//! premultiplied BGRA image for a layered window. Text comes from the
//! platform through [`Fonts`].

use std::f64::consts::{PI, SQRT_2, TAU};
use std::rc::Rc;

// ----- geometry -----

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct P {
    pub x: f64,
    pub y: f64,
}

impl P {
    pub const fn new(x: f64, y: f64) -> P {
        P { x, y }
    }
    fn len(self) -> f64 {
        self.x.hypot(self.y)
    }
    fn dot(self, o: P) -> f64 {
        self.x * o.x + self.y * o.y
    }
}

impl std::ops::Add for P {
    type Output = P;
    fn add(self, o: P) -> P {
        P::new(self.x + o.x, self.y + o.y)
    }
}

impl std::ops::Sub for P {
    type Output = P;
    fn sub(self, o: P) -> P {
        P::new(self.x - o.x, self.y - o.y)
    }
}

impl std::ops::Mul<f64> for P {
    type Output = P;
    fn mul(self, k: f64) -> P {
        P::new(self.x * k, self.y * k)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn center(&self) -> P {
        P::new(self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    pub fn contains(&self, q: P) -> bool {
        q.x >= self.x && q.x < self.right() && q.y >= self.y && q.y < self.bottom()
    }
    fn around(c: P, r: f64) -> Rect {
        Rect {
            x: c.x - r,
            y: c.y - r,
            w: 2.0 * r,
            h: 2.0 * r,
        }
    }
    fn outset(self, d: f64) -> Rect {
        Rect {
            x: self.x - d,
            y: self.y - d,
            w: self.w + 2.0 * d,
            h: self.h + 2.0 * d,
        }
    }
    fn union(self, o: Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect {
            x,
            y,
            w: self.right().max(o.right()) - x,
            h: self.bottom().max(o.bottom()) - y,
        }
    }
}

// ----- colours (the dark palette of the Mac app's Theme) -----

pub mod palette {
    pub const CANOPY: u32 = 0xFF7246;
    pub const CANOPY_HI: u32 = 0xFF9C73;
    pub const CANOPY_DEEP: u32 = 0xF0582B;
    pub const SKY: u32 = 0x7EAFFF;
    pub const HOLD: u32 = 0xFFBB2E;
    pub const HOLD_DEEP: u32 = 0xE8A010;
    pub const CUTAWAY: u32 = 0xFF5577;
    pub const LANDED: u32 = 0x38C98B;
    pub const INK: u32 = 0xF3F4F7;
    pub const INK2: u32 = 0xA4A9B5;
    /// The pills and the bubble (the Mac's material tint).
    pub const SURFACE: u32 = 0x1E2028;
}

use palette::*;

/// Straight (not premultiplied) sRGB colour, 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

pub fn rgba(hex: u32, a: f64) -> Rgba {
    let c = |s: u32| ((hex >> s) & 0xFF) as f32 / 255.0;
    Rgba {
        r: c(16),
        g: c(8),
        b: c(0),
        a: a as f32,
    }
}

/// Interpolate in premultiplied space, as gradients to and from clear do.
fn mix(a: Rgba, b: Rgba, t: f64) -> Rgba {
    let t = t.clamp(0.0, 1.0) as f32;
    let alpha = a.a + (b.a - a.a) * t;
    if alpha <= 0.0 {
        return Rgba { a: 0.0, ..b };
    }
    let ch = |x: f32, y: f32| (x * a.a + (y * b.a - x * a.a) * t) / alpha;
    Rgba {
        r: ch(a.r, b.r),
        g: ch(a.g, b.g),
        b: ch(a.b, b.b),
        a: alpha,
    }
}

/// Evenly spaced stops, `t` from 0 to 1.
fn gradient(stops: &[Rgba], t: f64) -> Rgba {
    let n = stops.len() - 1;
    let x = t.clamp(0.0, 1.0) * n as f64;
    let i = (x.floor() as usize).min(n - 1);
    mix(stops[i], stops[i + 1], x - i as f64)
}

fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

// ----- what the Drop shows -----

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    Idle,
    Listening,
    Thinking,
    Working,
    Waiting,
    Paused,
    Error,
    Done,
}

impl State {
    /// One mapping from the brain's labels, as on the Mac.
    pub fn from_label(label: &str) -> State {
        match label {
            "Listening" => State::Listening,
            "Thinking" => State::Thinking,
            "Working" => State::Working,
            "Paused" => State::Paused,
            "Waiting for you" => State::Waiting,
            _ => State::Idle,
        }
    }

    fn dot(self) -> u32 {
        match self {
            State::Waiting | State::Paused => HOLD,
            State::Error => CUTAWAY,
            State::Done => LANDED,
            _ => CANOPY,
        }
    }

    fn body(self) -> [Rgba; 3] {
        match self {
            State::Waiting | State::Paused => [rgba(HOLD, 0.85), rgba(HOLD, 1.0), rgba(HOLD_DEEP, 1.0)],
            State::Error => [rgba(CUTAWAY, 0.85), rgba(CUTAWAY, 1.0), rgba(CUTAWAY, 1.0)],
            _ => [rgba(CANOPY_HI, 1.0), rgba(CANOPY, 1.0), rgba(CANOPY_DEEP, 1.0)],
        }
    }

    /// The glow under the Drop: colour, blur radius and drop (points).
    fn glow(self) -> (Rgba, f64, f64) {
        match self {
            State::Waiting | State::Paused => (rgba(HOLD, 0.45), 7.0, 4.0),
            State::Error => (rgba(CUTAWAY, 0.40), 6.0, 4.0),
            State::Working => (rgba(CANOPY, 0.55), 10.0, 6.0),
            _ => (rgba(CANOPY, 0.40), 6.0, 4.0),
        }
    }
}

/// The Drop's words, in the user's language.
#[derive(Clone, Copy, Debug)]
pub struct Words {
    /// What the pill says in each state, in [`State`] order; idle says nothing.
    pub states: [&'static str; 8],
    pub cancel: &'static str,
    pub now: &'static str,
    /// The countdown beside a confirmation, `{}` for the seconds.
    pub in_s: &'static str,
}

pub const EN_WORDS: Words = Words {
    states: [
        "",
        "Listening",
        "Thinking",
        "Working",
        "Waiting for you",
        "Paused",
        "Error",
        "Done",
    ],
    cancel: "Cancel",
    now: "Now",
    in_s: "in {} s",
};

// ----- sizes and timings (the Mac's Theme.Buddy, in points) -----

/// From the pointer to the Drop's tip while it follows.
const REST: P = P::new(24.0, 20.0);
/// Waiting at home: from the work area's corner to the body's centre, each
/// way.
const HOME_INSET: f64 = 40.0;
/// From the tip to the body's centre.
const TIP_TO_CENTER: f64 = 13.0;
const BREATH_PERIOD: f64 = 3.6;
/// Idle with the pointer still this long, the Drop rests: no breath, so a
/// window that shows it need not be drawn again.
const REST_AFTER: f64 = 30.0;
const TRAIL_SAMPLES: usize = 12;
const TRAIL_STEP: f64 = 0.022;
const MAX_TILT: f64 = 40.0;
const PILL_GAP: f64 = 22.0;
const FAST: f64 = 0.18;
const SLOW: f64 = 0.40;
/// A said bubble stays long enough to read: seconds per word, on top of its hold.
const READ_PER_WORD: f64 = 0.3;
/// Lines a bubble wraps to; an answer (said) gets more than a transcript.
const SAY_LINES: usize = 6;
const HEARD_LINES: usize = 4;
/// Inside its 28-point box: the tip, the body's centre and radius, and where
/// the two straight sides touch the circle.
const TIP: P = P::new(3.0, 3.0);
const CENTER: P = P::new(16.0, 16.0);
const RADIUS: f64 = 9.0;
const SIDE_A: P = P::new(18.43, 7.34);
const SIDE_B: P = P::new(7.34, 18.43);

// ----- the flight -----

/// The Drop's flight to a spot: a quadratic Bezier that always arcs up the
/// screen, timed so the action can fire on landing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flight {
    pub start: P,
    pub control: P,
    pub end: P,
    pub duration: f64,
    pub start_time: f64,
}

impl Flight {
    pub fn plan(s: P, t: P, time: f64, k: f64) -> Flight {
        let (dx, dy) = (t.x - s.x, t.y - s.y);
        let d = dx.hypot(dy).max(0.001);
        let mid = P::new((s.x + t.x) / 2.0, (s.y + t.y) / 2.0);
        // Of the two normals of S->T, the one pointing up the screen.
        let mut n = P::new(-dy / d, dx / d);
        if n.y > 0.0 || (n.y == 0.0 && n.x > 0.0) {
            n = P::new(-n.x, -n.y);
        }
        let points = d / k;
        let lift = (points * 0.22).min(110.0) * k;
        let duration = (points / 900.0).clamp(0.55, 1.2);
        Flight {
            start: s,
            control: mid + n * lift,
            end: t,
            duration,
            start_time: time,
        }
    }

    pub fn ease(u: f64) -> f64 {
        if u < 0.5 {
            4.0 * u * u * u
        } else {
            1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
        }
    }

    pub fn progress(&self, time: f64) -> f64 {
        ((time - self.start_time) / self.duration).clamp(0.0, 1.0)
    }

    pub fn finished(&self, time: f64) -> bool {
        time >= self.start_time + self.duration
    }

    pub fn point(&self, e: f64) -> P {
        let (a, b, c) = ((1.0 - e) * (1.0 - e), 2.0 * (1.0 - e) * e, e * e);
        self.start * a + self.control * b + self.end * c
    }

    fn tangent(&self, e: f64) -> P {
        (self.control - self.start) * (2.0 * (1.0 - e)) + (self.end - self.control) * (2.0 * e)
    }

    /// Where the tip is at `time`, its tilt (degrees) and scale.
    pub fn pose(&self, time: f64) -> (P, f64, f64) {
        let u = self.progress(time);
        let e = Self::ease(u);
        let tan = self.tangent(e);
        // Turn toward the way it goes; at rest the tip points up-left (-135 degrees).
        let mut angle = tan.y.atan2(tan.x).to_degrees() + 135.0;
        while angle > 180.0 {
            angle -= 360.0;
        }
        while angle < -180.0 {
            angle += 360.0;
        }
        let w = (PI * u).sin();
        ((self.point(e)), (angle * w).clamp(-MAX_TILT, MAX_TILT), 1.0 + 0.12 * w)
    }

    /// Dots behind the Drop, newest first.
    pub fn trail(&self, time: f64) -> Vec<Dot> {
        if self.finished(time) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in 1..=TRAIL_SAMPLES {
            let t = time - i as f64 * TRAIL_STEP;
            if t <= self.start_time {
                break;
            }
            let k = (i - 1) as f64 / (TRAIL_SAMPLES - 1) as f64;
            out.push(Dot {
                at: self.point(Self::ease(self.progress(t))),
                size: 7.0 - 6.0 * k,
                alpha: 0.45 * (1.0 - k),
            });
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dot {
    pub at: P,
    /// Diameter in points.
    pub size: f64,
    pub alpha: f64,
}

// ----- the model -----

#[derive(Clone, Debug, PartialEq)]
pub struct Pose {
    pub tip: P,
    pub tilt: f64,
    pub scale: f64,
    /// 0 to 1.
    pub breath: f64,
    pub trail: Vec<Dot>,
    /// Points, sideways.
    pub shake: f64,
    pub time: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// What the user said: grey, with a caret.
    Transcript,
    /// What the agent says: types on, then fades.
    Say,
    /// What the brain heard the user ask, while it works on it: grey, whole,
    /// until something replaces it (Windows sends the speech when the keys
    /// go up, so there is no live transcript to show).
    Heard,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bubble {
    pub text: String,
    pub style: Style,
    pub start: f64,
    /// Seconds a said bubble stays whole once typed, before the words' share.
    pub hold: f64,
}

impl Bubble {
    fn chars(&self) -> usize {
        self.text.chars().count()
    }
    fn typed(&self) -> f64 {
        (0.022 * self.chars() as f64).min(0.9)
    }
    fn fade_start(&self) -> f64 {
        self.start + self.typed() + self.hold + READ_PER_WORD * self.text.split_whitespace().count() as f64
    }
    /// Still typing on or fading out at `t`: frames need to come fast.
    pub fn moving(&self, t: f64) -> bool {
        self.style == Style::Say && (self.visible(t) < self.chars() || self.opacity(t) < 1.0)
    }
    /// Characters shown at `t`: 22 ms each, the whole text within 0.9 s.
    pub fn visible(&self, t: f64) -> usize {
        let n = self.chars();
        if self.style != Style::Say {
            return n;
        }
        let per = 0.022f64.min(0.9 / n.max(1) as f64);
        (((t - self.start) / per).max(0.0) as usize).min(n)
    }
    pub fn expired(&self, t: f64) -> bool {
        self.style == Style::Say && t > self.fade_start() + SLOW
    }
    pub fn opacity(&self, t: f64) -> f64 {
        if self.style != Style::Say {
            return 1.0;
        }
        let f = self.fade_start();
        if t < f { 1.0 } else { (1.0 - (t - f) / SLOW).max(0.0) }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Confirm {
    pub id: String,
    pub summary: String,
    pub total: f64,
    pub start: f64,
    paused_for: f64,
    hover_start: Option<f64>,
}

impl Confirm {
    /// Seconds left; the pointer over the pill holds the count.
    pub fn remaining(&self, t: f64) -> f64 {
        let paused = self.paused_for + self.hover_start.map_or(0.0, |h| t - h);
        (self.total - (t - self.start - paused)).max(0.0)
    }
}

/// A menu beside the Drop, on the pills' glass: the Linux app opens one
/// with a right click on it (Windows has the icon by the clock instead).
#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub items: Vec<MenuItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MenuItem {
    pub text: String,
    /// False: grey, a hint, it takes no click.
    pub enabled: bool,
    /// A tick before it: the choice in use.
    pub checked: bool,
    /// A thin line above it, between groups.
    pub line_above: bool,
}

impl MenuItem {
    pub fn new(text: impl Into<String>) -> MenuItem {
        MenuItem {
            text: text.into(),
            enabled: true,
            checked: false,
            line_above: false,
        }
    }
    pub fn hint(text: impl Into<String>) -> MenuItem {
        MenuItem {
            enabled: false,
            ..MenuItem::new(text)
        }
    }
    pub fn checked(mut self, on: bool) -> MenuItem {
        self.checked = on;
        self
    }
    pub fn line_above(mut self) -> MenuItem {
        self.line_above = true;
        self
    }
}

/// What the model tells the window, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    /// A flight with this token landed: the action may fire.
    Landed(u64),
    /// The user's answer to a confirmation; time-outs and leaving the
    /// waiting state answer no.
    Confirm { id: String, approved: bool },
}

pub struct Model {
    pub state: State,
    pub label: String,
    pub pose: Pose,
    pub bubble: Option<Bubble>,
    pub confirm: Option<Confirm>,
    /// Open while the user picks from it; the window closes it.
    pub menu: Option<Menu>,
    /// The microphone's level, smoothed, 0 to 1.
    pub mic: f64,
    /// Pixels per point where the Drop is.
    pub k: f64,
    /// The system's animations are off: no flights, breathing or shake.
    pub reduce_motion: bool,
    pub words: Words,
    prev_state: State,
    burst_start: Option<f64>,
    ripple: Option<(P, f64)>,
    flight: Option<Flight>,
    landing: Vec<(f64, u64)>,
    velocity: P,
    last_advance: Option<f64>,
    last_state_change: f64,
    error_start: Option<f64>,
    state_reset: Option<f64>,
    raw_mic: f64,
    hold_until: Option<f64>,
    /// Breathing counts from here after a rest (and from 2 s after a change).
    breath_from: f64,
    last_pointer: P,
    still_since: f64,
    resting: bool,
    /// Where the tip waits when no request runs (screen pixels); None: it
    /// follows the pointer.
    home: Option<P>,
    out: Vec<Out>,
}

/// Where the tip waits on a monitor (all of it, and `work` without the
/// taskbar): in the corner by the clock, at the taskbar's far end. Bottom
/// right with the taskbar at the bottom or right (or hidden), top right
/// with it at the top, bottom left with it on the left.
pub fn home_in(work: Rect, all: Rect, k: f64) -> P {
    let (near, far) = ((HOME_INSET - TIP_TO_CENTER) * k, (HOME_INSET + TIP_TO_CENTER) * k);
    let x = if work.x > all.x {
        work.x + near
    } else {
        work.right() - far
    };
    let y = if work.y > all.y {
        work.y + near
    } else {
        work.bottom() - far
    };
    P::new(x, y)
}

impl Model {
    pub fn new(pointer: P, k: f64, now: f64, words: Words) -> Model {
        Model {
            state: State::Idle,
            label: String::new(),
            pose: Pose {
                tip: pointer + REST * k,
                tilt: 0.0,
                scale: 1.0,
                breath: 0.0,
                trail: Vec::new(),
                shake: 0.0,
                time: now,
            },
            bubble: None,
            confirm: None,
            menu: None,
            mic: 0.0,
            k,
            reduce_motion: false,
            words,
            prev_state: State::Idle,
            burst_start: None,
            ripple: None,
            flight: None,
            landing: Vec::new(),
            velocity: P::default(),
            last_advance: None,
            last_state_change: now,
            error_start: None,
            state_reset: None,
            raw_mic: 0.0,
            hold_until: None,
            breath_from: now,
            last_pointer: pointer,
            still_since: now,
            resting: false,
            home: None,
            out: Vec::new(),
        }
    }

    /// Wait at `home` instead of following the pointer: the Drop leaves it
    /// only to fly where the agent acts, stays there while the request
    /// runs, and comes back once it is over. The first call puts it there.
    pub fn set_home(&mut self, home: P) {
        if self.home.is_none() {
            self.pose.tip = home;
            self.velocity = P::default();
        }
        self.home = Some(home);
    }

    /// Where the Drop heads when it is not flying; None: it stays put.
    fn spring_target(&self, pointer: P, t: f64) -> Option<P> {
        if self.hold_until.is_some_and(|h| t < h) {
            return None;
        }
        match self.home {
            // A new request starts at home; between its steps the Drop
            // waits where it last acted.
            Some(home) => {
                matches!(self.state, State::Idle | State::Listening | State::Done | State::Error).then_some(home)
            }
            None => (!matches!(self.state, State::Working | State::Waiting)).then_some(pointer + REST * self.k),
        }
    }

    /// Idle, still and not breathing: the picture stays as it is until the
    /// pointer moves or something happens.
    pub fn resting(&self) -> bool {
        self.resting
    }

    /// The state, with its own word on the pill.
    pub fn set(&mut self, s: State, now: f64) {
        let word = self.words.states[s as usize].to_string();
        self.set_with(s, word, now);
    }

    /// The state, with `text` on the pill.
    pub fn set_with(&mut self, s: State, text: String, now: f64) {
        if s != self.state {
            self.prev_state = self.state;
            self.last_state_change = now;
            self.resting = false;
            if self.home.is_some() {
                // Waiting at home no pointer wakes it: a change counts as one.
                self.still_since = now;
            }
        }
        self.state = s;
        self.label = text;
        self.error_start = (s == State::Error).then_some(now);
        if s == State::Done {
            self.burst_start = Some(now);
        }
        self.state_reset = matches!(s, State::Error | State::Done).then_some(now + 4.0);
        if s != State::Waiting {
            // The brain waits for the answer: never drop a confirmation silently.
            if let Some(c) = self.confirm.take() {
                self.out.push(Out::Confirm {
                    id: c.id,
                    approved: false,
                });
            }
        }
    }

    pub fn show_error(&mut self, text: &str, now: f64) {
        self.set_with(State::Error, text.chars().take(40).collect(), now);
    }

    pub fn say(&mut self, text: &str, now: f64) {
        self.say_for(text, now, 3.0);
    }

    /// Say something that stays `hold` seconds, as the hello at start.
    pub fn say_for(&mut self, text: &str, now: f64, hold: f64) {
        self.bubble = Some(Bubble {
            text: text.to_string(),
            style: Style::Say,
            start: now,
            hold,
        });
    }

    pub fn transcript(&mut self, text: &str, now: f64) {
        self.bubble = Some(Bubble {
            text: text.to_string(),
            style: Style::Transcript,
            start: now,
            hold: 0.0,
        });
    }

    pub fn heard(&mut self, text: &str, now: f64) {
        self.bubble = Some(Bubble {
            text: text.to_string(),
            style: Style::Heard,
            start: now,
            hold: 0.0,
        });
    }

    /// Take away a bubble of `style`, if that is what shows.
    pub fn clear(&mut self, style: Style) {
        if self.bubble.as_ref().is_some_and(|b| b.style == style) {
            self.bubble = None;
        }
    }

    pub fn request_confirm(&mut self, id: &str, summary: &str, countdown: f64, now: f64) {
        self.confirm = Some(Confirm {
            id: id.to_string(),
            summary: summary.to_string(),
            total: countdown.max(1.0),
            start: now,
            paused_for: 0.0,
            hover_start: None,
        });
        self.set(State::Waiting, now);
    }

    pub fn answer_confirm(&mut self, approved: bool, now: f64) {
        let Some(c) = self.confirm.take() else { return };
        self.out.push(Out::Confirm { id: c.id, approved });
        self.set(if approved { State::Working } else { State::Idle }, now);
    }

    pub fn hover_confirm(&mut self, inside: bool, now: f64) {
        let Some(c) = self.confirm.as_mut() else { return };
        match (inside, c.hover_start) {
            (true, None) => c.hover_start = Some(now),
            (false, Some(h)) => {
                c.paused_for += now - h;
                c.hover_start = None;
            }
            _ => {}
        }
    }

    pub fn set_mic(&mut self, level: f64) {
        self.raw_mic = level.clamp(0.0, 1.0);
    }

    /// Fly the tip to `target`; `token` lands 50 ms after it does (the click).
    pub fn fly(&mut self, target: P, token: Option<u64>, now: f64) {
        self.hold_until = None;
        if self.reduce_motion {
            self.pose.tip = target;
            self.flight = None;
            if let Some(t) = token {
                self.landing.push((now + 0.15, t));
            }
            return;
        }
        let f = Flight::plan(self.pose.tip, target, now, self.k);
        if let Some(t) = token {
            self.landing.push((f.start_time + f.duration + 0.05, t));
        }
        self.flight = Some(f);
    }

    pub fn flying(&self) -> bool {
        self.flight.is_some()
    }

    /// What happened since the last call.
    pub fn take_out(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.out)
    }

    /// One frame at time `t`, the pointer at `pointer`.
    pub fn advance(&mut self, pointer: P, t: f64) {
        let dt = self.last_advance.map_or(1.0 / 60.0, |l| (t - l).clamp(0.0, 0.05));
        self.last_advance = Some(t);
        // Following the pointer, its moves wake the Drop; at home, its own do.
        if self.home.is_none() && (pointer - self.last_pointer).len() > 0.5 {
            self.last_pointer = pointer;
            self.still_since = t;
            if self.resting {
                // Wake at the bottom of a breath, where the rest began.
                self.resting = false;
                self.breath_from = t;
            }
        }
        let mut p = self.pose.clone();
        p.time = t;
        // The mic level: 40 ms attack, 180 ms release.
        let tau = if self.raw_mic > self.mic { 0.04 } else { 0.18 };
        self.mic += (self.raw_mic - self.mic) * (1.0 - (-dt / tau).exp());

        if let Some(f) = self.flight {
            let (at, tilt, scale) = f.pose(t);
            p.tip = at;
            p.tilt = tilt;
            p.scale = scale;
            p.trail = f.trail(t);
            if f.finished(t) {
                self.flight = None;
                p.trail.clear();
                p.tilt = 0.0;
                p.scale = 1.0;
                self.ripple = Some((f.end, t));
            }
        } else if let Some(target) = self.spring_target(pointer, t) {
            // A spring, damped just under critical, toward the pointer or home.
            let (k, damp) = (120.0, 2.0 * 120f64.sqrt() * 0.72);
            let a = (target - p.tip) * k - self.velocity * damp;
            self.velocity = self.velocity + a * dt;
            p.tip = p.tip + self.velocity * dt;
            p.trail.clear();
        } else if self.home.is_some() {
            // Held where it last acted: no speed left over for the way home.
            self.velocity = P::default();
        }
        if self.home.is_some() && (p.tip - self.pose.tip).len() > 0.05 {
            self.still_since = t;
            if self.resting {
                self.resting = false;
                self.breath_from = t;
            }
        }
        if !self.landing.is_empty() {
            let mut due: Vec<(f64, u64)> = self.landing.iter().copied().filter(|(at, _)| *at <= t).collect();
            self.landing.retain(|(at, _)| *at > t);
            due.sort_by(|a, b| a.0.total_cmp(&b.0));
            self.out.extend(due.into_iter().map(|(_, token)| Out::Landed(token)));
        }
        // Breathing, 2 s after the last change; after a long stillness it
        // stops at the bottom of a breath, and a move starts it there again.
        let from = (self.last_state_change + 2.0).max(self.breath_from);
        p.breath = if !self.resting && !self.reduce_motion && self.flight.is_none() && t > from {
            (1.0 - (TAU * (t - from) / BREATH_PERIOD).cos()) / 2.0
        } else {
            0.0
        };
        if !self.resting && self.state == State::Idle && t - self.still_since > REST_AFTER && p.breath < 0.01 {
            self.resting = true;
            p.breath = 0.0;
        }
        // An error shakes: 3 cycles, 6 points, 0.4 s.
        p.shake = match self.error_start {
            Some(e) if t - e < 0.4 && !self.reduce_motion => {
                6.0 * ((t - e) / 0.4 * 3.0 * TAU).sin() * (1.0 - (t - e) / 0.4)
            }
            _ => 0.0,
        };
        if self.state_reset.is_some_and(|r| t > r) {
            self.state_reset = None;
            self.set_with(State::Idle, String::new(), t);
        }
        if self.bubble.as_ref().is_some_and(|b| b.expired(t)) {
            self.bubble = None;
        }
        if self.confirm.as_ref().is_some_and(|c| c.remaining(t) <= 0.0) {
            self.answer_confirm(false, t); // a time-out is a no
        }
        if self.hold_until.is_some_and(|h| t >= h) {
            self.hold_until = None;
            self.velocity = P::default();
        }
        if self.ripple.is_some_and(|(_, at)| t - at > 0.6) {
            self.ripple = None;
        }
        if self.burst_start.is_some_and(|b| t - b > 0.7) {
            self.burst_start = None;
        }
        self.pose = p;
    }
}

// ----- text from the platform -----

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    /// 12 pt semibold: the pill.
    Label,
    /// 13.5 pt medium: the bubble.
    Bubble,
    /// 12 pt regular.
    Callout,
    /// 11 pt semibold, fixed width: the countdown.
    Mono,
}

impl Face {
    pub fn points(self) -> f64 {
        match self {
            Face::Label | Face::Callout => 12.0,
            Face::Bubble => 13.5,
            Face::Mono => 11.0,
        }
    }
    pub fn weight(self) -> u32 {
        match self {
            Face::Label | Face::Mono => 600,
            Face::Bubble => 500,
            Face::Callout => 400,
        }
    }
    pub fn mono(self) -> bool {
        self == Face::Mono
    }
}

/// One line of text: how much each pixel is covered, 0 to 255.
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub cov: Vec<u8>,
}

pub trait Fonts {
    /// How wide `text` is, in pixels.
    fn measure(&mut self, text: &str, face: Face, k: f64) -> f64;
    /// The height of one line, in pixels.
    fn line_height(&mut self, face: Face, k: f64) -> f64;
    /// One line, as wide as `measure` says and as tall as `line_height`.
    fn render(&mut self, text: &str, face: Face, k: f64) -> Option<Rc<Mask>>;
}

/// The longest start of `s` that fits in `max_w`, with "…" when cut.
fn ellipsize(f: &mut dyn Fonts, s: &str, face: Face, k: f64, max_w: f64) -> String {
    if f.measure(s, face, k) <= max_w {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let cut = |n: usize| chars[..n].iter().collect::<String>().trim_end().to_string() + "…";
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if f.measure(&cut(mid), face, k) <= max_w {
            lo = mid
        } else {
            hi = mid - 1
        }
    }
    cut(lo)
}

/// Words into lines no wider than `max_w`, `max_lines` at most.
fn wrap(f: &mut dyn Fonts, text: &str, face: Face, k: f64, max_w: f64, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() {
            word.to_string()
        } else {
            format!("{line} {word}")
        };
        if f.measure(&candidate, face, k) <= max_w {
            line = candidate;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        // A word wider than a line breaks where it must.
        let mut part = String::new();
        for ch in word.chars() {
            part.push(ch);
            if f.measure(&part, face, k) > max_w && part.chars().count() > 1 {
                part.pop();
                lines.push(std::mem::take(&mut part));
                part.push(ch);
            }
        }
        line = part;
    }
    if !line.is_empty() {
        lines.push(line);
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        let last = lines.pop().unwrap_or_default();
        lines.push(ellipsize(f, &(last + "…"), face, k, max_w));
    }
    lines
}

fn fill_seconds(template: &str, n: u32) -> String {
    template.replacen("{}", &n.to_string(), 1)
}

// ----- layout -----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Stop,
    Cancel,
    Now,
    /// The menu's item at this index.
    Item(usize),
}

struct PillBox {
    rect: Rect,
    text: String,
    /// None once the work is over: Done and Error have nothing to stop.
    stop: Option<Rect>,
}

struct ConfirmBox {
    rect: Rect,
    ring: P,
    secs: u32,
    summary: String,
    summary_x: f64,
    in_text: String,
    in_x: f64,
    divider_x: f64,
    cancel: Rect,
    now: Rect,
}

struct MenuBox {
    rect: Rect,
    /// Each item's row, the same order as the menu's items.
    rows: Vec<Rect>,
}

/// A menu row's height and the menu's padding above and below its rows.
const MENU_ROW: f64 = 30.0;
const MENU_PAD: f64 = 6.0;

struct BubbleBox {
    /// The body; the tail sticks out of it toward the Drop.
    body: Rect,
    tail_left: bool,
    lines: Vec<String>,
    line_h: f64,
    opacity: f64,
}

/// Where everything goes this frame.
pub struct Layout {
    /// All that is drawn, in screen pixels, whole numbers.
    pub bounds: Rect,
    /// What takes clicks, in screen pixels.
    pub buttons: Vec<(Button, Rect)>,
    /// The body's centre without breath or shake; the pills hang from it.
    pub center: P,
    anchor: P,
    pill: Option<PillBox>,
    confirm: Option<ConfirmBox>,
    bubble: Option<BubbleBox>,
    menu: Option<MenuBox>,
}

impl Layout {
    pub fn button_at(&self, q: P) -> Option<Button> {
        self.buttons.iter().find(|(_, r)| r.contains(q)).map(|(b, _)| *b)
    }
    /// The menu, if one is open.
    pub fn menu(&self) -> Option<Rect> {
        self.menu.as_ref().map(|m| m.rect)
    }
    /// The pill or the confirmation, if one shows.
    pub fn panel(&self) -> Option<Rect> {
        self.confirm
            .as_ref()
            .map(|c| c.rect)
            .or(self.pill.as_ref().map(|p| p.rect))
    }
}

/// Place the Drop, its trail, the pill and the bubble. `screen` is the
/// monitor the Drop is on: the bubble flips and the pill stays inside it.
pub fn layout(m: &Model, f: &mut dyn Fonts, screen: Rect) -> Layout {
    let k = m.k;
    let pose = &m.pose;
    let t = pose.time;
    let center = pose.tip + P::new(TIP_TO_CENTER, TIP_TO_CENTER) * k;
    let anchor = center + P::new(pose.shake * k, -1.5 * pose.breath * k);
    let s = pose.scale * (1.0 + 0.035 * pose.breath);
    // Everything the Drop draws, its glow and rings included.
    let mut bounds = Rect::around(anchor, 40.0 * k * s);
    for d in &pose.trail {
        bounds = bounds.union(Rect::around(d.at, d.size * k / 2.0 + 1.0));
    }
    if let Some((at, _)) = m.ripple {
        bounds = bounds.union(Rect::around(at, 24.0 * k));
    }
    let mut buttons = Vec::new();
    let keep_inside = |r: Rect| -> Rect {
        let x = r.x.min(screen.right() - r.w - 4.0 * k).max(screen.x + 4.0 * k);
        let below = r.y.min(screen.bottom() - r.h - 4.0 * k);
        // No room below the Drop: the pill goes above it.
        let y = if below < r.y {
            center.y - PILL_GAP * k - 15.0 * k - r.h / 2.0
        } else {
            r.y
        };
        Rect { x, y, ..r }
    };
    let pill_center = P::new(center.x, center.y + (PILL_GAP + 15.0) * k);
    let mut pill = None;
    let mut confirm = None;
    // An open menu is all there is beside the Drop: the confirmation, the
    // pill and the bubble would show through its glass and take clicks
    // under it. They come back when it closes.
    let menu_open = m.menu.is_some();
    if let Some(c) = m.confirm.as_ref().filter(|_| !menu_open) {
        let secs = c.remaining(t).ceil() as u32;
        let summary = ellipsize(f, &c.summary, Face::Label, k, 260.0 * k);
        let in_text = fill_seconds(m.words.in_s, secs);
        let (pad, gap, ring) = (6.0 * k, 8.0 * k, 22.0 * k);
        let sw = f.measure(&summary, Face::Label, k);
        let iw = f.measure(&in_text, Face::Callout, k);
        let cw = f.measure(m.words.cancel, Face::Label, k) + 18.0 * k;
        let nw = f.measure(m.words.now, Face::Label, k) + 18.0 * k;
        let w = pad + ring + gap + sw + gap + iw + gap + 0.5 * k + gap + cw + gap + nw + pad;
        let h = 34.0 * k;
        let rect = keep_inside(Rect {
            x: pill_center.x - w / 2.0,
            y: pill_center.y - h / 2.0,
            w,
            h,
        });
        let cy = rect.center().y;
        let mut x = rect.x + pad;
        let ring_c = P::new(x + ring / 2.0, cy);
        x += ring + gap;
        let summary_x = x;
        x += sw + gap;
        let in_x = x;
        x += iw + gap;
        let divider_x = x;
        x += 0.5 * k + gap;
        let cancel = Rect {
            x,
            y: cy - 11.0 * k,
            w: cw,
            h: 22.0 * k,
        };
        x += cw + gap;
        let now = Rect {
            x,
            y: cy - 11.0 * k,
            w: nw,
            h: 22.0 * k,
        };
        buttons.push((Button::Cancel, cancel));
        buttons.push((Button::Now, now));
        bounds = bounds.union(rect.outset(16.0 * k));
        confirm = Some(ConfirmBox {
            rect,
            ring: ring_c,
            secs,
            summary,
            summary_x,
            in_text,
            in_x,
            divider_x,
            cancel,
            now,
        });
    } else if !menu_open && m.state != State::Idle && !m.label.is_empty() {
        let text = ellipsize(f, &m.label, Face::Label, k, 280.0 * k);
        let stoppable = !matches!(m.state, State::Done | State::Error);
        let end = if stoppable { 7.0 + 18.0 + 4.0 } else { 12.0 };
        let w = (10.0 + 6.0 + 7.0) * k + f.measure(&text, Face::Label, k) + end * k;
        let h = 26.0 * k;
        let rect = keep_inside(Rect {
            x: pill_center.x - w / 2.0,
            y: pill_center.y - h / 2.0,
            w,
            h,
        });
        let stop = stoppable.then(|| Rect::around(P::new(rect.right() - 13.0 * k, rect.center().y), 9.0 * k));
        if let Some(stop) = stop {
            buttons.push((Button::Stop, stop));
        }
        bounds = bounds.union(rect.outset(16.0 * k));
        pill = Some(PillBox { rect, text, stop });
    }
    let mut bubble = None;
    if let Some(b) = m.bubble.as_ref().filter(|_| !menu_open) {
        let opacity = b.opacity(t);
        let max_lines = if b.style == Style::Say { SAY_LINES } else { HEARD_LINES };
        let lines = wrap(f, &b.text, Face::Bubble, k, (240.0 - 24.0) * k, max_lines);
        let line_h = f.line_height(Face::Bubble, k);
        let text_w = lines.iter().map(|l| f.measure(l, Face::Bubble, k)).fold(0.0, f64::max);
        let caret = if b.style == Style::Transcript { 2.5 * k } else { 0.0 };
        let (w, h) = (text_w + caret + 24.0 * k, lines.len().max(1) as f64 * line_h + 18.0 * k);
        // Beside the Drop, the tail's point 16 points from its centre;
        // on its left when the right has no room.
        let tail_left = center.x + (24.0 + 240.0) * k <= screen.right();
        let x = if tail_left {
            center.x + 24.0 * k
        } else {
            center.x - 24.0 * k - w
        };
        let y = (center.y - h / 2.0 - 4.0 * k * (1.0 - opacity))
            .min(screen.bottom() - h - 4.0 * k)
            .max(screen.y + 4.0 * k);
        let body = Rect { x, y, w, h };
        bounds = bounds.union(body.outset(24.0 * k));
        bubble = Some(BubbleBox {
            body,
            tail_left,
            lines,
            line_h,
            opacity,
        });
    }
    let mut menu = None;
    if let Some(mm) = &m.menu {
        // A tick's room on the left, the longest item, a margin on the right.
        let text_w = mm
            .items
            .iter()
            .map(|i| f.measure(&i.text, Face::Label, k))
            .fold(0.0, f64::max)
            .min(360.0 * k);
        let w = (12.0 + 18.0 + 16.0) * k + text_w;
        let h = (2.0 * MENU_PAD + MENU_ROW * mm.items.len() as f64) * k;
        // Beside the Drop on the side with room (its corner is usually at
        // the bottom right), level with it, inside the screen.
        let x = if center.x - (24.0 * k + w) >= screen.x + 4.0 * k {
            center.x - 24.0 * k - w
        } else {
            center.x + 24.0 * k
        };
        let x = x.min(screen.right() - w - 4.0 * k).max(screen.x + 4.0 * k);
        let y = (center.y - h + 16.0 * k)
            .min(screen.bottom() - h - 4.0 * k)
            .max(screen.y + 4.0 * k);
        let rect = Rect { x, y, w, h };
        let rows: Vec<Rect> = (0..mm.items.len())
            .map(|i| Rect {
                x: x + 4.0 * k,
                y: y + (MENU_PAD + MENU_ROW * i as f64) * k,
                w: w - 8.0 * k,
                h: MENU_ROW * k,
            })
            .collect();
        for (i, (item, row)) in mm.items.iter().zip(&rows).enumerate() {
            if item.enabled {
                buttons.push((Button::Item(i), *row));
            }
        }
        bounds = bounds.union(rect.outset(24.0 * k));
        menu = Some(MenuBox { rect, rows });
    }
    let bounds = Rect {
        x: bounds.x.floor(),
        y: bounds.y.floor(),
        w: (bounds.right().ceil() - bounds.x.floor()).min(4096.0),
        h: (bounds.bottom().ceil() - bounds.y.floor()).min(4096.0),
    };
    Layout {
        bounds,
        buttons,
        center,
        anchor,
        pill,
        confirm,
        bubble,
        menu,
    }
}

// ----- drawing -----

/// A premultiplied RGBA image covering `Layout::bounds`.
pub struct Canvas {
    pub x: i32,
    pub y: i32,
    pub w: usize,
    pub h: usize,
    px: Vec<[f32; 4]>,
}

impl Canvas {
    pub fn new(r: Rect) -> Canvas {
        let (w, h) = (r.w.max(1.0) as usize, r.h.max(1.0) as usize);
        Canvas {
            x: r.x as i32,
            y: r.y as i32,
            w,
            h,
            px: vec![[0.0; 4]; w * h],
        }
    }

    /// Premultiplied BGRA, top row first: what a 32-bit DIB for
    /// `UpdateLayeredWindow` holds.
    pub fn bgra(&self) -> Vec<u8> {
        let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        self.px
            .iter()
            .flat_map(|p| [b(p[2]), b(p[1]), b(p[0]), b(p[3])])
            .collect()
    }

    /// The pixel at screen (x, y), premultiplied RGBA, or clear outside.
    pub fn at(&self, x: i32, y: i32) -> [f32; 4] {
        let (cx, cy) = (x - self.x, y - self.y);
        if cx < 0 || cy < 0 || cx as usize >= self.w || cy as usize >= self.h {
            return [0.0; 4];
        }
        self.px[cy as usize * self.w + cx as usize]
    }

    /// Run `f` on each pixel of `area`, with the pixel's centre in screen space.
    fn each(&mut self, area: Rect, mut f: impl FnMut(P, &mut [f32; 4])) {
        let clampx = |v: f64| (v - self.x as f64).clamp(0.0, self.w as f64) as usize;
        let clampy = |v: f64| (v - self.y as f64).clamp(0.0, self.h as f64) as usize;
        let (x0, x1) = (clampx(area.x.floor()), clampx(area.right().ceil()));
        let (y0, y1) = (clampy(area.y.floor()), clampy(area.bottom().ceil()));
        for y in y0..y1 {
            for x in x0..x1 {
                let q = P::new(self.x as f64 + x as f64 + 0.5, self.y as f64 + y as f64 + 0.5);
                f(q, &mut self.px[y * self.w + x]);
            }
        }
    }

    /// A line of text with its top-left at (x, y), cut at `clip_w`.
    fn text(&mut self, mask: &Mask, x: f64, y: f64, clip_w: f64, alpha: f64, color: &dyn Fn(f64) -> Rgba) {
        let (x0, y0) = (x.round() as i64 - self.x as i64, y.round() as i64 - self.y as i64);
        let cw = (clip_w.ceil().max(0.0) as usize).min(mask.w);
        for my in 0..mask.h {
            let cy = y0 + my as i64;
            if cy < 0 || cy >= self.h as i64 {
                continue;
            }
            for mx in 0..cw {
                let cv = mask.cov[my * mask.w + mx];
                let cx = x0 + mx as i64;
                if cv == 0 || cx < 0 || cx >= self.w as i64 {
                    continue;
                }
                let c = color(mx as f64 / mask.w.max(1) as f64);
                over(
                    &mut self.px[cy as usize * self.w + cx as usize],
                    c,
                    alpha * cv as f64 / 255.0,
                );
            }
        }
    }
}

/// `c` at `alpha` over the pixel.
fn over(px: &mut [f32; 4], c: Rgba, alpha: f64) {
    let a = (c.a * alpha as f32).clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let inv = 1.0 - a;
    px[0] = c.r * a + px[0] * inv;
    px[1] = c.g * a + px[1] * inv;
    px[2] = c.b * a + px[2] * inv;
    px[3] = a + px[3] * inv;
}

/// Coverage of a pixel by a shape whose signed distance (pixels) is `d`.
fn cov(d: f64) -> f64 {
    (0.5 - d).clamp(0.0, 1.0)
}

fn erfc(x: f64) -> f64 {
    // Abramowitz and Stegun 7.1.26.
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * z);
    let y = t
        * (0.254_829_592 + t * (-0.284_496_736 + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))))
        * (-z * z).exp();
    if x >= 0.0 { y } else { 2.0 - y }
}

/// A shape blurred like a shadow: `d` its signed distance, `sigma` the blur (pixels).
fn blur(d: f64, sigma: f64) -> f64 {
    let x = d / (sigma.max(0.01) * SQRT_2);
    // Past 2.6 the tail is under 1/8000: nothing a byte can show.
    if x >= 2.6 {
        0.0
    } else if x <= -2.6 {
        1.0
    } else {
        0.5 * erfc(x)
    }
}

fn sd_circle(q: P, c: P, r: f64) -> f64 {
    (q - c).len() - r
}

fn sd_segment(q: P, a: P, b: P) -> f64 {
    let (pa, ba) = (q - a, b - a);
    let h = (pa.dot(ba) / ba.dot(ba)).clamp(0.0, 1.0);
    (pa - ba * h).len()
}

fn sd_round_rect(q: P, r: Rect, radius: f64) -> f64 {
    let c = r.center();
    let dx = (q.x - c.x).abs() - (r.w / 2.0 - radius);
    let dy = (q.y - c.y).abs() - (r.h / 2.0 - radius);
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
}

fn sd_triangle(q: P, a: P, b: P, c: P) -> f64 {
    let (e0, e1, e2) = (b - a, c - b, a - c);
    let (v0, v1, v2) = (q - a, q - b, q - c);
    let pq = |v: P, e: P| v - e * (v.dot(e) / e.dot(e)).clamp(0.0, 1.0);
    let (pq0, pq1, pq2) = (pq(v0, e0), pq(v1, e1), pq(v2, e2));
    let s = (e0.x * e2.y - e0.y * e2.x).signum();
    let d0 = (pq0.dot(pq0), s * (v0.x * e0.y - v0.y * e0.x));
    let d1 = (pq1.dot(pq1), s * (v1.x * e1.y - v1.y * e1.x));
    let d2 = (pq2.dot(pq2), s * (v2.x * e2.y - v2.y * e2.x));
    let dist = d0.0.min(d1.0).min(d2.0);
    let side = d0.1.min(d1.1).min(d2.1);
    -dist.sqrt() * side.signum()
}

/// The Drop's outline, in its 28-point box.
fn sd_drop(q: P) -> f64 {
    let dc = sd_circle(q, CENTER, RADIUS);
    // Outside the circle, a point farther from the tip's box than from the
    // circle has the circle nearer: skip the triangle (most of the frame).
    if dc >= 0.0 {
        let bx = (TIP.x - q.x).max(q.x - SIDE_A.x).max(0.0);
        let by = (TIP.y - q.y).max(q.y - SIDE_B.y).max(0.0);
        if bx.hypot(by) >= dc {
            return dc;
        }
    }
    dc.min(sd_triangle(q, TIP, SIDE_A, SIDE_B))
}

/// The glyph inside the Drop, in its box; None when it shows none.
fn sd_glyph(state: State, q: P) -> Option<f64> {
    match state {
        State::Waiting | State::Paused => {
            let bar = |x: f64| {
                sd_round_rect(
                    q,
                    Rect {
                        x,
                        y: 12.5,
                        w: 2.2,
                        h: 7.0,
                    },
                    0.8,
                )
            };
            Some(bar(16.0 - 3.3).min(bar(16.0 + 1.1)))
        }
        State::Error => {
            let stem = sd_segment(q, P::new(16.0, 11.6), P::new(16.0, 16.4)) - 1.2;
            Some(stem.min(sd_circle(q, P::new(16.0, 19.6), 1.3)))
        }
        State::Done => {
            let (a, b, c) = (P::new(12.6, 16.2), P::new(15.0, 18.6), P::new(19.6, 13.6));
            Some(sd_segment(q, a, b).min(sd_segment(q, b, c)) - 1.0)
        }
        _ => None,
    }
}

/// From the screen into the Drop's box, and the pixels per box unit.
struct DropSpace {
    anchor: P,
    sin: f64,
    cos: f64,
    px: f64,
}

impl DropSpace {
    fn local(&self, q: P) -> P {
        let v = q - self.anchor;
        P::new(
            CENTER.x + (v.x * self.cos + v.y * self.sin) / self.px,
            CENTER.y + (-v.x * self.sin + v.y * self.cos) / self.px,
        )
    }
}

/// The Drop in `state`, drawn into `c`.
#[allow(clippy::too_many_arguments)]
fn draw_drop(
    c: &mut Canvas,
    space: &DropSpace,
    state: State,
    from: State,
    fade: f64,
    t: f64,
    mic: f64,
    burst: Option<f64>,
    reduce: bool,
    glow_on: bool,
) {
    let (from, to) = (from.body(), state.body());
    let (glow, glow_r, glow_y) = state.glow();
    let (canopy, landed, white) = (rgba(CANOPY, 1.0), rgba(LANDED, 1.0), rgba(0xFFFFFF, 1.0));
    let shimmer = [rgba(0xFFFFFF, 0.0), rgba(0xFFFFFF, 0.8), rgba(SKY, 0.5), rgba(SKY, 0.0)];
    let phase = (t % 1.1) / 1.1;
    let (s25, c25) = 25f64.to_radians().sin_cos();
    let (s45, c45) = 45f64.to_radians().sin_cos();
    let px = space.px;
    let area = Rect::around(space.anchor, 40.0 * px);
    // Past these distances from the centre (box units) nothing shows: the
    // tip is 18.4 out, the glow fades out 2.6 sigma past the outline, and
    // the rings end at 31.
    let tip = (TIP - CENTER).len();
    let glow_reach = tip + 2.6 * SQRT_2 * glow_r / 2.0 + glow_y + 1.0;
    let reach = if glow_on { glow_reach } else { tip + 1.0 }.max(32.0);
    c.each(area, |q, out| {
        let p = space.local(q);
        let from_center = (p - CENTER).len();
        if from_center > reach {
            return;
        }
        if glow_on && from_center < glow_reach {
            let dg = sd_drop(P::new(p.x, p.y - glow_y)) * px;
            over(out, glow, blur(dg, glow_r / 2.0 * px));
        }
        if state == State::Listening {
            let (s1, o1) = if reduce {
                (1.3, 0.2 + mic * 0.5)
            } else {
                (1.0 + mic * 0.9, 0.55)
            };
            over(out, canopy, o1 * cov(((from_center - 11.0 * s1).abs() - 0.8 * s1) * px));
            if !reduce {
                let s2 = 1.3 + mic * 1.3;
                over(
                    out,
                    canopy,
                    0.22 * cov(((from_center - 11.0 * s2).abs() - 0.6 * s2) * px),
                );
            }
        }
        if let Some(b) = burst {
            let sb = 0.6 + 1.6 * (b / 0.6);
            over(
                out,
                landed,
                0.5 * (1.0 - b / 0.6) * cov(((from_center - 11.0 * sb).abs() - sb) * px),
            );
        }
        let d = sd_drop(p);
        let body = cov(d * px);
        if body > 0.0 {
            let g = (p.x + p.y) / 56.0;
            over(out, mix(gradient(&from, g), gradient(&to, g), fade), body);
            if state == State::Thinking && !reduce {
                let v = P::new(p.x - (14.0 - 24.0 + 48.0 * phase), p.y - 14.0);
                let u = v.x * c25 + v.y * s25;
                if u.abs() < 7.0 {
                    over(out, gradient(&shimmer, (u + 7.0) / 14.0), body);
                }
            }
            let v = p - P::new(12.5, 12.5);
            let (ex, ey) = (v.x * c45 - v.y * s45, v.x * s45 + v.y * c45);
            let de = ((ex / 4.5).hypot(ey / 3.0) - 1.0) * 3.0;
            over(out, white, 0.35 * cov(de * px));
        }
        over(out, white, 0.95 * cov((d.abs() - 0.8) * px));
        if let Some(dg) = sd_glyph(state, p) {
            over(out, white, cov(dg * px));
        }
    });
}

/// The pills' and the bubble's surface: two shadows, the tint, a hairline.
fn surface(c: &mut Canvas, shape: &dyn Fn(P) -> f64, rect: Rect, k: f64, opacity: f64) {
    let (black, tint, hair) = (rgba(0, 1.0), rgba(SURFACE, 0.9), rgba(0xFFFFFF, 0.09));
    c.each(rect.outset(20.0 * k), |q, out| {
        over(
            out,
            black,
            0.16 * opacity * blur(shape(q - P::new(0.0, 6.0 * k)), 4.5 * k),
        );
        over(out, black, 0.10 * opacity * blur(shape(q - P::new(0.0, k)), 0.5 * k));
        let d = shape(q);
        over(out, tint, opacity * cov(d));
        over(out, hair, opacity * cov(d.abs() - 0.25 * k));
    });
}

fn disc(c: &mut Canvas, center: P, r: f64, color: Rgba, alpha: f64) {
    c.each(Rect::around(center, r + 1.0), |q, out| {
        over(out, color, alpha * cov(sd_circle(q, center, r)))
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_text(c: &mut Canvas, f: &mut dyn Fonts, s: &str, face: Face, k: f64, x: f64, cy: f64, color: Rgba) {
    if let Some(m) = f.render(s, face, k) {
        c.text(&m, x, cy - m.h as f64 / 2.0, m.w as f64, 1.0, &|_| color);
    }
}

/// Draw this frame. `hover` is the button under the pointer.
pub fn paint(m: &Model, l: &Layout, f: &mut dyn Fonts, hover: Option<Button>) -> Canvas {
    let mut c = Canvas::new(l.bounds);
    let k = m.k;
    let pose = &m.pose;
    let t = pose.time;
    let canopy = rgba(CANOPY, 1.0);
    let ink = rgba(INK, 1.0);
    if !m.reduce_motion {
        for d in &pose.trail {
            disc(&mut c, d.at, d.size * k / 2.0, canopy, d.alpha);
        }
    }
    if let Some((at, start)) = m.ripple {
        let e = ((t - start) / 0.6).max(0.0);
        let r = 13.0 * (0.4 + 1.2 * e) * k;
        c.each(Rect::around(at, r + 2.0 * k), |q, out| {
            over(
                out,
                canopy,
                0.7 * (1.0 - e).max(0.0) * cov((sd_circle(q, at, r).abs()) - k),
            );
        });
    }
    let s = pose.scale * (1.0 + 0.035 * pose.breath);
    let (sin, cos) = pose.tilt.to_radians().sin_cos();
    let space = DropSpace {
        anchor: l.anchor,
        sin,
        cos,
        px: k * s,
    };
    let fade = smooth((t - m.last_state_change) / FAST);
    let burst = m.burst_start.map(|b| t - b).filter(|b| *b >= 0.0 && *b < 0.6);
    draw_drop(
        &mut c,
        &space,
        m.state,
        m.prev_state,
        fade,
        t,
        m.mic,
        burst,
        m.reduce_motion,
        true,
    );

    if let (Some(b), Some(bb)) = (&m.bubble, &l.bubble) {
        let body = bb.body;
        let cy = body.center().y;
        let tail = if bb.tail_left {
            (
                P::new(body.x + k, cy - 5.0 * k),
                P::new(body.x - 8.0 * k, cy),
                P::new(body.x + k, cy + 5.0 * k),
            )
        } else {
            let r = body.right();
            (
                P::new(r - k, cy - 5.0 * k),
                P::new(r + 8.0 * k, cy),
                P::new(r - k, cy + 5.0 * k),
            )
        };
        let radius = (14.0 * k).min(body.h / 2.0);
        // The tail is small: only near it can it be the nearer part (the
        // margin covers the shadows' reach).
        let near_tail = Rect::around(tail.1, 40.0 * k);
        let shape = |q: P| {
            let d = sd_round_rect(q, body, radius);
            if near_tail.contains(q) {
                d.min(sd_triangle(q, tail.0, tail.1, tail.2))
            } else {
                d
            }
        };
        surface(&mut c, &shape, body, k, bb.opacity);
        let color = rgba(if b.style == Style::Say { INK } else { INK2 }, 1.0);
        let mut left = b.visible(t);
        let (mut y, x) = (body.y + 9.0 * k, body.x + 12.0 * k);
        let mut end = P::new(x, y);
        for line in &bb.lines {
            let n = line.chars().count();
            let shown: String = line.chars().take(left).collect();
            left = left.saturating_sub(n);
            if let Some(mask) = f.render(line, Face::Bubble, k) {
                let w = if shown.len() == line.len() {
                    mask.w as f64
                } else {
                    f.measure(&shown, Face::Bubble, k)
                };
                c.text(&mask, x, y, w, bb.opacity, &|_| color);
                end = P::new(x + w, y);
            }
            y += bb.line_h;
        }
        if b.style == Style::Transcript && t % 1.0 < 0.5 {
            let caret = Rect {
                x: end.x + k,
                y: end.y + (bb.line_h - 15.0 * k) / 2.0,
                w: 1.5 * k,
                h: 15.0 * k,
            };
            c.each(caret, |q, out| over(out, canopy, cov(sd_round_rect(q, caret, 0.0))));
        }
    }

    if let Some(p) = &l.pill {
        let r = p.rect;
        surface(&mut c, &|q| sd_round_rect(q, r, r.h / 2.0), r, k, 1.0);
        let cy = r.center().y;
        let pulse = if m.state == State::Listening {
            0.55 + 0.45 * (TAU * t / 1.2).cos()
        } else {
            1.0
        };
        disc(
            &mut c,
            P::new(r.x + 13.0 * k, cy),
            3.0 * k,
            rgba(m.state.dot(), 1.0),
            pulse,
        );
        if let Some(mask) = f.render(&p.text, Face::Label, k) {
            let sky = rgba(SKY, 1.0);
            let phase = (t % 1.1) / 1.1;
            let thinking = m.state == State::Thinking && !m.reduce_motion;
            let color = move |frac: f64| {
                if thinking {
                    mix(ink, sky, 1.0 - ((frac - phase).abs() / 0.25).min(1.0))
                } else {
                    ink
                }
            };
            c.text(
                &mask,
                r.x + 23.0 * k,
                cy - mask.h as f64 / 2.0,
                mask.w as f64,
                1.0,
                &color,
            );
        }
        if let Some(stop) = p.stop {
            let stop = stop.center();
            disc(
                &mut c,
                stop,
                9.0 * k,
                ink,
                if hover == Some(Button::Stop) { 0.2 } else { 0.1 },
            );
            let sq = Rect::around(stop, 3.5 * k);
            c.each(sq.outset(1.0), |q, out| {
                over(out, ink, cov(sd_round_rect(q, sq, 1.5 * k)))
            });
        }
    }

    if let (Some(cf), Some(cb)) = (&m.confirm, &l.confirm) {
        let r = cb.rect;
        surface(&mut c, &|q| sd_round_rect(q, r, r.h / 2.0), r, k, 1.0);
        let cy = r.center().y;
        let hold = rgba(HOLD, 1.0);
        let hovering = cf.hover_start.is_some();
        let track = if hovering { rgba(HOLD, 0.2) } else { rgba(INK, 0.12) };
        let frac = if cf.total > 0.0 {
            (cf.remaining(t) / cf.total).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (ring, rr, half) = (cb.ring, 11.0 * k, 1.1 * k);
        let cap_a = ring + P::new(0.0, -rr);
        let cap_b = ring + P::new((frac * TAU).sin() * rr, -(frac * TAU).cos() * rr);
        c.each(Rect::around(ring, rr + 2.0 * k), |q, out| {
            let v = q - ring;
            over(out, track, cov((v.len() - rr).abs() - half));
            if frac > 0.0 {
                let mut a = v.x.atan2(-v.y);
                if a < 0.0 {
                    a += TAU;
                }
                let d = if a <= frac * TAU {
                    (v.len() - rr).abs()
                } else {
                    (q - cap_a).len().min((q - cap_b).len())
                };
                over(out, hold, cov(d - half));
            }
        });
        if let Some(mask) = f.render(&cb.secs.to_string(), Face::Mono, k) {
            let (x, y) = (ring.x - mask.w as f64 / 2.0, cy - mask.h as f64 / 2.0);
            c.text(&mask, x, y, mask.w as f64, 1.0, &|_| ink);
        }
        draw_text(&mut c, f, &cb.summary, Face::Label, k, cb.summary_x, cy, ink);
        draw_text(&mut c, f, &cb.in_text, Face::Callout, k, cb.in_x, cy, rgba(INK2, 1.0));
        let div = Rect {
            x: cb.divider_x,
            y: cy - 9.0 * k,
            w: 0.5 * k,
            h: 18.0 * k,
        };
        c.each(div.outset(1.0), |q, out| {
            over(out, rgba(0xFFFFFF, 0.16), cov(sd_round_rect(q, div, 0.0)))
        });
        let fill = if hover == Some(Button::Cancel) { 0.14 } else { 0.07 };
        let cr = cb.cancel;
        c.each(cr.outset(1.0), |q, out| {
            over(out, ink, fill * cov(sd_round_rect(q, cr, cr.h / 2.0)))
        });
        draw_text(&mut c, f, m.words.cancel, Face::Label, k, cr.x + 9.0 * k, cy, ink);
        let nr = cb.now;
        if hover == Some(Button::Now) {
            c.each(nr.outset(1.0), |q, out| {
                over(out, canopy, 0.14 * cov(sd_round_rect(q, nr, nr.h / 2.0)))
            });
        }
        draw_text(&mut c, f, m.words.now, Face::Label, k, nr.x + 9.0 * k, cy, canopy);
    }

    if let (Some(mm), Some(mb)) = (&m.menu, &l.menu) {
        let r = mb.rect;
        surface(&mut c, &|q| sd_round_rect(q, r, 10.0 * k), r, k, 1.0);
        let grey = rgba(INK2, 1.0);
        for (i, (item, row)) in mm.items.iter().zip(&mb.rows).enumerate() {
            if hover == Some(Button::Item(i)) {
                let hr = *row;
                c.each(hr.outset(1.0), |q, out| {
                    over(out, ink, 0.10 * cov(sd_round_rect(q, hr, 6.0 * k)))
                });
            }
            if item.line_above && i > 0 {
                let line = Rect {
                    x: row.x + 8.0 * k,
                    y: row.y - 0.25 * k,
                    w: row.w - 16.0 * k,
                    h: 0.5 * k,
                };
                c.each(line.outset(1.0), |q, out| {
                    over(out, rgba(0xFFFFFF, 0.16), cov(sd_round_rect(q, line, 0.0)))
                });
            }
            let cy = row.center().y;
            if item.checked {
                let o = P::new(row.x + 8.0 * k, cy - 6.0 * k);
                let (a, b, cc) = (
                    o + P::new(1.5, 6.5) * k,
                    o + P::new(4.5, 9.5) * k,
                    o + P::new(10.0, 3.0) * k,
                );
                c.each(Rect::around(o + P::new(6.0, 6.0) * k, 8.0 * k), |q, out| {
                    over(
                        out,
                        canopy,
                        cov(sd_segment(q, a, b).min(sd_segment(q, b, cc)) - 0.9 * k),
                    )
                });
            }
            let color = if item.enabled { ink } else { grey };
            let x = row.x + (8.0 + 18.0) * k;
            let text = ellipsize(f, &item.text, Face::Label, k, row.right() - 10.0 * k - x);
            draw_text(&mut c, f, &text, Face::Label, k, x, cy, color);
        }
    }
    c
}

/// The Drop alone, idle and without its glow, `size` pixels square, as
/// premultiplied BGRA: the tray icon.
pub fn icon(size: usize) -> Vec<u8> {
    let r = Rect {
        x: 0.0,
        y: 0.0,
        w: size as f64,
        h: size as f64,
    };
    let mut c = Canvas::new(r);
    // The Drop spans 3 to 25.4 in its box; fill the icon with it.
    let px = size as f64 / 23.4;
    let anchor = P::new((CENTER.x - 3.0 + 0.2) * px, (CENTER.y - 3.0 + 0.2) * px);
    let space = DropSpace {
        anchor,
        sin: 0.0,
        cos: 1.0,
        px,
    };
    draw_drop(
        &mut c,
        &space,
        State::Idle,
        State::Idle,
        1.0,
        0.0,
        0.0,
        None,
        true,
        false,
    );
    c.bgra()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text as boxes: each character a cell 0.55 em wide.
    struct Boxes;

    impl Fonts for Boxes {
        fn measure(&mut self, text: &str, face: Face, k: f64) -> f64 {
            text.chars().count() as f64 * face.points() * 0.55 * k
        }
        fn line_height(&mut self, face: Face, k: f64) -> f64 {
            (face.points() * 1.35 * k).ceil()
        }
        fn render(&mut self, text: &str, face: Face, k: f64) -> Option<Rc<Mask>> {
            let w = self.measure(text, face, k).ceil() as usize;
            let h = self.line_height(face, k) as usize;
            let cell = face.points() * 0.55 * k;
            let chars: Vec<char> = text.chars().collect();
            let mut cov = vec![0u8; w * h];
            for y in h / 4..h * 3 / 4 {
                for x in 0..w {
                    let i = (x as f64 / cell) as usize;
                    if chars.get(i).is_some_and(|c| !c.is_whitespace()) && (x as f64 % cell) < cell * 0.8 {
                        cov[y * w + x] = 255;
                    }
                }
            }
            Some(Rc::new(Mask { w, h, cov }))
        }
    }

    const SCREEN: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 1920.0,
        h: 1080.0,
    };

    /// Frames at 60 Hz from `from` to `to`; the time reached.
    fn run(m: &mut Model, pointer: P, from: f64, to: f64) -> f64 {
        let mut t = from;
        while t < to {
            t += 1.0 / 60.0;
            m.advance(pointer, t);
        }
        t
    }

    fn frame(m: &Model) -> (Layout, Canvas) {
        let l = layout(m, &mut Boxes, SCREEN);
        let c = paint(m, &l, &mut Boxes, None);
        (l, c)
    }

    #[test]
    fn a_flight_arcs_up_the_screen_and_lands_on_time() {
        let f = Flight::plan(P::new(100.0, 500.0), P::new(1000.0, 500.0), 10.0, 1.0);
        assert!((f.duration - 1.0).abs() < 1e-9);
        assert_eq!(f.pose(10.0).0, P::new(100.0, 500.0));
        assert_eq!(f.pose(11.0).0, P::new(1000.0, 500.0));
        let top = (0..=100).map(|i| f.point(i as f64 / 100.0).y).fold(f64::MAX, f64::min);
        assert!(top < 450.0, "arcs up: {top}");
        let (_, tilt, scale) = f.pose(10.5);
        assert!(tilt.abs() <= 40.0 && scale > 1.1);
        // Short hops take 0.55 s, long ones 1.2 s; distances count in points.
        assert_eq!(
            Flight::plan(P::new(0.0, 0.0), P::new(10.0, 0.0), 0.0, 1.0).duration,
            0.55
        );
        assert_eq!(
            Flight::plan(P::new(0.0, 0.0), P::new(5000.0, 0.0), 0.0, 1.0).duration,
            1.2
        );
        assert!((Flight::plan(P::new(0.0, 0.0), P::new(1800.0, 0.0), 0.0, 2.0).duration - 1.0).abs() < 1e-9);
        // Going down the screen it still never dips below its ends.
        let down = Flight::plan(P::new(500.0, 100.0), P::new(900.0, 900.0), 0.0, 1.0);
        assert!(down.control.y < 500.0, "{:?}", down.control);
        assert_eq!((Flight::ease(0.0), Flight::ease(1.0)), (0.0, 1.0));
        assert!((Flight::ease(0.5) - 0.5).abs() < 1e-9);
        // The trail follows behind, newest first, and goes on landing.
        let trail = f.trail(10.5);
        assert_eq!(trail.len(), 12);
        assert!(trail[0].size > trail[11].size && trail[0].alpha > trail[11].alpha);
        assert!(f.trail(11.0).is_empty());
    }

    #[test]
    fn the_drop_follows_the_pointer_on_a_spring() {
        let mut m = Model::new(P::new(100.0, 100.0), 1.5, 0.0, EN_WORDS);
        assert_eq!(m.pose.tip, P::new(136.0, 130.0));
        let pointer = P::new(800.0, 400.0);
        run(&mut m, pointer, 0.0, 0.1);
        assert!(
            m.pose.tip.x > 136.0 && m.pose.tip.x < 800.0,
            "on its way: {:?}",
            m.pose.tip
        );
        run(&mut m, pointer, 0.1, 3.0);
        assert!((m.pose.tip - P::new(836.0, 430.0)).len() < 0.5, "{:?}", m.pose.tip);
    }

    #[test]
    fn working_holds_still_and_a_flight_lands_with_its_token() {
        let mut m = Model::new(P::new(100.0, 100.0), 1.0, 0.0, EN_WORDS);
        m.set(State::Working, 0.0);
        let tip = m.pose.tip;
        run(&mut m, P::new(900.0, 900.0), 0.0, 1.0);
        assert_eq!(m.pose.tip, tip, "working: the Drop stays where it acts");
        m.fly(P::new(700.0, 300.0), Some(7), 1.0);
        let due = 1.0 + m.flight.unwrap().duration + 0.05;
        let mut t = 1.0;
        let mut landed = None;
        while t < 3.0 && landed.is_none() {
            t += 1.0 / 60.0;
            m.advance(P::new(900.0, 900.0), t);
            if m.take_out().contains(&Out::Landed(7)) {
                landed = Some(t);
            }
        }
        let landed = landed.expect("landed");
        assert!(landed >= due && landed < due + 0.02, "{landed} vs {due}");
        assert_eq!(m.pose.tip, P::new(700.0, 300.0));
        assert!(m.ripple.is_some() && !m.flying());
        // Without animations it jumps, and the action still waits a moment.
        m.reduce_motion = true;
        m.fly(P::new(10.0, 10.0), Some(8), t);
        assert_eq!(m.pose.tip, P::new(10.0, 10.0));
        m.advance(P::new(900.0, 900.0), t + 0.1);
        assert!(m.take_out().is_empty());
        m.advance(P::new(900.0, 900.0), t + 0.2);
        assert_eq!(m.take_out(), vec![Out::Landed(8)]);
    }

    #[test]
    fn a_confirmation_counts_down_holds_on_hover_and_times_out_as_no() {
        let mut m = Model::new(P::default(), 1.0, 0.0, EN_WORDS);
        m.request_confirm("c1", "Send the email", 3.0, 0.0);
        assert_eq!((m.state, m.label.as_str()), (State::Waiting, "Waiting for you"));
        run(&mut m, P::default(), 0.0, 1.0);
        m.hover_confirm(true, 1.0);
        run(&mut m, P::default(), 1.0, 5.0);
        assert!(m.confirm.is_some(), "the pointer on the pill holds the count");
        m.hover_confirm(false, 5.0);
        assert!((m.confirm.as_ref().unwrap().remaining(5.0) - 2.0).abs() < 1e-9);
        assert!(m.take_out().is_empty());
        run(&mut m, P::default(), 5.0, 7.5);
        assert_eq!(
            m.take_out(),
            vec![Out::Confirm {
                id: "c1".into(),
                approved: false
            }]
        );
        assert_eq!(m.state, State::Idle);
    }

    #[test]
    fn leaving_the_waiting_state_answers_no_and_now_answers_yes() {
        let mut m = Model::new(P::default(), 1.0, 0.0, EN_WORDS);
        m.request_confirm("a", "Delete the file", 10.0, 0.0);
        m.set(State::Thinking, 1.0);
        assert_eq!(
            m.take_out(),
            vec![Out::Confirm {
                id: "a".into(),
                approved: false
            }]
        );
        m.request_confirm("b", "Delete the file", 10.0, 2.0);
        m.answer_confirm(true, 2.5);
        assert_eq!(
            m.take_out(),
            vec![Out::Confirm {
                id: "b".into(),
                approved: true
            }]
        );
        assert_eq!((m.state, m.label.as_str()), (State::Working, "Working"));
        assert!(m.confirm.is_none());
    }

    #[test]
    fn errors_shake_and_errors_and_done_settle_back_to_idle() {
        let mut m = Model::new(P::default(), 1.0, 0.0, EN_WORDS);
        m.show_error("The brain stopped answering; try again in a moment, please", 0.0);
        assert_eq!(m.label.chars().count(), 40);
        run(&mut m, P::default(), 0.0, 0.1);
        assert!(m.pose.shake.abs() > 0.5);
        run(&mut m, P::default(), 0.1, 4.1);
        assert_eq!((m.state, m.label.as_str(), m.pose.shake), (State::Idle, "", 0.0));
        m.set(State::Done, 5.0);
        assert!(m.burst_start.is_some());
        run(&mut m, P::default(), 5.0, 9.1);
        assert_eq!(m.state, State::Idle);
        assert!(m.burst_start.is_none());
    }

    #[test]
    fn a_said_bubble_types_on_then_fades_and_a_transcript_stays() {
        let b = Bubble {
            text: "Opening the settings now".into(),
            style: Style::Say,
            start: 0.0,
            hold: 3.0,
        };
        assert_eq!(b.visible(0.0), 0);
        assert_eq!(b.visible(0.022 * 5.0 + 0.001), 5);
        assert_eq!(b.visible(1.0), 24);
        let fade = 24.0 * 0.022 + 3.0 + 0.3 * 4.0;
        assert_eq!(b.opacity(fade - 0.01), 1.0);
        assert!(b.opacity(fade + 0.2) < 0.6);
        assert!(!b.expired(fade + 0.39) && b.expired(fade + 0.41));
        assert!(b.moving(0.1) && !b.moving(1.0) && b.moving(fade + 0.1));
        let heard = Bubble {
            text: "open settings".into(),
            style: Style::Transcript,
            start: 0.0,
            hold: 0.0,
        };
        assert_eq!(
            (heard.visible(0.0), heard.opacity(100.0), heard.expired(100.0)),
            (13, 1.0, false)
        );
        let mut m = Model::new(P::default(), 1.0, 0.0, EN_WORDS);
        m.say("Hi", 0.0);
        run(&mut m, P::default(), 0.0, 10.0);
        assert!(m.bubble.is_none());
        m.say_for("Hold Ctrl+Space and speak", 0.0, 9.0);
        run(&mut m, P::default(), 0.0, 9.0);
        assert_eq!(
            m.bubble.as_ref().map(|b| b.opacity(9.0)),
            Some(1.0),
            "the hello stays longer"
        );
        // What the brain heard stays, whole, until the task is over.
        m.heard("open settings", 10.0);
        run(&mut m, P::default(), 10.0, 60.0);
        let b = m.bubble.clone().unwrap();
        assert_eq!((b.visible(60.0), b.opacity(60.0)), (13, 1.0));
        m.clear(Style::Say);
        assert!(m.bubble.is_some());
        m.clear(Style::Heard);
        assert!(m.bubble.is_none());
    }

    #[test]
    fn a_still_pointer_lets_the_drop_rest_at_the_bottom_of_a_breath_and_a_move_wakes_it() {
        let mut m = Model::new(P::default(), 1.0, 0.0, EN_WORDS);
        let t = run(&mut m, P::default(), 0.0, 29.0);
        assert!(!m.resting());
        let t = run(&mut m, P::default(), t, 29.0 + BREATH_PERIOD + 0.1);
        assert!(m.resting() && m.pose.breath == 0.0);
        let t = run(&mut m, P::default(), t, 300.0);
        assert!(m.resting() && m.pose.breath == 0.0, "still at rest");
        // A move wakes it without a jump, and it breathes again.
        let t = run(&mut m, P::new(40.0, 0.0), t, t + 0.05);
        assert!(!m.resting() && m.pose.breath < 0.01);
        run(&mut m, P::new(40.0, 0.0), t, t + BREATH_PERIOD / 2.0);
        assert!(m.pose.breath > 0.9);
        // Busy, it never rests.
        let mut m = Model::new(P::default(), 1.0, 0.0, EN_WORDS);
        m.set(State::Working, 0.0);
        run(&mut m, P::default(), 0.0, 60.0);
        assert!(!m.resting());
    }

    #[test]
    fn waiting_at_home_it_leaves_only_to_act_and_comes_back_when_the_request_is_over() {
        let all = Rect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let home = home_in(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1040.0,
            },
            all,
            1.5,
        );
        assert_eq!(
            home,
            P::new(1920.0 - 79.5, 1040.0 - 79.5),
            "the body 40 points in from the corner"
        );
        // The clock is at the taskbar's far end, wherever the taskbar is.
        let top = home_in(
            Rect {
                x: 0.0,
                y: 40.0,
                w: 1920.0,
                h: 1040.0,
            },
            all,
            1.5,
        );
        assert_eq!(top, P::new(1920.0 - 79.5, 40.0 + 40.5));
        let left = home_in(
            Rect {
                x: 60.0,
                y: 0.0,
                w: 1860.0,
                h: 1080.0,
            },
            all,
            1.5,
        );
        assert_eq!(left, P::new(60.0 + 40.5, 1080.0 - 79.5));
        let right = home_in(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 1860.0,
                h: 1080.0,
            },
            all,
            1.5,
        );
        assert_eq!(right, P::new(1860.0 - 79.5, 1080.0 - 79.5));
        let mut m = Model::new(P::new(300.0, 300.0), 1.5, 0.0, EN_WORDS);
        m.set_home(home);
        assert_eq!(m.pose.tip, home, "put there at once");
        // The pointer goes all over the screen: the Drop stays.
        let mut t = 0.0;
        for p in [P::new(100.0, 100.0), P::new(900.0, 500.0), P::new(1500.0, 50.0)] {
            t = run(&mut m, p, t, t + 1.0);
            assert_eq!(m.pose.tip, home);
        }
        // A request: it listens and thinks at home.
        let pointer = P::new(10.0, 10.0);
        m.set(State::Listening, t);
        t = run(&mut m, pointer, t, t + 1.0);
        m.set(State::Thinking, t);
        t = run(&mut m, pointer, t, t + 1.0);
        assert_eq!(m.pose.tip, home);
        // It flies where the agent acts, and waits there between steps.
        let spot = P::new(400.0, 300.0);
        m.set(State::Working, t);
        m.fly(spot, Some(7), t);
        t = run(&mut m, pointer, t, t + 1.5);
        assert_eq!(m.pose.tip, spot);
        assert_eq!(m.take_out(), vec![Out::Landed(7)]);
        m.set(State::Thinking, t);
        t = run(&mut m, pointer, t, t + 2.0);
        assert_eq!(m.pose.tip, spot, "between steps it stays where it acted");
        // Over: home again, on the spring.
        m.set(State::Done, t);
        t = run(&mut m, pointer, t, t + 3.0);
        assert!((m.pose.tip - home).len() < 0.5, "{:?}", m.pose.tip);
        // Then it rests, and the pointer moving does not wake it.
        t = run(&mut m, pointer, t, t + REST_AFTER + BREATH_PERIOD + 5.0);
        assert!(m.state == State::Idle && m.resting());
        for i in 0..120 {
            t += 1.0 / 60.0;
            m.advance(P::new(i as f64 * 10.0, 500.0), t);
        }
        assert!(m.resting(), "the pointer does not wake it");
        m.set(State::Listening, t);
        assert!(!m.resting(), "a request does");
        // Talking again while it waits where it acted starts a new request:
        // home first.
        m.set(State::Working, t);
        m.fly(spot, None, t);
        t = run(&mut m, pointer, t, t + 1.5);
        assert_eq!(m.pose.tip, spot);
        m.set(State::Listening, t);
        t = run(&mut m, pointer, t, t + 3.0);
        assert!((m.pose.tip - home).len() < 0.5, "{:?}", m.pose.tip);
        // A new home (the taskbar moved) is reached on the spring.
        m.set(State::Idle, t);
        m.set_home(top);
        assert!((m.pose.tip - home).len() < 0.5, "no jump");
        run(&mut m, pointer, t, t + 3.0);
        assert!((m.pose.tip - top).len() < 0.5, "{:?}", m.pose.tip);
    }

    #[test]
    fn breathing_waits_two_seconds_and_the_mic_rises_fast_and_falls_slowly() {
        let mut m = Model::new(P::default(), 1.0, 0.0, EN_WORDS);
        run(&mut m, P::default(), 0.0, 1.9);
        assert_eq!(m.pose.breath, 0.0);
        run(&mut m, P::default(), 1.9, 3.8);
        assert!(m.pose.breath > 0.5);
        m.set_mic(1.0);
        run(&mut m, P::default(), 3.8, 3.9);
        assert!(m.mic > 0.85, "{}", m.mic);
        m.set_mic(0.0);
        run(&mut m, P::default(), 3.9, 4.0);
        assert!(m.mic > 0.4 && m.mic < 0.7, "{}", m.mic);
    }

    #[test]
    fn the_drop_is_drawn_from_its_tip() {
        let mut m = Model::new(P::new(500.0, 500.0), 2.0, 0.0, EN_WORDS);
        m.advance(P::new(500.0, 500.0), 0.0);
        let tip = m.pose.tip;
        assert_eq!(tip, P::new(548.0, 540.0));
        let (_, c) = frame(&m);
        let at = |dx: f64, dy: f64| c.at((tip.x + dx) as i32, (tip.y + dy) as i32);
        let body = at(26.0, 26.0);
        assert!(body[3] > 0.99, "an opaque body 13 points in: {body:?}");
        assert!(body[0] > body[1] && body[1] > body[2], "orange: {body:?}");
        assert!(at(2.0, 2.0)[3] > 0.5, "the tip");
        assert!(at(-20.0, -20.0)[3] < 0.05, "nothing up and left of the tip");
        assert!(at(86.0, -34.0)[3] < 0.02, "nothing far right");
    }

    #[test]
    fn each_state_has_its_colour() {
        let sample = |s: State| {
            let mut m = Model::new(P::new(300.0, 300.0), 1.0, 0.0, EN_WORDS);
            m.set(s, 0.0);
            m.advance(P::new(300.0, 300.0), 1.0);
            let tip = m.pose.tip;
            let (_, c) = frame(&m);
            c.at((tip.x + 13.0) as i32, (tip.y + 18.0) as i32)
        };
        let idle = sample(State::Idle);
        let waiting = sample(State::Waiting);
        let error = sample(State::Error);
        assert!(waiting[1] > idle[1] + 0.15, "amber: {waiting:?} vs {idle:?}");
        assert!(error[2] > idle[2] + 0.1, "pink: {error:?} vs {idle:?}");
        assert!(sample(State::Done)[3] > 0.99);
    }

    #[test]
    fn the_pill_names_the_state_under_the_drop_with_a_stop_button_while_working() {
        let mut m = Model::new(P::new(600.0, 300.0), 1.0, 0.0, EN_WORDS);
        m.set(State::Thinking, 0.0);
        m.advance(P::new(600.0, 300.0), 0.0);
        let (l, c) = frame(&m);
        let panel = l.panel().expect("a pill");
        assert!((panel.center().x - l.center.x).abs() < 1.0);
        assert!(panel.y > l.center.y + 20.0);
        let (b, stop) = l.buttons[0];
        assert_eq!(b, Button::Stop);
        assert!(panel.contains(stop.center()) && stop.center().x > panel.center().x);
        assert_eq!(l.button_at(stop.center()), Some(Button::Stop));
        assert!(
            c.at(panel.x as i32 + 4, panel.center().y as i32)[3] > 0.8,
            "the pill is drawn"
        );
        assert!(l.bounds.x <= panel.x && l.bounds.right() >= panel.right());
        m.set(State::Done, 1.0);
        let l = layout(&m, &mut Boxes, SCREEN);
        assert!(l.panel().is_some() && l.buttons.is_empty(), "done has nothing to stop");
        assert!(l.panel().unwrap().w < panel.w);
        m.set(State::Idle, 1.0);
        assert!(layout(&m, &mut Boxes, SCREEN).panel().is_none(), "idle has no pill");
        // Near the bottom of the screen the pill goes above the Drop.
        let mut m = Model::new(P::new(600.0, 1050.0), 1.0, 0.0, EN_WORDS);
        m.set(State::Thinking, 0.0);
        m.advance(P::new(600.0, 1050.0), 0.0);
        let l = layout(&m, &mut Boxes, SCREEN);
        assert!(l.panel().unwrap().bottom() < l.center.y);
    }

    #[test]
    fn the_bubble_sits_beside_the_drop_and_flips_at_the_right_edge() {
        let mut m = Model::new(P::new(400.0, 400.0), 1.0, 0.0, EN_WORDS);
        m.say("I'll open the Settings app and look for Bluetooth", 0.0);
        m.advance(P::new(400.0, 400.0), 0.1);
        let l = layout(&m, &mut Boxes, SCREEN);
        let b = l.bubble.as_ref().unwrap();
        assert!(b.tail_left && b.body.x > l.center.x);
        assert!(b.lines.len() >= 2, "wrapped: {:?}", b.lines);
        assert!(b.body.w <= 248.0);
        let mut m = Model::new(P::new(1800.0, 400.0), 1.0, 0.0, EN_WORDS);
        m.say("Done", 0.0);
        m.advance(P::new(1800.0, 400.0), 0.1);
        let l = layout(&m, &mut Boxes, SCREEN);
        let b = l.bubble.as_ref().unwrap();
        assert!(!b.tail_left && b.body.right() < l.center.x);
        // An answer wraps to six lines at most, what was heard to four.
        let long = "word ".repeat(200);
        assert_eq!(wrap(&mut Boxes, &long, Face::Bubble, 1.0, 216.0, 4).len(), 4);
        let mut m = Model::new(P::new(400.0, 400.0), 1.0, 0.0, EN_WORDS);
        let lines = |m: &Model| layout(m, &mut Boxes, SCREEN).bubble.map(|b| b.lines.len());
        m.say(&long, 0.0);
        m.advance(P::new(400.0, 400.0), 2.0);
        assert_eq!(lines(&m), Some(SAY_LINES));
        m.heard(&long, 3.0);
        m.advance(P::new(400.0, 400.0), 3.1);
        assert_eq!(lines(&m), Some(HEARD_LINES));
    }

    #[test]
    fn a_confirmation_replaces_the_pill_with_cancel_and_now() {
        let mut m = Model::new(P::new(600.0, 300.0), 1.25, 0.0, EN_WORDS);
        m.request_confirm("c", "Send the message to Ana", 10.0, 0.0);
        m.advance(P::new(600.0, 300.0), 0.5);
        let (l, c) = frame(&m);
        let kinds: Vec<Button> = l.buttons.iter().map(|(b, _)| *b).collect();
        assert_eq!(kinds, vec![Button::Cancel, Button::Now]);
        let (cancel, now) = (l.buttons[0].1, l.buttons[1].1);
        assert!(cancel.right() <= now.x);
        assert_eq!(l.confirm.as_ref().unwrap().secs, 10);
        assert!(c.at(now.center().x as i32, now.center().y as i32)[3] > 0.8);
        // A long summary is cut to fit.
        m.request_confirm("d", &"very long summary ".repeat(30), 10.0, 1.0);
        let l = layout(&m, &mut Boxes, SCREEN);
        assert!(l.confirm.as_ref().unwrap().summary.ends_with('…'));
    }

    #[test]
    fn a_menu_opens_beside_the_drop_inside_the_screen_and_only_its_items_take_clicks() {
        let mut m = Model::new(P::new(600.0, 300.0), 1.25, 0.0, EN_WORDS);
        m.set_home(P::new(1860.0, 1020.0)); // the bottom-right corner
        m.menu = Some(Menu {
            items: vec![
                MenuItem::hint("Hold Ctrl+Space and speak"),
                MenuItem::new("Drive").checked(true).line_above(),
                MenuItem::new("Show only"),
                MenuItem::new("Quit").line_above(),
            ],
        });
        m.advance(P::new(600.0, 300.0), 0.5);
        let (l, c) = frame(&m);
        let menu = l.menu().expect("a menu");
        assert!(menu.right() <= l.center.x, "beside the Drop, on the side with room");
        assert!(menu.x >= SCREEN.x && menu.bottom() <= SCREEN.bottom() && menu.y >= SCREEN.y);
        // The hint takes no click; each other item does, in order.
        let items: Vec<Button> = l.buttons.iter().map(|(b, _)| *b).collect();
        assert_eq!(items, vec![Button::Item(1), Button::Item(2), Button::Item(3)]);
        let rows: Vec<Rect> = l.buttons.iter().map(|(_, r)| *r).collect();
        assert!(rows.windows(2).all(|w| w[0].bottom() <= w[1].y + 0.01));
        assert_eq!(l.button_at(rows[1].center()), Some(Button::Item(2)));
        // Drawn: the glass under the rows, and nothing past the menu's shadow.
        let q = rows[0].center();
        assert!(c.at(q.x as i32, q.y as i32)[3] > 0.8);
        assert!(l.bounds.x <= menu.x && l.bounds.right() >= menu.right());
        // Hovering an item lightens its row.
        let plain = c.at(q.x as i32 + 30, q.y as i32);
        let lit = paint(&m, &l, &mut Boxes, Some(Button::Item(1))).at(q.x as i32 + 30, q.y as i32);
        assert!(lit[0] > plain[0], "{lit:?} {plain:?}");
        // At the left edge it opens on the Drop's right.
        let mut m = Model::new(P::new(30.0, 500.0), 1.0, 0.0, EN_WORDS);
        m.menu = Some(Menu {
            items: vec![MenuItem::new("Settings…")],
        });
        m.advance(P::new(30.0, 500.0), 0.1);
        let l = layout(&m, &mut Boxes, SCREEN);
        assert!(l.menu().unwrap().x >= l.center.x);
    }

    #[test]
    fn an_open_menu_hides_the_bubble_the_pill_and_the_confirmation_until_it_closes() {
        let mut m = Model::new(P::new(1860.0, 1020.0), 1.0, 0.0, EN_WORDS);
        m.set_home(P::new(1860.0, 1020.0));
        m.set_with(State::Thinking, "Thinking".into(), 0.0);
        m.say_for("Hold Ctrl+Space and speak", 0.0, 9.0);
        m.request_confirm("d", "Send the message", 10.0, 0.0);
        m.advance(P::new(1860.0, 1020.0), 0.5);
        let before = layout(&m, &mut Boxes, SCREEN);
        assert!(before.bubble.is_some() && before.confirm.is_some());
        m.menu = Some(Menu {
            items: vec![MenuItem::new("Stop"), MenuItem::new("Quit").line_above()],
        });
        let open = layout(&m, &mut Boxes, SCREEN);
        assert!(open.bubble.is_none() && open.confirm.is_none() && open.pill.is_none());
        let kinds: Vec<Button> = open.buttons.iter().map(|(b, _)| *b).collect();
        assert_eq!(
            kinds,
            vec![Button::Item(0), Button::Item(1)],
            "only the menu takes clicks"
        );
        m.menu = None;
        let closed = layout(&m, &mut Boxes, SCREEN);
        assert!(
            closed.bubble.is_some() && closed.confirm.is_some(),
            "back once it closes"
        );
        m.answer_confirm(true, 0.6);
        assert!(layout(&m, &mut Boxes, SCREEN).pill.is_some());
    }

    #[test]
    fn pixels_are_premultiplied_bgra() {
        let mut c = Canvas::new(Rect {
            x: 10.0,
            y: 20.0,
            w: 2.0,
            h: 1.0,
        });
        over(&mut c.px[0], rgba(0xFF8000, 1.0), 0.5);
        assert_eq!(&c.bgra()[..4], &[0, 64, 128, 128]);
        assert_eq!(c.at(10, 20)[3], 0.5);
        assert_eq!(c.at(9, 20), [0.0; 4]);
    }

    #[test]
    fn the_icon_is_the_drop() {
        let n = 32;
        let px = icon(n);
        assert_eq!(px.len(), n * n * 4);
        let a = |x: usize, y: usize| px[(y * n + x) * 4 + 3];
        assert!(a(19, 19) > 250, "the body");
        assert!(a(1, 1) > 0, "the tip reaches the corner");
        assert_eq!((a(31, 0), a(0, 31)), (0, 0));
    }

    /// Pictures of every state for a person to look at:
    /// `FREEFALL_DROP_DUMP=dir cargo test dump -- --ignored`.
    #[test]
    #[ignore]
    fn dump() {
        let Some(dir) = std::env::var_os("FREEFALL_DROP_DUMP") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let k = 2.0;
        let mut shots: Vec<(String, Model)> = Vec::new();
        for (i, s) in [
            State::Idle,
            State::Listening,
            State::Thinking,
            State::Working,
            State::Waiting,
            State::Error,
            State::Done,
        ]
        .into_iter()
        .enumerate()
        {
            let mut m = Model::new(P::new(60.0, 40.0), k, 0.0, EN_WORDS);
            m.set(s, 0.0);
            m.set_mic(0.6);
            let t = run(&mut m, P::new(60.0, 40.0), 0.0, 0.4 + i as f64 * 0.01);
            if s == State::Done {
                m.set(s, t - 0.15);
            }
            shots.push((format!("{i}-{s:?}"), m));
        }
        let mut m = Model::new(P::new(60.0, 40.0), k, 0.0, EN_WORDS);
        m.request_confirm("c", "Send the message", 8.0, 0.0);
        run(&mut m, P::new(60.0, 40.0), 0.0, 2.3);
        shots.push(("8-confirm".into(), m));
        let mut m = Model::new(P::new(60.0, 40.0), k, 0.0, EN_WORDS);
        m.say("I'll open Settings and turn on Bluetooth for you.", 0.0);
        run(&mut m, P::new(60.0, 40.0), 0.0, 1.5);
        shots.push(("9-say".into(), m));
        let mut m = Model::new(P::new(60.0, 40.0), k, 0.0, EN_WORDS);
        m.set(State::Working, 0.0);
        m.fly(P::new(700.0, 300.0), None, 0.0);
        run(&mut m, P::new(60.0, 40.0), 0.0, 0.45);
        shots.push(("10-flight".into(), m));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, m) in shots {
            let screen = Rect {
                x: 0.0,
                y: 0.0,
                w: 1400.0,
                h: 900.0,
            };
            let l = layout(&m, &mut Boxes, screen);
            let c = paint(&m, &l, &mut Boxes, None);
            // Over a mid grey, as a PPM.
            let mut out = format!("P6 {} {} 255\n", c.w, c.h).into_bytes();
            for p in &c.px {
                for ch in 0..3 {
                    out.push(((p[ch] + 0.35 * (1.0 - p[3])) * 255.0).round().clamp(0.0, 255.0) as u8);
                }
            }
            std::fs::write(dir.join(format!("{name}.ppm")), out).unwrap();
        }
    }
}
