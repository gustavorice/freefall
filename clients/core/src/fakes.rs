//! Fake OS backends: a fixture frame, a scripted accessibility tree, an input
//! recorder. They run on any OS and never touch the real screen, pointer or
//! keyboard, so the whole client is testable on a Mac.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use crate::backend::{Accessibility, AxAction, Backends, Capture, Frame, Input, Monitor, Opened, Opener};
use crate::plan::PlannedEvent;
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::{AxElement, DisplayInfo, Mode};
use crate::safety::UserEvent;

/// 1280x800 JPEG: white, a blue button-sized block in the middle.
pub const FIXTURE_JPEG: &[u8] = include_bytes!("../fixtures/frame.jpg");
pub const FIXTURE_SIZE: [u32; 2] = [1280, 800];

pub struct FakeCapture {
    pub display: DisplayInfo,
    pub windows: Vec<WindowInfo>,
    /// The owner the next frames report (Private mode). None = full screen.
    pub owner: Option<TargetBinding>,
    pub grabs: Rc<RefCell<u32>>,
}

impl FakeCapture {
    pub fn new() -> Self {
        FakeCapture {
            display: DisplayInfo { id: 1, width_pt: 1280.0, height_pt: 800.0, scale: 1.0, origin: [0.0, 0.0] },
            windows: Vec::new(),
            owner: None,
            grabs: Rc::new(RefCell::new(0)),
        }
    }
}

impl Default for FakeCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl Capture for FakeCapture {
    fn displays(&self) -> Vec<DisplayInfo> {
        vec![self.display.clone()]
    }
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        (display == self.display.id).then_some([
            self.display.origin[0],
            self.display.origin[1],
            self.display.width_pt,
            self.display.height_pt,
        ])
    }
    fn windows(&self) -> Vec<WindowInfo> {
        self.windows.clone()
    }
    fn grab(&mut self, _display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        *self.grabs.borrow_mut() += 1;
        // The fixture stands in for whatever the plan allows; Private-mode
        // frames report the owner the test set.
        let owner = if plan.keep.is_some() { self.owner } else { None };
        Ok(Frame { jpeg: FIXTURE_JPEG.to_vec(), width: FIXTURE_SIZE[0], height: FIXTURE_SIZE[1], owner })
    }
    /// Any name finds the fake target, when there is one.
    fn find_target(&mut self, name: &str) -> Result<TargetBinding, String> {
        self.owner.ok_or(format!("no app named {name} (the fakes have no target)"))
    }
}

#[derive(Default)]
pub struct FakeAccessibility {
    pub tree: Rc<RefCell<Vec<AxNode>>>,
    pub acted: Rc<RefCell<Vec<(String, AxAction)>>>,
    pub reads: Rc<RefCell<Vec<TargetBinding>>>,
}

impl Accessibility for FakeAccessibility {
    fn tree(&mut self, target: TargetBinding, _region: [f64; 4], _frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.reads.borrow_mut().push(target);
        Ok(self.tree.borrow().clone())
    }
    fn act(&mut self, _target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let name = element.title.clone().or(element.label.clone()).unwrap_or_default();
        self.acted.borrow_mut().push((name, action.clone()));
        Ok(match action {
            AxAction::Press => "ax-press",
            AxAction::Focus => "ax-focus",
            AxAction::Insert(_) => "ax-insert",
        })
    }
}

#[derive(Default)]
pub struct FakeInput {
    pub posted: Rc<RefCell<Vec<(Mode, PlannedEvent)>>>,
    /// Keys a `hold` left down, until a release or `release_all`.
    pub held: Rc<RefCell<Vec<String>>>,
}

impl Input for FakeInput {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn post(&mut self, events: &[PlannedEvent], mode: Mode, target: Option<TargetBinding>) -> Result<&'static str, String> {
        assert_ne!(mode, Mode::DryRun, "dry-run must never reach an input backend");
        self.posted.borrow_mut().extend(events.iter().cloned().map(|e| (mode, e)));
        let mut held = self.held.borrow_mut();
        for e in events {
            match e {
                PlannedEvent::KeyDown { key } if !held.contains(key) => held.push(key.clone()),
                PlannedEvent::KeyUp { key } => held.retain(|k| k != key),
                _ => {}
            }
        }
        Ok(if mode == Mode::Background && target.is_some() { "pid-events" } else { "hid-events" })
    }
    fn release_all(&mut self) -> Vec<String> {
        std::mem::take(&mut *self.held.borrow_mut())
    }
}

