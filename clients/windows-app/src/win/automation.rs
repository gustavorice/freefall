//! UI Automation: the bound target's element tree, acting on its elements,
//! and background-mode pixel lines through the same elements.
//!
//! Only the target's own top-level windows are read, one cross-process call
//! each (a cache request for the whole control-view subtree). Elements of any
//! other process inside them keep that process as owner, so the core drops
//! them. Password fields are listed as secure, so the element table never
//! shows them; their value is never read.
//!
//! Background mode moves neither the pointer nor the keyboard focus:
//! `SetFocus` would bring the target's window to the front and take the
//! user's keystrokes. `focus #N`, or a click on a text field, marks the field
//! that `type` and `press return` act on:
//! - a click: the deepest element of the target's window at that point (hit
//!   tested on the cached tree, so another window above it does not matter),
//!   or one of its nearest ancestors: a text field is marked, a button, link,
//!   tab, item or box pressed as a click would (SelectionItem for rows, tabs
//!   and radio buttons, Toggle for boxes, ExpandCollapse for combo boxes,
//!   Invoke for the rest, the MSAA default action last; [`uia::press_order`]);
//! - `type`: ValuePattern.SetValue with the text appended, checked by reading
//!   the value back. Never into a password field;
//! - `press return`: the default button of the field's window, as Return
//!   would press it, else Return's key-down and key-up posted to the field's
//!   own window, where the app's message loop translates them as it would a
//!   key press. Only classic Win32 fields have a window of their own; in
//!   other apps Return needs a default button;
//! - `move` does nothing. Other keys, scrolling, drags, double and right
//!   clicks are refused: they would need real input events.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use freefall_client_core::backend::{Accessibility, AxAction, Input};
use freefall_client_core::background::{self, ElementKey, Gesture, key_of_element, key_of_node};
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{AxNode, TargetBinding};
use freefall_client_core::protocol::{AxElement, Mode};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, ExpandCollapseState_Expanded, IUIAutomation, IUIAutomation2,
    IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
    IUIAutomationValuePattern, TreeScope_Subtree, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId,
    UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId, UIA_HelpTextPropertyId,
    UIA_InvokePatternId, UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId,
    UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_NativeWindowHandlePropertyId,
    UIA_PROPERTY_ID, UIA_ProcessIdPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
    UIA_WindowIsModalPropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_KEYDOWN, WM_KEYUP};
use windows::core::{BSTR, Interface};

use super::{proc, screen};
use crate::uia::{self, HitNode, PressWith, UiaElement, control};

/// Field text read for the element table, in characters.
const MAX_VALUE_CHARS: usize = 2000;
/// Fields whose value is read per tree (one call each).
const MAX_VALUES: usize = 64;
/// Elements kept per window read.
const MAX_NODES: usize = 4000;
/// A click presses the element hit or one of this many ancestors.
const CLICK_UP: usize = 4;
/// A field holding more than this is not typed into: the check would be unreliable.
const MAX_CHECKED_CHARS: usize = 100_000;
/// VK_RETURN, and its scan code in lParam bits 16-23.
const VK_RETURN: usize = 0x0D;
const RETURN_SCAN: isize = 0x1C << 16;

const PASSWORD: &str = "bad_command: that is a password field: background mode does not type into it";

fn err(e: windows::core::Error) -> String {
    format!("UI Automation: {e}")
}

/// One element of a cached subtree.
struct Cached {
    el: IUIAutomationElement,
    control_type: i32,
    name: String,
    automation_id: String,
    help_text: String,
    enabled: bool,
    offscreen: bool,
    password: bool,
    pid: u32,
    /// Its own window handle: classic Win32 controls have one, elements
    /// drawn inside a window (WPF, browsers) do not.
    hwnd: Option<HWND>,
    /// Screen pixels `[x, y, w, h]`.
    rect: [i32; 4],
    class_name: String,
    is_dialog: bool,
    is_modal: bool,
    children: Vec<Cached>,
}

