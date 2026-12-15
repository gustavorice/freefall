//! AT-SPI over D-Bus: the bound target's accessibility tree, acting on its
//! elements, and background-mode pixel lines through the same elements.
//!
//! Only the application whose bus connection belongs to the target process
//! is read (the bus daemon gives the connection's pid, pinned with the /proc
//! start time), and only objects on that connection: an object another
//! process embeds is skipped. Password fields are listed as secure, so the
//! element table never shows them, and nothing under them is read.
//!
//! Background mode moves neither the pointer nor the keyboard focus. AT-SPI
//! GrabFocus would raise the target's window (GTK presents it) and take the
//! user's keystrokes, so `focus #N`, or a click on a text field, marks the
//! field that `type` and `press return` then act on:
//! - a click: the deepest element of the target at that point
//!   (Component.GetAccessibleAtPoint), or one of its nearest ancestors: a
//!   text field is marked, anything else pressed (Action);
//! - `type`: EditableText.InsertText at the field's caret, checked by reading
//!   the text back, else SetTextContents with the text appended. Never into
//!   a password field;
//! - `press return`: the field's activate action;
//! - `move` does nothing. Other keys, scrolling, drags, double and right
//!   clicks are refused: they would need real input events.

use freefall_client_core::lines::Button;
use freefall_client_core::plan::PlannedEvent;

/// What a background-mode pixel line does through accessibility.
#[derive(Debug, Clone, PartialEq)]
pub enum Gesture {
    Move,
    Click { x: f64, y: f64 },
    Type(String),
    Confirm,
}

/// The gesture planned events make, or why accessibility cannot do it.
pub fn gesture(events: &[PlannedEvent]) -> Result<Gesture, String> {
    use PlannedEvent::*;
    match events {
        [MouseMove { .. }] => Ok(Gesture::Move),
        [MouseMove { x, y }, MouseDown { button: Button::Left }, MouseUp { button: Button::Left }] => {
            Ok(Gesture::Click { x: *x, y: *y })
        }
        [Unicode { text }] => Ok(Gesture::Type(text.clone())),
        [KeyDown { key: a }, KeyUp { key: b }] if a == b && matches!(a.as_str(), "return" | "enter") => Ok(Gesture::Confirm),
        _ => {
            let what: Vec<String> = events.iter().map(ToString::to_string).collect();
            Err(format!(
                "bad_command: background mode on Linux acts through accessibility: element lines, single left clicks, \
                 type and press return only (not {})",
                what.join(", ")
            ))
        }
    }
}

/// Action names that press an element.
const PRESS: [&str; 8] = ["click", "press", "activate", "jump", "toggle", "open", "switch", "select"];

/// The element's first action that presses it.
pub fn press_action(names: &[String]) -> Option<usize> {
    names.iter().position(|n| PRESS.contains(&n.to_ascii_lowercase().as_str()))
}

/// The action Return does on a field: activate, else a press.
pub fn confirm_action(names: &[String]) -> Option<usize> {
    names.iter().position(|n| n.eq_ignore_ascii_case("activate")).or_else(|| press_action(names))
}

/// InsertText's length argument: UTF-16 units for Qt, bytes for the ATK
/// bridge (GTK, Chromium, Firefox, LibreOffice).
pub fn insert_length(toolkit: &str, text: &str) -> i32 {
    let n = if toolkit.to_ascii_lowercase().starts_with("qt") { text.encode_utf16().count() } else { text.len() };
    n.min(i32::MAX as usize) as i32
}

/// A screen rectangle (Component.GetExtents) in pixels of the frame that
/// shows `region` (global points) at `frame` size. An empty one maps outside
/// the frame, so it is never listed.
pub fn to_frame(e: [i32; 4], region: [f64; 4], frame: [u32; 2]) -> [i64; 4] {
    if e[2] <= 0 || e[3] <= 0 || region[2] <= 0.0 || region[3] <= 0.0 {
        return [-1, -1, 0, 0];
    }
    let (sx, sy) = (frame[0] as f64 / region[2], frame[1] as f64 / region[3]);
    let px = |v: f64, o: f64, s: f64| ((v - o) * s).round() as i64;
    let (x0, y0) = (px(e[0] as f64, region[0], sx), px(e[1] as f64, region[1], sy));
    let (x1, y1) = (px(e[0] as f64 + e[2] as f64, region[0], sx), px(e[1] as f64 + e[3] as f64, region[1], sy));
    [x0, y0, x1 - x0, y1 - y0]
}