#[derive(Default, Clone)]
pub struct FakeProbe {
    pub alive: Rc<RefCell<HashMap<u32, u64>>>,
}

impl ProcessProbe for FakeProbe {
    fn start_time(&self, pid: u32) -> Option<u64> {
        self.alive.borrow().get(&pid).copied()
    }
}

/// User input a test queues; the session drains it like an OS monitor.
#[derive(Default)]
pub struct FakeMonitor {
    pub queue: Rc<RefCell<VecDeque<UserEvent>>>,
}

impl Monitor for FakeMonitor {
    fn poll(&mut self) -> Vec<UserEvent> {
        self.queue.borrow_mut().drain(..).collect()
    }
}

/// Knows three names: "Notepad" (an app), "YouTube" (a site) and
/// "Downloads" (a folder); nothing else is found. Records what it opened.
#[derive(Default)]
pub struct FakeOpener {
    pub opened: Rc<RefCell<Vec<Opened>>>,
}

impl Opener for FakeOpener {
    fn resolve(&mut self, name: &str) -> Result<Opened, String> {
        let (kind, target) = match name.trim().to_lowercase().as_str() {
            "notepad" => ("app", "notepad.exe"),
            "youtube" | "youtube.com" => ("site", "https://www.youtube.com/"),
            "downloads" => ("folder", "C:\\Users\\me\\Downloads"),
            _ => return Err("open_not_found".into()),
        };
        Ok(Opened { kind, target: target.into(), label: name.trim().into() })
    }
    fn launch(&mut self, what: &Opened) -> Result<&'static str, String> {
        self.opened.borrow_mut().push(what.clone());
        Ok("shell")
    }
}

/// Handles to inspect the fakes after they are boxed into `Backends`.
pub struct FakeHandles {
    pub grabs: Rc<RefCell<u32>>,
    pub tree: Rc<RefCell<Vec<AxNode>>>,
    pub acted: Rc<RefCell<Vec<(String, AxAction)>>>,
    pub ax_reads: Rc<RefCell<Vec<TargetBinding>>>,
    pub posted: Rc<RefCell<Vec<(Mode, PlannedEvent)>>>,
    pub held: Rc<RefCell<Vec<String>>>,
    pub alive: Rc<RefCell<HashMap<u32, u64>>>,
    /// Queue user input here; the session reads it before each command.
    pub user_input: Rc<RefCell<VecDeque<UserEvent>>>,
    /// What `open` lines opened (never in a dry run).
    pub opened: Rc<RefCell<Vec<Opened>>>,
}

/// Fake backends. `target` makes the fake capture report frames from that
/// app instance and lists one window for it; it is also alive in the probe.
pub fn backends(target: Option<TargetBinding>) -> (Backends, FakeHandles) {
    let mut capture = FakeCapture::new();
    let probe = FakeProbe::default();
    if let Some(t) = target {
        capture.owner = Some(t);
        capture.windows.push(WindowInfo { owner: t, rect: [100.0, 100.0, 800.0, 500.0], on_screen: true });
        probe.alive.borrow_mut().insert(t.pid, t.start_time);
    }
    let ax = FakeAccessibility::default();
    let input = FakeInput::default();
    let monitor = FakeMonitor::default();
    let opener = FakeOpener::default();
    let handles = FakeHandles {
        grabs: capture.grabs.clone(),
        tree: ax.tree.clone(),
        acted: ax.acted.clone(),
        ax_reads: ax.reads.clone(),
        posted: input.posted.clone(),
        held: input.held.clone(),
        alive: probe.alive.clone(),
        user_input: monitor.queue.clone(),
        opened: opener.opened.clone(),
    };
    (
        Backends {
            capture: Box::new(capture),
            ax: Box::new(ax),
            input: Box::new(input),
            probe: Box::new(probe),
            monitor: Some(Box::new(monitor)),
            open: Some(Box::new(opener)),
        },
        handles,
    )
}