/// A cached boolean property; false when it is not cached, not supported or
/// not a boolean.
unsafe fn cached_bool(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> bool {
    unsafe { el.GetCachedPropertyValue(id) }
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
        .unwrap_or(false)
}

/// A BSTR's text; unpaired surrogates become U+FFFD.
fn string(b: &BSTR) -> String {
    String::from_utf16_lossy(b)
}

fn text(b: windows::core::Result<BSTR>) -> String {
    b.map(|b| string(&b)).unwrap_or_default()
}

/// The cached properties of `el` and, unless it is a password field, of its
/// on-screen cached children, at most `budget` elements in all.
fn cached(el: &IUIAutomationElement, budget: &mut usize) -> Cached {
    unsafe {
        // Unknown counts as a password: its text is never read.
        let password = el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true);
        let rect = el
            .CachedBoundingRectangle()
            .map(|r| uia::xywh(r.left, r.top, r.right, r.bottom))
            .unwrap_or([0, 0, 0, 0]);
        let mut children = Vec::new();
        if !password && let Ok(kids) = el.GetCachedChildren() {
            for i in 0..kids.Length().unwrap_or(0) {
                if *budget == 0 {
                    break;
                }
                let Ok(kid) = kids.GetElement(i) else { continue };
                // Offscreen subtrees (long scrolled-away lists) would use up
                // the budget; an owned dialog is read as a window of its own.
                if kid.CachedIsOffscreen().map(|b| b.as_bool()).unwrap_or(false)
                    || kid
                        .CachedNativeWindowHandle()
                        .is_ok_and(|h| !h.is_invalid() && screen::is_top_level(h))
                {
                    continue;
                }
                *budget -= 1;
                children.push(cached(&kid, budget));
            }
        }
        Cached {
            el: el.clone(),
            control_type: el.CachedControlType().map(|c| c.0).unwrap_or(0),
            name: text(el.CachedName()),
            automation_id: text(el.CachedAutomationId()),
            help_text: text(el.CachedHelpText()),
            enabled: el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
            offscreen: el.CachedIsOffscreen().map(|b| b.as_bool()).unwrap_or(false),
            password,
            pid: el.CachedProcessId().unwrap_or(0) as u32,
            hwnd: el.CachedNativeWindowHandle().ok().filter(|h| !h.is_invalid()),
            rect,
            class_name: text(el.CachedClassName()),
            is_dialog: cached_bool(el, UIA_IsDialogPropertyId),
            is_modal: cached_bool(el, UIA_WindowIsModalPropertyId),
            children,
        }
    }
}

/// The value of a text field, cut to MAX_VALUE_CHARS. Never called for a
/// password field.
fn value_of(el: &IUIAutomationElement) -> Option<String> {
    let v: IUIAutomationValuePattern = unsafe { el.GetCurrentPatternAs(UIA_ValuePatternId) }.ok()?;
    let s = string(&unsafe { v.CurrentValue() }.ok()?);
    Some(s.chars().take(MAX_VALUE_CHARS).collect())
}

/// An element of the target, and the windows it sits in.
#[derive(Clone)]
struct Found {
    el: IUIAutomationElement,
    /// Its own window handle, if it has one.
    hwnd: Option<HWND>,
    /// The top-level window that holds it.
    top: HWND,
}

/// UI Automation for the target app; shared by the Accessibility and Input seams.
pub struct Automation {
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    /// The cache request holds whole subtrees (it does on Windows; not
    /// every UI Automation does).
    subtree: bool,
    /// The elements of the last tree, by what the element table shows of them.
    last: Vec<(ElementKey, Found)>,
    /// The field `type` and `press return` act on (virtual focus).
    marked: Option<Found>,
    warned: Option<String>,
}

impl Automation {
    pub fn new() -> Result<Automation, String> {
        unsafe {
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
                .map_err(err)?;
            // A hung app must not hang the session: bound every call into it.
            if let Ok(u2) = uia.cast::<IUIAutomation2>() {
                let _ = u2.SetConnectionTimeout(2_000);
                let _ = u2.SetTransactionTimeout(5_000);
            }
            let cache = uia.CreateCacheRequest().map_err(err)?;
            let props: [UIA_PROPERTY_ID; 10] = [
                UIA_ControlTypePropertyId,
                UIA_NamePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_HelpTextPropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsEnabledPropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_IsPasswordPropertyId,
                UIA_ProcessIdPropertyId,
                UIA_NativeWindowHandlePropertyId,
            ];
            for p in props {
                cache.AddProperty(p).map_err(err)?;
            }
            // They tell a dialog (`uia::is_dialog`). An older system refuses
            // IsDialog: the others still tell one.
            for p in [
                UIA_ClassNamePropertyId,
                UIA_WindowIsModalPropertyId,
                UIA_IsDialogPropertyId,
            ] {
                let _ = cache.AddProperty(p);
            }
            // Without subtrees no element can be read: tree() says so once
            // and stays empty, so only dry-run and pixel lines are left.
            let subtree = cache.SetTreeScope(TreeScope_Subtree).is_ok();
            cache
                .SetTreeFilter(&uia.ControlViewCondition().map_err(err)?)
                .map_err(err)?;
            Ok(Automation {
                uia,
                cache,
                subtree,
                last: Vec::new(),
                marked: None,
                warned: None,
            })
        }
    }

