//! UI Automation elements to the core's normalized accessibility nodes. Pure:
//! the real backend reads these fields with IUIAutomation (cached properties,
//! a cache request scoped to the target's top-level windows) and hands them
//! here, so the mapping and the privacy rules are tested on any OS.

use freefall_client_core::privacy::{AxNode, TargetBinding};

/// UIA_*ControlTypeId values.
pub mod control {
    pub const BUTTON: i32 = 50000;
    pub const CHECK_BOX: i32 = 50002;
    pub const COMBO_BOX: i32 = 50003;
    pub const EDIT: i32 = 50004;
    pub const HYPERLINK: i32 = 50005;
    pub const IMAGE: i32 = 50006;
    pub const LIST_ITEM: i32 = 50007;
    pub const MENU_ITEM: i32 = 50011;
    pub const RADIO_BUTTON: i32 = 50013;
    pub const SLIDER: i32 = 50015;
    pub const SPINNER: i32 = 50016;
    pub const TAB_ITEM: i32 = 50019;
    pub const TEXT: i32 = 50020;
    pub const TREE_ITEM: i32 = 50024;
    pub const DATA_ITEM: i32 = 50029;
    pub const DOCUMENT: i32 = 50030;
    pub const SPLIT_BUTTON: i32 = 50031;
    pub const WINDOW: i32 = 50032;
}

pub fn role(control_type: i32) -> &'static str {
    use control::*;
    match control_type {
        BUTTON | SPLIT_BUTTON => "button",
        EDIT | DOCUMENT => "field",
        HYPERLINK => "link",
        TAB_ITEM => "tab",
        MENU_ITEM => "menuitem",
        DATA_ITEM => "cell",
        LIST_ITEM | TREE_ITEM => "row",
        CHECK_BOX => "checkbox",
        RADIO_BUTTON => "radio",
        COMBO_BOX => "combobox",
        SLIDER | SPINNER => "slider",
        TEXT => "text",
        IMAGE => "image",
        WINDOW => "window",
        _ => "group",
    }
}

/// Roles a click or `press #N` presses (Invoke, Toggle, SelectionItem,
/// ExpandCollapse, or the MSAA default action). Text, images, groups and
/// windows are not: a click on them presses the nearest pressable ancestor.
pub fn pressable(role: &str) -> bool {
    matches!(
        role,
        "button" | "link" | "tab" | "menuitem" | "cell" | "row" | "checkbox" | "radio" | "combobox"
    )
}

/// How a press acts: a UI Automation pattern. Never the MSAA default
/// action: for some common controls it is a synthesized mouse click, which
/// would move the user's pointer and bring the app to the front.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressWith {
    Invoke,
    Toggle,
    Select,
    Expand,
}

/// The order a press tries, as a click on that role acts: a row, cell, tab
/// or radio button is selected (Invoke on a row would open it, as a double
/// click does), a box toggled, a combo box opened, anything else invoked.
pub fn press_order(role: &str) -> [PressWith; 4] {
    use PressWith::*;
    match role {
        "row" | "cell" | "tab" | "radio" => [Select, Invoke, Toggle, Expand],
        "checkbox" => [Toggle, Invoke, Select, Expand],
        "combobox" => [Expand, Invoke, Toggle, Select],
        _ => [Invoke, Toggle, Select, Expand],
    }
}

/// MSAA STATE_SYSTEM_DEFAULT: the button Return presses in its window.
pub const STATE_SYSTEM_DEFAULT: u32 = 0x100;

/// A screen RECT (left, top, right, bottom) as `[x, y, w, h]`.
pub fn xywh(left: i32, top: i32, right: i32, bottom: i32) -> [i32; 4] {
    [left, top, right.saturating_sub(left), bottom.saturating_sub(top)]
}

/// One element for hit testing: its screen rect, and its parent's index.
#[derive(Debug, Clone, PartialEq)]
pub struct HitNode {
    pub rect: [i32; 4],
    pub parent: Option<usize>,
}

fn holds(r: [i32; 4], x: i32, y: i32) -> bool {
    r[2] > 0 && r[3] > 0 && x >= r[0] && y >= r[1] && x - r[0] < r[2] && y - r[1] < r[3]
}

/// The element under `(x, y)` and then its ancestors, nearest first. An
/// element counts only when it and all its ancestors hold the point; of
/// those the deepest wins, the smallest when siblings overlap. Parents come
/// before their children in `nodes`.
pub fn hit_chain(nodes: &[HitNode], x: i32, y: i32) -> Vec<usize> {
    let mut depth: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut best: Option<(usize, i64, usize)> = None;
    for (i, n) in nodes.iter().enumerate() {
        let parent_depth = match n.parent {
            None => Some(0),
            Some(p) if p < i => depth[p].map(|d| d + 1),
            Some(_) => None,
        };
        let Some(d) = parent_depth.filter(|_| holds(n.rect, x, y)) else {
            continue;
        };
        depth[i] = Some(d);
        let area = n.rect[2] as i64 * n.rect[3] as i64;
        if best.is_none_or(|(bd, ba, _)| d > bd || (d == bd && area <= ba)) {
            best = Some((d, area, i));
        }
    }
    let mut chain = Vec::new();
    let mut at = best.map(|b| b.2);
    while let Some(i) = at {
        chain.push(i);
        at = nodes[i].parent;
    }
    chain
}