#[cfg(target_os = "linux")]
pub use backend::{Atspi, AtspiAx, AtspiInput, bus_address};

#[cfg(target_os = "linux")]
mod backend {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use freefall_client_core::backend::{Accessibility, AxAction, Input};
    use freefall_client_core::plan::PlannedEvent;
    use freefall_client_core::privacy::{AxNode, ProcessProbe, TargetBinding};
    use freefall_client_core::protocol::{AxElement, Mode};

    use super::*;
    use crate::atspi::{self, Accessible};
    use crate::dbus::{Arg, Call, Connection, Value};
    use crate::proc::ProcProbe;

    const ROOT: &str = "/org/a11y/atspi/accessible/root";
    const NULL: &str = "/org/a11y/atspi/null";
    const REGISTRY: &str = "org.a11y.atspi.Registry";
    const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
    const APPLICATION: &str = "org.a11y.atspi.Application";
    const COMPONENT: &str = "org.a11y.atspi.Component";
    const TEXT: &str = "org.a11y.atspi.Text";
    const EDITABLE: &str = "org.a11y.atspi.EditableText";
    const ACTION: &str = "org.a11y.atspi.Action";
    const PROPS: &str = "org.freedesktop.DBus.Properties";
    const DBUS: &str = "org.freedesktop.DBus";

    /// Elements read per tree at most, and how deep.
    const MAX_NODES: usize = 4000;
    const MAX_DEPTH: usize = 48;
    /// Elements whose calls go out together.
    const BATCH: usize = 512;
    /// How long one tree may take to read, and one call.
    const WALK_TIME: Duration = Duration::from_secs(3);
    const CALL_TIME: Duration = Duration::from_secs(2);
    /// Characters of a field's text listed as its value.
    const MAX_VALUE: i32 = 2000;
    /// Fields longer than this are not typed into: the text is read back to check.
    const MAX_FIELD: i32 = 1 << 20;
    /// How often a target that is not on the bus is looked up again.
    const LOOKUP_EVERY: Duration = Duration::from_secs(1);
    /// Ancestors of a clicked element tried for a field or a press.
    const CLICK_UP: usize = 4;
    const MAX_HIT_DEPTH: usize = 64;

    // AtspiStateType bit numbers.
    const ACTIVE: u32 = 1;
    const DEFUNCT: u32 = 6;
    const ENABLED: u32 = 8;
    const FOCUSED: u32 = 12;
    const SENSITIVE: u32 = 24;
    const SHOWING: u32 = 25;