    fn warn(&mut self, why: String) {
        if self.warned.as_ref() != Some(&why) {
            eprintln!("freefall-windows: {why}");
            self.warned = Some(why);
        }
    }

    /// One window's control-view subtree, in one cross-process call.
    fn read(&self, hwnd: HWND) -> Result<Cached, String> {
        if !self.subtree {
            return Err("UI Automation here cannot read a window's elements (no subtree caching)".into());
        }
        // A hung app would hold the session (and Esc twice) until it answers.
        if !screen::responsive(hwnd) {
            return Err("app_not_responding: the app's window does not answer".into());
        }
        let root = unsafe { self.uia.ElementFromHandleBuildCache(hwnd, &self.cache) }.map_err(err)?;
        let mut budget = MAX_NODES;
        Ok(cached(&root, &mut budget))
    }

    /// The target's tree. Never fails: an unreadable window is left out
    /// (and said once on stderr).
    pub fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Vec<AxNode> {
        let mut owners: HashMap<u32, Option<u64>> = HashMap::new();
        let mut keys = Vec::new();
        let mut values = MAX_VALUES;
        let mut nodes = Vec::new();
        for t in screen::top_levels()
            .into_iter()
            .filter(|t| t.on_screen && t.owner == Some(target))
        {
            match self.read(t.hwnd) {
                Ok(root) if !root.offscreen => {
                    let mut ctx = Build {
                        target: target.pid,
                        top: t.hwnd,
                        region,
                        frame,
                        owners: &mut owners,
                        keys: &mut keys,
                        values: &mut values,
                    };
                    nodes.push(build(&root, &mut ctx));
                }
                Ok(_) => {}
                Err(e) => self.warn(format!(
                    "cannot read the app's elements ({e}): element lines and background mode have nothing to act on"
                )),
            }
        }
        self.last = keys;
        nodes
    }

    /// The element still belongs to the target app (same pid, same start).
    fn check_owner(&self, el: &IUIAutomationElement, target: TargetBinding) -> Result<(), String> {
        let pid = unsafe { el.CurrentProcessId() }.map_err(|_| "stale_target".to_string())? as u32;
        if pid != target.pid || proc::start_time(pid) != Some(target.start_time) {
            return Err("off_target_element".into());
        }
        Ok(())
    }

    fn is_password(el: &IUIAutomationElement) -> bool {
        unsafe { el.CurrentIsPassword() }.map(|b| b.as_bool()).unwrap_or(true)
    }