/// The UIA properties the backend caches for each element.
#[derive(Debug, Clone, Default)]
pub struct UiaElement {
    pub control_type: i32,
    pub name: String,
    pub automation_id: String,
    pub help_text: String,
    /// ValuePattern.Value; never read for password fields.
    pub value: Option<String>,
    pub is_enabled: bool,
    /// UIA_IsPasswordPropertyId.
    pub is_password: bool,
    pub process_id: u32,
    /// BoundingRectangle mapped to frame pixels by the backend.
    pub rect: [i64; 4],
    /// UIA_ClassNamePropertyId.
    pub class_name: String,
    /// UIA_IsDialogPropertyId (Windows 10 1809 and later).
    pub is_dialog: bool,
    /// UIA_WindowIsModalPropertyId.
    pub is_modal: bool,
    pub children: Vec<UiaElement>,
}

/// The window class of a classic Win32 dialog box (MessageBox, the common
/// dialogs, DialogBox).
pub const DIALOG_CLASS: &str = "#32770";

/// A dialog or alert: UIA's IsDialog (set by apps and browsers for
/// role="dialog" and role="alertdialog"), a modal window (WindowPattern
/// IsModal), or a classic Win32 dialog box window. Its name and text are the
/// `dialog` of every element in it, which the brain's gate reads before an
/// OK or a Delete.
pub fn is_dialog(e: &UiaElement) -> bool {
    e.is_dialog || e.is_modal || (e.control_type == control::WINDOW && e.class_name == DIALOG_CLASS)
}

fn non_empty(s: &str) -> Option<String> {
    (!s.trim().is_empty()).then(|| s.to_string())
}

/// `start_time` answers the start time of a pid (GetProcessTimes), so each
/// node carries the app instance it belongs to and the core can drop nodes
/// of any other process.
pub fn to_ax(e: &UiaElement, start_time: &dyn Fn(u32) -> Option<u64>) -> AxNode {
    AxNode {
        role: role(e.control_type).to_string(),
        title: non_empty(&e.name),
        label: non_empty(&e.help_text),
        placeholder: None,
        id: non_empty(&e.automation_id),
        value: if e.is_password { None } else { e.value.clone() },
        enabled: e.is_enabled,
        secure: e.is_password,
        owner: start_time(e.process_id).map(|start_time| TargetBinding {
            pid: e.process_id,
            start_time,
        }),
        rect: e.rect,
        dialog: !e.is_password && is_dialog(e),
        children: if e.is_password {
            Vec::new()
        } else {
            e.children.iter().map(|c| to_ax(c, start_time)).collect()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::privacy::element_table;

    #[test]
    fn maps_controls_and_never_lists_password_fields_or_other_processes() {
        let me = TargetBinding {
            pid: 10,
            start_time: 99,
        };
        let el = |control_type, name: &str, pid, rect| UiaElement {
            control_type,
            name: name.into(),
            is_enabled: true,
            process_id: pid,
            rect,
            ..Default::default()
        };
        let mut pw = el(control::EDIT, "Password", 10, [0, 40, 100, 20]);
        pw.is_password = true;
        pw.value = Some("hunter2".into());
        let mut window = el(control::WINDOW, "Sign in", 10, [0, 0, 400, 300]);
        window.children = vec![
            el(control::EDIT, "User", 10, [0, 10, 100, 20]),
            pw,
            el(control::BUTTON, "OK", 10, [0, 80, 50, 20]),
            el(control::BUTTON, "Injected", 11, [0, 120, 50, 20]),
        ];
        let start = |pid: u32| Some(if pid == 10 { 99 } else { 1 });
        let node = to_ax(&window, &start);
        assert_eq!(node.children[1].value, None);
        let (table, _) = element_table(&[node], me, [400, 300]);
        let names: Vec<_> = table
            .iter()
            .map(|e| (e.role.as_str(), e.title.clone().unwrap()))
            .collect();
        assert_eq!(names, vec![("field", "User".to_string()), ("button", "OK".to_string())]);
        assert_eq!(role(control::SPLIT_BUTTON), "button");
        assert_eq!(role(12345), "group");
        assert!(
            pressable("button")
                && pressable("checkbox")
                && !pressable("text")
                && !pressable("window")
                && !pressable("field")
        );
        assert_eq!(press_order("button")[0], PressWith::Invoke);
        assert_eq!(press_order("row")[..2], [PressWith::Select, PressWith::Invoke]);
        assert_eq!(press_order("checkbox")[0], PressWith::Toggle);
        assert_eq!(press_order("combobox")[0], PressWith::Expand);
    }

    #[test]
    fn a_point_hits_the_deepest_smallest_element() {
        let n = |rect, parent| HitNode { rect, parent };
        let nodes = [
            n([0, 0, 400, 300], None),      // 0 window
            n([10, 10, 200, 100], Some(0)), // 1 pane
            n([20, 20, 80, 30], Some(1)),   // 2 button
            n([25, 25, 20, 10], Some(2)),   // 3 text in the button
            n([0, 0, 400, 300], Some(0)),   // 4 a big overlay sibling of the pane
            n([500, 500, 10, 10], Some(0)), // 5 outside its window
            n([26, 26, 5, 5], Some(5)),     // 6 inside the point, but its parent is not
        ];
        assert_eq!(hit_chain(&nodes, 30, 28), vec![3, 2, 1, 0]);
        assert_eq!(hit_chain(&nodes, 60, 45), vec![2, 1, 0]);
        assert_eq!(hit_chain(&nodes, 300, 200), vec![4, 0]);
        assert_eq!(hit_chain(&nodes, 401, 10), Vec::<usize>::new());
        assert_eq!(xywh(10, 20, 110, 70), [10, 20, 100, 50]);
    }
}