    const GET_NAME: [Arg<'static>; 2] = [Arg::Str(ACCESSIBLE), Arg::Str("Name")];
    const GET_DESCRIPTION: [Arg<'static>; 2] = [Arg::Str(ACCESSIBLE), Arg::Str("Description")];
    const GET_ID: [Arg<'static>; 2] = [Arg::Str(ACCESSIBLE), Arg::Str("AccessibleId")];
    const GET_COUNT: [Arg<'static>; 2] = [Arg::Str(TEXT), Arg::Str("CharacterCount")];
    const GET_CARET: [Arg<'static>; 2] = [Arg::Str(TEXT), Arg::Str("CaretOffset")];
    const GET_TOOLKIT: [Arg<'static>; 2] = [Arg::Str(APPLICATION), Arg::Str("ToolkitName")];
    const SCREEN: [Arg<'static>; 1] = [Arg::U32(0)];
    /// Calls per element in a tree walk, in this order.
    const PER_NODE: usize = 7;

    fn has(states: u64, bit: u32) -> bool {
        states & (1u64 << bit) != 0
    }

    /// An accessible object: its owner's bus name and its path.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ObjRef {
        bus: String,
        path: String,
    }

    impl ObjRef {
        fn call<'a>(&'a self, iface: &'a str, member: &'a str, args: &'a [Arg<'a>]) -> Call<'a> {
            Call { dest: &self.bus, path: &self.path, iface, member, args }
        }
    }

    /// An `(so)` reference.
    fn obj_ref(v: &Value) -> Option<ObjRef> {
        let f = v.items()?;
        Some(ObjRef { bus: f.first()?.str()?.to_string(), path: f.get(1)?.str()?.to_string() })
    }

    /// The references of an `a(so)` on bus `bus` (another process's objects are skipped).
    fn refs(v: Option<&Value>, bus: &str) -> Vec<ObjRef> {
        v.and_then(Value::items)
            .unwrap_or_default()
            .iter()
            .filter_map(obj_ref)
            .filter(|o| o.bus == bus && o.path != NULL)
            .collect()
    }

    fn first(r: &Result<Vec<Value>, String>) -> Option<&Value> {
        r.as_ref().ok().and_then(|v| v.first())
    }

    fn text_of(r: &Result<Vec<Value>, String>) -> String {
        first(r).and_then(Value::str).unwrap_or_default().to_string()
    }

    #[derive(Debug, Clone)]
    struct App {
        binding: TargetBinding,
        bus: String,
        toolkit: String,
    }

    /// An element as listed: role, title, label, placeholder, id, rect.
    type Key = (String, Option<String>, Option<String>, Option<String>, Option<String>, [i64; 4]);

    fn key_of_node(n: &AxNode) -> Key {
        (n.role.clone(), n.title.clone(), n.label.clone(), n.placeholder.clone(), n.id.clone(), n.rect)
    }

    fn key_of_element(e: &AxElement) -> Key {
        (e.role.clone(), e.title.clone(), e.label.clone(), e.placeholder.clone(), e.id.clone(), [e.x, e.y, e.w, e.h])
    }

    struct Raw {
        obj: ObjRef,
        role: String,
        name: String,
        description: String,
        id: String,
        states: u64,
        extents: Option<[i32; 4]>,
        text: Option<String>,
        kids: Vec<usize>,
    }

    /// The accessibility bus: `$AT_SPI_BUS_ADDRESS`, the X root window's
    /// `AT_SPI_BUS` (given), else what org.a11y.Bus on the session bus says.
    pub fn bus_address(root_property: Option<String>) -> Result<String, String> {
        if let Ok(a) = std::env::var("AT_SPI_BUS_ADDRESS")
            && !a.is_empty()
        {
            return Ok(a);
        }
        if let Some(a) = root_property.filter(|a| !a.is_empty()) {
            return Ok(a);
        }
        let mut session = Connection::session()?;
        let call = Call { dest: "org.a11y.Bus", path: "/org/a11y/bus", iface: "org.a11y.Bus", member: "GetAddress", args: &[] };
        let reply = session.call(&call, Duration::from_secs(5)).map_err(|e| format!("no accessibility bus ({e})"))?;
        reply.first().and_then(Value::str).filter(|a| !a.is_empty()).map(str::to_string).ok_or("no accessibility bus".into())
    }

    /// The target's accessible tree and actions, over one bus connection.
    pub struct Atspi {
        address: Option<String>,
        conn: Option<Connection>,
        app: Option<App>,
        looked_up: Option<Instant>,
        /// Elements of the last tree, to act on.
        last: Vec<(Key, ObjRef)>,
        /// The field the app itself has focused, in the last tree.
        app_focus: Option<ObjRef>,
        /// The element `focus #N` or a click marked for `type` and Return.
        marked: Option<ObjRef>,
        warned: Option<String>,
    }

    impl Atspi {
        /// `address`: the accessibility bus, None when there is none (no
        /// elements then, and nothing acts).
        pub fn new(address: Option<String>) -> Atspi {
            Atspi { address, conn: None, app: None, looked_up: None, last: Vec::new(), app_focus: None, marked: None, warned: None }
        }

        fn conn(&mut self) -> Result<&mut Connection, String> {
            if self.conn.as_ref().is_some_and(Connection::broken) {
                self.conn = None;
                self.app = None;
            }
            if self.conn.is_none() {
                let address = self.address.as_deref().ok_or("no accessibility bus")?;
                self.conn = Some(Connection::open(address)?);
            }
            Ok(self.conn.as_mut().expect("connected above"))
        }

        /// Send every call, then collect every reply (an error reply, or none
        /// by `deadline`, is an Err in its place).
        fn batch(&mut self, calls: &[Call], deadline: Instant) -> Result<Vec<Result<Vec<Value>, String>>, String> {
            let c = self.conn()?;
            let serials = calls.iter().map(|call| c.send(call)).collect::<Result<Vec<_>, _>>()?;
            let out: Vec<_> = serials.into_iter().map(|s| c.reply(s, deadline).and_then(|m| m.result())).collect();
            if c.broken() {
                return Err("the accessibility bus connection failed".into());
            }
            Ok(out)
        }

        fn call(&mut self, call: Call) -> Result<Vec<Value>, String> {
            self.batch(&[call], Instant::now() + CALL_TIME)?.remove(0)
        }

        fn first_of(&mut self, call: Call) -> Result<Value, String> {
            let what = format!("{}.{}", call.iface, call.member);
            self.call(call)?.into_iter().next().ok_or(format!("AT-SPI: {what} returned nothing"))
        }

        /// The target's application on the bus, if it is there.
        fn app(&mut self, target: TargetBinding) -> Result<Option<App>, String> {
            if let Some(a) = &self.app
                && a.binding == target
            {
                return Ok(Some(a.clone()));
            }
            if self.looked_up.is_some_and(|t| t.elapsed() < LOOKUP_EVERY) {
                return Ok(None);
            }
            self.looked_up = Some(Instant::now());
            self.app = None;
            let root = ObjRef { bus: REGISTRY.into(), path: ROOT.into() };
            let apps = self.call(root.call(ACCESSIBLE, "GetChildren", &[]))?;
            let buses: Vec<String> =
                apps.first().and_then(Value::items).unwrap_or_default().iter().filter_map(|a| Some(obj_ref(a)?.bus)).collect();
            let args: Vec<[Arg; 1]> = buses.iter().map(|b| [Arg::Str(b)]).collect();
            let calls: Vec<Call> = args
                .iter()
                .map(|a| Call { dest: DBUS, path: "/org/freedesktop/DBus", iface: DBUS, member: "GetConnectionUnixProcessID", args: a })
                .collect();
            let pids = self.batch(&calls, Instant::now() + CALL_TIME)?;
            for (bus, pid) in buses.iter().zip(&pids) {
                let Some(pid) = first(pid).and_then(Value::u32) else { continue };
                if pid != target.pid || ProcProbe.start_time(pid) != Some(target.start_time) {
                    continue;
                }
                let root = ObjRef { bus: bus.clone(), path: ROOT.into() };
                let toolkit = self.first_of(root.call(PROPS, "Get", &GET_TOOLKIT)).ok();
                let toolkit = toolkit.as_ref().and_then(Value::str).unwrap_or_default().to_string();
                let app = App { binding: target, bus: bus.clone(), toolkit };
                self.app = Some(app.clone());
                return Ok(Some(app));
            }
            Ok(None)
        }

        /// Read the target's showing elements, breadth first, each level's
        /// calls pipelined.
        fn walk(&mut self, app: &App) -> Result<(Vec<Raw>, Vec<usize>), String> {
            let deadline = Instant::now() + WALK_TIME;
            let root = ObjRef { bus: app.bus.clone(), path: ROOT.into() };
            let windows = self.call(root.call(ACCESSIBLE, "GetChildren", &[]))?;
            let mut level: Vec<(ObjRef, Option<usize>)> = refs(windows.first(), &app.bus).into_iter().map(|o| (o, None)).collect();
            let (mut raws, mut roots): (Vec<Raw>, Vec<usize>) = (Vec::new(), Vec::new());
            let mut depth = 0;
            while !level.is_empty() && depth < MAX_DEPTH && Instant::now() < deadline {
                depth += 1;
                level.truncate(MAX_NODES.saturating_sub(raws.len()));
                let mut next = Vec::new();
                for chunk in level.chunks(BATCH) {
                    let calls: Vec<Call> = chunk
                        .iter()
                        .flat_map(|(o, _)| {
                            [
                                o.call(ACCESSIBLE, "GetRoleName", &[]),
                                o.call(ACCESSIBLE, "GetState", &[]),
                                o.call(PROPS, "Get", &GET_NAME),
                                o.call(PROPS, "Get", &GET_DESCRIPTION),
                                o.call(PROPS, "Get", &GET_ID),
                                o.call(ACCESSIBLE, "GetChildren", &[]),
                                o.call(COMPONENT, "GetExtents", &SCREEN),
                            ]
                        })
                        .collect();
                    let replies = self.batch(&calls, deadline)?;
                    for ((obj, parent), r) in chunk.iter().zip(replies.chunks(PER_NODE)) {
                        let states = first(&r[1]).and_then(Value::items).map(|w| {
                            let word = |i: usize| w.get(i).and_then(Value::u32).unwrap_or(0) as u64;
                            word(0) | word(1) << 32
                        });
                        // Gone, or not on screen: neither it nor anything under it.
                        let Some(states) = states.filter(|s| has(*s, SHOWING) && !has(*s, DEFUNCT)) else { continue };
                        let role = text_of(&r[0]);
                        let secure = atspi::role(&role).1;
                        let extents = first(&r[6]).and_then(Value::items).and_then(|f| {
                            Some([f.first()?.i32()?, f.get(1)?.i32()?, f.get(2)?.i32()?, f.get(3)?.i32()?])
                        });
                        let i = raws.len();
                        raws.push(Raw {
                            obj: obj.clone(),
                            role,
                            name: text_of(&r[2]),
                            description: text_of(&r[3]),
                            id: text_of(&r[4]),
                            states,
                            extents,
                            text: None,
                            kids: Vec::new(),
                        });
                        match parent {
                            Some(p) => raws[*p].kids.push(i),
                            None => roots.push(i),
                        }
                        if !secure {
                            next.extend(refs(first(&r[5]), &app.bus).into_iter().map(|c| (c, Some(i))));
                        }
                    }
                }
                level = next;
            }
            // Field values: the length, then at most MAX_VALUE characters.
            let fields: Vec<usize> = (0..raws.len()).filter(|&i| atspi::role(&raws[i].role) == ("field", false)).collect();
            if !fields.is_empty() && Instant::now() < deadline {
                let counts = {
                    let calls: Vec<Call> = fields.iter().map(|&i| raws[i].obj.call(PROPS, "Get", &GET_COUNT)).collect();
                    self.batch(&calls, deadline)?
                };
                let texts = {
                    let args: Vec<[Arg; 2]> = counts
                        .iter()
                        .map(|c| [Arg::I32(0), Arg::I32(first(c).and_then(Value::i32).unwrap_or(0).clamp(0, MAX_VALUE))])
                        .collect();
                    let calls: Vec<Call> = fields.iter().zip(&args).map(|(&i, a)| raws[i].obj.call(TEXT, "GetText", a)).collect();
                    self.batch(&calls, deadline)?
                };
                for (&i, t) in fields.iter().zip(&texts) {
                    raws[i].text = first(t).and_then(Value::str).map(str::to_string);
                }
            }
            Ok((raws, roots))
        }

        /// The target's tree, rects in frame pixels. Empty when the target
        /// is not on the accessibility bus or the bus fails (said once on
        /// stderr).
        pub fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Vec<AxNode> {
            self.last.clear();
            self.app_focus = None;
            let read = self.app(target).and_then(|app| match app {
                Some(app) => self.walk(&app).map(|w| Some((app, w))),
                None => Ok(None),
            });
            let (app, (raws, roots)) = match read {
                Ok(Some(found)) => found,
                Ok(None) => {
                    self.warn("the target app is not on the accessibility bus: no element table".into());
                    return Vec::new();
                }
                Err(e) => {
                    self.app = None;
                    self.warn(format!("accessibility: {e}"));
                    return Vec::new();
                }
            };
            fn build(raws: &[Raw], i: usize, ctx: (TargetBinding, [f64; 4], [u32; 2]), keys: &mut Vec<(Key, ObjRef)>) -> AxNode {
                let (app, region, frame) = ctx;
                let r = &raws[i];
                let acc = Accessible {
                    role_name: r.role.clone(),
                    name: r.name.clone(),
                    description: r.description.clone(),
                    id: r.id.clone(),
                    text: r.text.clone(),
                    enabled: has(r.states, ENABLED) || has(r.states, SENSITIVE),
                    rect: r.extents.map_or([-1, -1, 0, 0], |e| to_frame(e, region, frame)),
                    children: Vec::new(),
                };
                let mut node = atspi::to_ax(&acc, app);
                keys.push((key_of_node(&node), r.obj.clone()));
                if !node.secure {
                    node.children = r.kids.iter().map(|&k| build(raws, k, ctx, keys)).collect();
                }
                node
            }
            let mut keys = Vec::new();
            let nodes = roots.iter().map(|&i| build(&raws, i, (app.binding, region, frame), &mut keys)).collect();
            self.last = keys;
            self.app_focus = raws
                .iter()
                .find(|r| has(r.states, FOCUSED) && atspi::role(&r.role) == ("field", false))
                .map(|r| r.obj.clone());
            nodes
        }

        fn warn(&mut self, why: String) {
            if self.warned.as_ref() != Some(&why) {
                eprintln!("freefall-linux: {why}");
                self.warned = Some(why);
            }
        }

        fn role(&mut self, obj: &ObjRef) -> Result<String, String> {
            Ok(self.first_of(obj.call(ACCESSIBLE, "GetRoleName", &[]))?.str().unwrap_or_default().to_string())
        }

        fn actions(&mut self, obj: &ObjRef) -> Result<Vec<String>, String> {
            let v = self.first_of(obj.call(ACTION, "GetActions", &[]))?;
            Ok(v.items().unwrap_or_default().iter().filter_map(|a| Some(a.items()?.first()?.str()?.to_string())).collect())
        }

        fn do_action(&mut self, obj: &ObjRef, i: usize) -> Result<(), String> {
            let args = [Arg::I32(i as i32)];
            if self.first_of(obj.call(ACTION, "DoAction", &args))?.bool() == Some(false) {
                return Err("bad_command: the app refused the action".into());
            }
            Ok(())
        }

        fn press(&mut self, obj: &ObjRef) -> Result<&'static str, String> {
            let names = self.actions(obj).unwrap_or_default();
            let i = press_action(&names).ok_or("bad_command: the element has no press action")?;
            self.do_action(obj, i)?;
            self.marked = None;
            Ok("ax-press")
        }

        /// Mark the element `type` and Return act on. Never a password field.
        fn mark(&mut self, obj: &ObjRef) -> Result<&'static str, String> {
            if atspi::role(&self.role(obj)?).1 {
                return Err("bad_command: that is a password field: background mode does not type into it".into());
            }
            self.marked = Some(obj.clone());
            Ok("ax-focus")
        }

        fn read_text(&mut self, obj: &ObjRef) -> Result<String, String> {
            let n = self.first_of(obj.call(PROPS, "Get", &GET_COUNT))?.i32().unwrap_or(0);
            if n > MAX_FIELD {
                return Err("bad_command: the field holds too much text to check what was typed".into());
            }
            let args = [Arg::I32(0), Arg::I32(n.max(0))];
            Ok(self.first_of(obj.call(TEXT, "GetText", &args))?.str().unwrap_or_default().to_string())
        }

        /// Insert at the caret and check; else set the text with `text` appended.
        fn insert(&mut self, app: &App, obj: &ObjRef, text: &str) -> Result<&'static str, String> {
            if atspi::role(&self.role(obj)?).1 {
                return Err("bad_command: that is a password field: background mode does not type into it".into());
            }
            let before = self.read_text(obj)?;
            let count = before.chars().count() as i32;
            let caret = self.first_of(obj.call(PROPS, "Get", &GET_CARET)).ok().and_then(|v| v.i32()).unwrap_or(-1);
            let at = if (0..=count).contains(&caret) { caret } else { count };
            let args = [Arg::I32(at), Arg::Str(text), Arg::I32(insert_length(&app.toolkit, text))];
            if self.first_of(obj.call(EDITABLE, "InsertText", &args)).is_ok_and(|v| v.bool() != Some(false)) {
                let after = self.read_text(obj)?;
                if after != before && after.contains(text) {
                    return Ok("ax-insert");
                }
            }
            let want = format!("{before}{text}");
            let args = [Arg::Str(&want)];
            if self.call(obj.call(EDITABLE, "SetTextContents", &args)).is_ok() && self.read_text(obj)? == want {
                return Ok("ax-value");
            }
            Err("bad_command: the field did not take the text through accessibility".into())
        }

        pub fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
            let app = self.app(target)?.ok_or("no_target_app")?;
            let key = key_of_element(element);
            let obj = self.last.iter().find(|(k, _)| *k == key).map(|(_, o)| o.clone()).ok_or("stale_target")?;
            match action {
                AxAction::Focus => self.mark(&obj),
                AxAction::Press if element.role == "field" => self.mark(&obj),
                AxAction::Press => self.press(&obj),
                AxAction::Insert(text) => {
                    self.mark(&obj)?;
                    self.insert(&app, &obj, text)
                }
            }
        }