    /// Mark the element `type` and Return act on. Never a password field.
    fn mark(&mut self, found: &Found) -> Result<&'static str, String> {
        if Self::is_password(&found.el) {
            return Err(PASSWORD.into());
        }
        self.marked = Some(found.clone());
        Ok("ax-focus")
    }

    /// Press as a click on `role` would: the first pattern of
    /// [`uia::press_order`] the element has.
    fn press(&mut self, el: &IUIAutomationElement, role: &str) -> Result<&'static str, String> {
        unsafe {
            if !el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false) {
                return Err("element_disabled".into());
            }
            let pressed = uia::press_order(role).into_iter().find_map(|how| match how {
                PressWith::Invoke => el
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .ok()
                    .map(|p| p.Invoke()),
                PressWith::Toggle => el
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .ok()
                    .map(|p| p.Toggle()),
                PressWith::Select => el
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .ok()
                    .map(|p| p.Select()),
                PressWith::Expand => el
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .ok()
                    .map(|p| match p.CurrentExpandCollapseState() {
                        Ok(s) if s == ExpandCollapseState_Expanded => p.Collapse(),
                        _ => p.Expand(),
                    }),
            });
            match pressed {
                Some(r) => r.map_err(|e| format!("bad_command: the app refused the action ({e})"))?,
                None => return Err("bad_command: the element has no press action".into()),
            }
        }
        self.marked = None;
        Ok("ax-press")
    }

    /// Append `text` to the field's value and check it took.
    fn insert(&mut self, el: &IUIAutomationElement, text: &str) -> Result<&'static str, String> {
        if Self::is_password(el) {
            return Err(PASSWORD.into());
        }
        unsafe {
            let v: IUIAutomationValuePattern = el
                .GetCurrentPatternAs(UIA_ValuePatternId)
                .map_err(|_| "bad_command: the field takes no text through accessibility".to_string())?;
            if v.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true) {
                return Err("element_disabled: the field is read-only".into());
            }
            let before = string(&v.CurrentValue().map_err(err)?);
            if before.chars().count() > MAX_CHECKED_CHARS {
                return Err("bad_command: the field holds too much text to check what was typed".into());
            }
            let want = format!("{before}{text}");
            v.SetValue(&BSTR::from(want.as_str()))
                .map_err(|e| format!("bad_command: the field refused the text ({e})"))?;
            let after = string(&v.CurrentValue().map_err(err)?);
            if after == want || (after != before && after.contains(text)) {
                return Ok("ax-value");
            }
        }
        Err("bad_command: the field did not take the text through accessibility".into())
    }

    pub fn act(
        &mut self,
        target: TargetBinding,
        element: &AxElement,
        action: &AxAction,
    ) -> Result<&'static str, String> {
        let key = key_of_element(element);
        let found = self
            .last
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, f)| f.clone())
            .ok_or("stale_target")?;
        self.check_owner(&found.el, target)?;
        match action {
            AxAction::Focus => self.mark(&found),
            AxAction::Press if element.role == "field" => self.mark(&found),
            AxAction::Press => self.press(&found.el, &element.role),
            AxAction::Insert(text) => {
                self.mark(&found)?;
                self.insert(&found.el, text)
            }
        }
    }

    fn typing_target(&self, target: TargetBinding) -> Result<Found, String> {
        let field = self
            .marked
            .clone()
            .ok_or("bad_command: no text field to type into: focus one first (focus #N, or click it)")?;
        self.check_owner(&field.el, target)?;
        Ok(field)
    }

    pub fn type_text(&mut self, target: TargetBinding, text: &str) -> Result<&'static str, String> {
        let field = self.typing_target(target)?;
        self.insert(&field.el, text)
    }

    /// The enabled default button of the window `top`, if it has exactly one.
    fn default_button(&self, top: HWND, target: TargetBinding) -> Option<IUIAutomationElement> {
        let root = self.read(top).ok()?;
        let mut found = Vec::new();
        let mut stack = vec![&root];
        while let Some(c) = stack.pop() {
            if c.control_type == control::BUTTON && c.enabled && c.pid == target.pid {
                let state = unsafe {
                    c.el.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                        .and_then(|p| p.CurrentState())
                };
                if state.is_ok_and(|s| s & uia::STATE_SYSTEM_DEFAULT != 0) {
                    found.push(c.el.clone());
                }
            }
            stack.extend(c.children.iter());
        }
        (found.len() == 1).then(|| found.remove(0))
    }

    pub fn confirm(&mut self, target: TargetBinding) -> Result<&'static str, String> {
        let field = self
            .typing_target(target)
            .map_err(|_| "bad_command: nothing focused to press return on: focus #N first")?;
        if let Some(button) = self.default_button(field.top, target) {
            self.press(&button, "button")?;
            return Ok("ax-confirm");
        }
        // Return to the field's own window, as its message loop gets a key
        // press: key-down and key-up. The loop's TranslateMessage makes the
        // character, so it is not posted too (it would come twice). Only a
        // field with a window of its own: posted to a window that draws its
        // fields itself, Return would reach whatever has the app's focus.
        let hwnd = field.hwnd.ok_or(
            "bad_command: the field cannot take return through accessibility, and its window has no default button",
        )?;
        unsafe {
            let posted =
                PostMessageW(Some(hwnd), WM_KEYDOWN, WPARAM(VK_RETURN), LPARAM(1 | RETURN_SCAN)).and_then(|_| {
                    PostMessageW(
                        Some(hwnd),
                        WM_KEYUP,
                        WPARAM(VK_RETURN),
                        LPARAM(1 | RETURN_SCAN | (3 << 30)),
                    )
                });
            posted.map_err(|e| format!("bad_command: the app took no return ({e})"))?;
        }
        Ok("pid-events")
    }

    /// A left click at a global point: the target's element there.
    pub fn click(&mut self, target: TargetBinding, x: f64, y: f64) -> Result<&'static str, String> {
        let (xi, yi) = (x.floor() as i32, y.floor() as i32);
        let inside = |r: [i32; 4]| xi >= r[0] && yi >= r[1] && xi - r[0] < r[2] && yi - r[1] < r[3];
        let window = screen::top_levels()
            .into_iter()
            .find(|t| t.on_screen && t.owner == Some(target) && inside(t.rect))
            .ok_or("off_target_window")?;
        let root = self.read(window.hwnd)?;
        let found = |c: &Cached| Found {
            el: c.el.clone(),
            hwnd: c.hwnd,
            top: window.hwnd,
        };
        // Flatten, parents first, for the hit test.
        let mut flat: Vec<(&Cached, Option<usize>)> = vec![(&root, None)];
        let mut i = 0;
        while i < flat.len() {
            let (c, _) = flat[i];
            flat.extend(c.children.iter().map(|k| (k, Some(i))));
            i += 1;
        }
        let hits: Vec<HitNode> = flat
            .iter()
            .map(|(c, p)| HitNode {
                rect: c.rect,
                parent: *p,
            })
            .collect();
        let chain = uia::hit_chain(&hits, xi, yi);
        if chain.is_empty() {
            return Err("off_target_window".into());
        }
        for &i in chain.iter().take(CLICK_UP + 1) {
            let c = flat[i].0;
            if c.pid != target.pid {
                return Err("off_target_element".into()); // another process's content
            }
            if c.password {
                return Err(PASSWORD.into());
            }
            let role = uia::role(c.control_type);
            if role == "field" {
                return self.mark(&found(c));
            }
            if uia::pressable(role) {
                return self.press(&c.el, role);
            }
        }
        Err("bad_command: nothing at that point can be pressed or typed into through accessibility".into())
    }
}

