//! Background mode through accessibility, for clients that act on the bound
//! app's elements instead of posting input events (Linux: AT-SPI, Windows:
//! UI Automation). Pixel lines become gestures here; whatever an element
//! cannot do is refused before anything happens. Pure, tested on every OS.

use crate::lines::Button;
use crate::plan::PlannedEvent;
use crate::privacy::AxNode;
use crate::protocol::AxElement;

/// What a background-mode pixel line does through accessibility.
#[derive(Debug, Clone, PartialEq)]
pub enum Gesture {
    /// `move`: nothing to do, the user's pointer stays where it is.
    Move,
    /// A single left click at a global point: the element there is pressed,
    /// or marked when it is a text field.
    Click { x: f64, y: f64 },
    /// Text for the marked field.
    Type(String),
    /// `press return` on the marked field.
    Confirm,
}

/// The gesture planned events make, or why accessibility cannot do it.
/// `os` names the platform in the refusal ("Linux", "Windows").
pub fn gesture(events: &[PlannedEvent], os: &str) -> Result<Gesture, String> {
    use PlannedEvent::*;
    match events {
        [MouseMove { .. }] => Ok(Gesture::Move),
        [
            MouseMove { x, y },
            MouseDown { button: Button::Left },
            MouseUp { button: Button::Left },
        ] => Ok(Gesture::Click { x: *x, y: *y }),
        [Unicode { text }] => Ok(Gesture::Type(text.clone())),
        [KeyDown { key: a }, KeyUp { key: b }] if a == b && matches!(a.as_str(), "return" | "enter") => {
            Ok(Gesture::Confirm)
        }
        _ => {
            // Display never shows typed text: a refusal cannot leak it.
            let what: Vec<String> = events.iter().map(ToString::to_string).collect();
            Err(format!(
                "bad_command: background mode on {os} acts through accessibility: element lines, single left clicks, \
                 type and press return only (not {})",
                what.join(", ")
            ))
        }
    }
}

/// What identifies an element between the tree read and the action on it:
/// role, title, label, placeholder, id and rect in frame pixels. The element
/// table's `x y w h` are the node's rect exactly.
pub type ElementKey = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    [i64; 4],
);

pub fn key_of_node(n: &AxNode) -> ElementKey {
    (
        n.role.clone(),
        n.title.clone(),
        n.label.clone(),
        n.placeholder.clone(),
        n.id.clone(),
        n.rect,
    )
}

pub fn key_of_element(e: &AxElement) -> ElementKey {
    (
        e.role.clone(),
        e.title.clone(),
        e.label.clone(),
        e.placeholder.clone(),
        e.id.clone(),
        [e.x, e.y, e.w, e.h],
    )
}

/// A screen rectangle `[x, y, w, h]` in pixels of the frame that shows
/// `region` (global points) at `frame` size. An empty one maps outside the
/// frame, so it is never listed.
pub fn to_frame(e: [i32; 4], region: [f64; 4], frame: [u32; 2]) -> [i64; 4] {
    if e[2] <= 0 || e[3] <= 0 || region[2] <= 0.0 || region[3] <= 0.0 {
        return [-1, -1, 0, 0];
    }
    let (sx, sy) = (frame[0] as f64 / region[2], frame[1] as f64 / region[3]);
    let px = |v: f64, o: f64, s: f64| ((v - o) * s).round() as i64;
    let (x0, y0) = (px(e[0] as f64, region[0], sx), px(e[1] as f64, region[1], sy));
    let (x1, y1) = (
        px(e[0] as f64 + e[2] as f64, region[0], sx),
        px(e[1] as f64 + e[3] as f64, region[1], sy),
    );
    [x0, y0, x1 - x0, y1 - y0]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lines::parse;
    use crate::plan::{Mapping, plan};

    const MAP: Mapping = Mapping {
        region: [100.0, 50.0, 640.0, 400.0],
        frame: [1280, 800],
    };

    fn of(line: &str) -> Result<Gesture, String> {
        gesture(&plan(&parse(line).unwrap(), &MAP).unwrap(), "Linux")
    }

    #[test]
    fn pixel_lines_map_to_gestures_or_are_refused() {
        assert_eq!(of("move 10 10"), Ok(Gesture::Move));
        assert_eq!(of("click 640 360"), Ok(Gesture::Click { x: 420.25, y: 230.25 }));
        assert_eq!(of(r#"type "héllo""#), Ok(Gesture::Type("héllo".into())));
        assert_eq!(of("press return"), Ok(Gesture::Confirm));
        assert_eq!(of("press enter"), Ok(Gesture::Confirm));
        for refused in [
            "double 10 10",
            "click 10 10 right",
            "scroll 10 10 0 -3",
            "drag 1 1 5 5",
            "press ctrl+a",
            "press tab",
            "hold shift",
        ] {
            let e = of(refused).unwrap_err();
            assert!(e.starts_with("bad_command: background mode on Linux"), "{refused}: {e}");
        }
        let two = [
            PlannedEvent::Unicode { text: "pw".into() },
            PlannedEvent::Unicode { text: "x".into() },
        ];
        let e = gesture(&two, "Windows").unwrap_err();
        assert!(e.starts_with("bad_command: background mode on Windows"), "{e}");
        // Refusals never repeat typed text.
        assert!(!e.contains("pw"));
    }

    #[test]
    fn a_table_element_finds_the_node_it_was_listed_from() {
        use crate::privacy::{TargetBinding, element_table};
        let app = TargetBinding { pid: 7, start_time: 70 };
        let node = AxNode {
            role: "button".into(),
            title: Some("OK".into()),
            label: None,
            placeholder: None,
            id: Some("ok".into()),
            value: None,
            enabled: true,
            secure: false,
            dialog: false,
            owner: Some(app),
            rect: [10, 20, 30, 40],
            children: Vec::new(),
        };
        let (table, _) = element_table(std::slice::from_ref(&node), app, [100, 100]);
        assert_eq!(key_of_element(&table[0]), key_of_node(&node));
    }

    #[test]
    fn screen_rects_map_into_frame_pixels() {
        // Region 100,50 640x400 shown at 1280x800: two pixels per point.
        assert_eq!(to_frame([110, 60, 20, 10], MAP.region, MAP.frame), [20, 20, 40, 20]);
        assert_eq!(to_frame([0, 0, -1, -1], MAP.region, MAP.frame), [-1, -1, 0, 0]);
    }
}