        /// The element `type` and Return act on: the marked one, else the
        /// field the app has focused.
        fn typing_target(&self) -> Option<ObjRef> {
            self.marked.clone().or_else(|| self.app_focus.clone())
        }

        pub fn type_text(&mut self, target: TargetBinding, text: &str) -> Result<&'static str, String> {
            let app = self.app(target)?.ok_or("no_target_app")?;
            let field = self.typing_target().ok_or("bad_command: no text field to type into: focus one first (focus #N, or click it)")?;
            self.insert(&app, &field, text)
        }

        pub fn confirm(&mut self, target: TargetBinding) -> Result<&'static str, String> {
            self.app(target)?.ok_or("no_target_app")?;
            let obj = self.typing_target().ok_or("bad_command: nothing focused to press return on: focus #N first")?;
            let names = self.actions(&obj).unwrap_or_default();
            let i = confirm_action(&names).ok_or("bad_command: the focused element cannot be activated through accessibility")?;
            self.do_action(&obj, i)?;
            Ok("ax-confirm")
        }

        /// A left click at a global point: the target's element there.
        pub fn click(&mut self, target: TargetBinding, x: f64, y: f64) -> Result<&'static str, String> {
            let app = self.app(target)?.ok_or("no_target_app")?;
            let (xi, yi) = (x.floor() as i32, y.floor() as i32);
            let root = ObjRef { bus: app.bus.clone(), path: ROOT.into() };
            let windows = refs(self.call(root.call(ACCESSIBLE, "GetChildren", &[]))?.first(), &app.bus);
            let calls: Vec<Call> =
                windows.iter().flat_map(|w| [w.call(ACCESSIBLE, "GetState", &[]), w.call(COMPONENT, "GetExtents", &SCREEN)]).collect();
            let replies = self.batch(&calls, Instant::now() + CALL_TIME)?;
            // The windows that show the point: the active one first, else the last listed.
            let mut hits: Vec<(bool, usize, &ObjRef)> = Vec::new();
            for (i, (w, r)) in windows.iter().zip(replies.chunks(2)).enumerate() {
                let states = first(&r[0]).and_then(Value::items).map_or(0, |w| {
                    let word = |i: usize| w.get(i).and_then(Value::u32).unwrap_or(0) as u64;
                    word(0) | word(1) << 32
                });
                let e: Vec<i32> = first(&r[1]).and_then(Value::items).unwrap_or_default().iter().filter_map(Value::i32).collect();
                let inside = e.len() == 4 && xi >= e[0] && yi >= e[1] && xi < e[0] + e[2] && yi < e[1] + e[3];
                if inside && has(states, SHOWING) {
                    hits.push((has(states, ACTIVE), i, w));
                }
            }
            hits.sort_by_key(|(active, i, _)| (!active, std::cmp::Reverse(*i)));
            let window = hits.first().map(|h| h.2.clone()).ok_or("off_target_window")?;
            let mut chain = vec![window];
            let args = [Arg::I32(xi), Arg::I32(yi), Arg::U32(0)];
            for _ in 0..MAX_HIT_DEPTH {
                let here = chain.last().expect("never empty").clone();
                let Some(next) = self.first_of(here.call(COMPONENT, "GetAccessibleAtPoint", &args)).ok().and_then(|v| obj_ref(&v)) else {
                    break;
                };
                if next.path == NULL || next == here {
                    break;
                }
                if next.bus != app.bus {
                    return Err("off_target_element".into()); // another process's element
                }
                chain.push(next);
            }
            for obj in chain.iter().rev().take(CLICK_UP + 1) {
                let role = self.role(obj)?;
                match atspi::role(&role) {
                    (_, true) => return Err("bad_command: that is a password field: background mode does not type into it".into()),
                    ("field", false) => return self.mark(obj),
                    _ => {}
                }
                let names = self.actions(obj).unwrap_or_default();
                if let Some(i) = press_action(&names) {
                    self.do_action(obj, i)?;
                    self.marked = None;
                    return Ok("ax-press");
                }
            }
            Err("bad_command: nothing at that point can be pressed or typed into through accessibility".into())
        }
    }

    /// The Accessibility seam over a shared [`Atspi`].
    pub struct AtspiAx(pub Rc<RefCell<Atspi>>);

    impl Accessibility for AtspiAx {
        fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
            Ok(self.0.borrow_mut().tree(target, region, frame))
        }

        fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
            self.0.borrow_mut().act(target, element, action)
        }
    }

    /// Background-mode pixel lines through the shared [`Atspi`]: no input
    /// events are posted at all.
    pub struct AtspiInput(pub Rc<RefCell<Atspi>>);

    impl Input for AtspiInput {
        fn name(&self) -> &'static str {
            "at-spi"
        }

        fn post(&mut self, events: &[PlannedEvent], mode: Mode, target: Option<TargetBinding>) -> Result<&'static str, String> {
            if mode != Mode::Background {
                return Err("bad_command: on Linux only background mode acts, through accessibility".into());
            }
            let target = target.ok_or("no_target_app")?;
            let mut a = self.0.borrow_mut();
            match gesture(events)? {
                Gesture::Move => Ok("noop"),
                Gesture::Click { x, y } => a.click(target, x, y),
                Gesture::Type(text) => a.type_text(target, &text),
                Gesture::Confirm => a.confirm(target),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::lines::parse;
    use freefall_client_core::plan::{Mapping, plan};

    const MAP: Mapping = Mapping { region: [100.0, 50.0, 640.0, 400.0], frame: [1280, 800] };

    fn of(line: &str) -> Result<Gesture, String> {
        gesture(&plan(&parse(line).unwrap(), &MAP).unwrap())
    }

    #[test]
    fn pixel_lines_map_to_gestures_or_are_refused() {
        assert_eq!(of("move 10 10"), Ok(Gesture::Move));
        assert_eq!(of("click 640 360"), Ok(Gesture::Click { x: 420.25, y: 230.25 }));
        assert_eq!(of(r#"type "héllo""#), Ok(Gesture::Type("héllo".into())));
        assert_eq!(of("press return"), Ok(Gesture::Confirm));
        assert_eq!(of("press enter"), Ok(Gesture::Confirm));
        for refused in ["double 10 10", "click 10 10 right", "scroll 10 10 0 -3", "drag 1 1 5 5", "press ctrl+a", "press tab", "hold shift"] {
            let e = of(refused).unwrap_err();
            assert!(e.starts_with("bad_command: background mode on Linux"), "{refused}: {e}");
        }
        // Refusals never repeat typed text.
        assert!(!gesture(&[PlannedEvent::Unicode { text: "pw".into() }, PlannedEvent::Unicode { text: "x".into() }]).unwrap_err().contains("pw"));
    }

    #[test]
    fn actions_and_lengths() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(press_action(&names(&["expand or contract", "Click"])), Some(1));
        assert_eq!(press_action(&names(&["edit"])), None);
        assert_eq!(confirm_action(&names(&["click", "activate"])), Some(1));
        assert_eq!(confirm_action(&names(&["press"])), Some(0));
        assert_eq!(insert_length("GTK", "héllo"), 6);
        assert_eq!(insert_length("Qt", "h😀"), 3);
    }

    #[test]
    fn extents_map_into_frame_pixels() {
        // Region 100,50 640x400 shown at 1280x800: two pixels per point.
        assert_eq!(to_frame([110, 60, 20, 10], MAP.region, MAP.frame), [20, 20, 40, 20]);
        assert_eq!(to_frame([0, 0, -1, -1], MAP.region, MAP.frame), [-1, -1, 0, 0]);
    }
}