struct Build<'a> {
    target: u32,
    /// The top-level window being read.
    top: HWND,
    region: [f64; 4],
    frame: [u32; 2],
    owners: &'a mut HashMap<u32, Option<u64>>,
    keys: &'a mut Vec<(ElementKey, Found)>,
    values: &'a mut usize,
}

fn build(c: &Cached, ctx: &mut Build) -> AxNode {
    // Only the target's own fields: content another process shows inside its
    // window is never read.
    let field = !c.password && c.control_type == control::EDIT && c.pid == ctx.target;
    let value = if field && *ctx.values > 0 {
        *ctx.values -= 1;
        value_of(&c.el)
    } else {
        None
    };
    let e = UiaElement {
        control_type: c.control_type,
        name: c.name.clone(),
        automation_id: c.automation_id.clone(),
        help_text: c.help_text.clone(),
        value,
        is_enabled: c.enabled,
        is_password: c.password,
        process_id: c.pid,
        rect: background::to_frame(c.rect, ctx.region, ctx.frame),
        class_name: c.class_name.clone(),
        is_dialog: c.is_dialog,
        is_modal: c.is_modal,
        children: Vec::new(),
    };
    let start = *ctx.owners.entry(c.pid).or_insert_with(|| proc::start_time(c.pid));
    let mut node = uia::to_ax(&e, &|_| start);
    ctx.keys.push((
        key_of_node(&node),
        Found {
            el: c.el.clone(),
            hwnd: c.hwnd,
            top: ctx.top,
        },
    ));
    if !node.secure {
        node.children = c.children.iter().map(|k| build(k, ctx)).collect();
    }
    node
}

/// The Accessibility seam over a shared [`Automation`].
pub struct UiaAx(pub Rc<RefCell<Automation>>);

impl Accessibility for UiaAx {
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        Ok(self.0.borrow_mut().tree(target, region, frame))
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        self.0.borrow_mut().act(target, element, action)
    }
}

/// Background-mode pixel lines through the shared [`Automation`]: no input
/// events reach the system; only `press return` may post one to the field's
/// window.
pub struct UiaInput(pub Rc<RefCell<Automation>>);

impl Input for UiaInput {
    fn name(&self) -> &'static str {
        "uia"
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        if mode != Mode::Background {
            return Err("bad_command: UI Automation acts in background mode only".into());
        }
        let target = target.ok_or("no_target_app")?;
        let mut a = self.0.borrow_mut();
        match background::gesture(events, "Windows")? {
            Gesture::Move => Ok("noop"),
            Gesture::Click { x, y } => a.click(target, x, y),
            Gesture::Type(text) => a.type_text(target, &text),
            Gesture::Confirm => a.confirm(target),
        }
    }
}
