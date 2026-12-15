//! One client session with the brain: send frames and element tables, run the
//! brain's commands through the mode gate, answer confirmations and queries.
//!
//! Defaults are the safe ones: dry-run mode (plan, post nothing), full-screen
//! capture unless the user picks Private mode, confirmations denied by a
//! client without UI (a client with UI asks the user), Esc twice or the
//! app's Stop ends everything.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::backend::{AxAction, Backends};
use crate::lines::{self, Line};
use crate::media::{self, MediaKind};
use crate::plan::{self, Mapping, PlannedEvent};
use crate::privacy::{self, CaptureScope, FrameGuard, TargetBinding};
use crate::protocol::*;
use crate::safety::{self, ConfirmPolicy, Decision, InputArbiter, UserEvent};
use crate::transport::{Incoming, Transport};

/// Audio the brain takes: 24 kHz PCM16, two minutes at most.
pub const AUDIO_RATE: u32 = 24_000;
const AUDIO_MAX_SAMPLES: usize = AUDIO_RATE as usize * 120;
const AUDIO_CHUNK_SAMPLES: usize = AUDIO_RATE as usize / 2;

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `client` in session.create, e.g. "freefall-windows/0.1".
    pub client_name: String,
    pub mode: Mode,
    pub scope: CaptureScope,
    pub drive_consent: bool,
    pub confirm: ConfirmPolicy,
    /// `conversation` in session.create: the same id in every session of a
    /// run lets a request build on the ones before it (8 to 64 of A-Z a-z
    /// 0-9 _ -). None: each session starts with nothing.
    pub conversation: Option<String>,
}

impl ClientConfig {
    pub fn new(client_name: &str) -> Self {
        ClientConfig {
            client_name: client_name.to_string(),
            mode: Mode::DryRun,
            scope: CaptureScope::FullScreen { display: 1 },
            drive_consent: false,
            confirm: ConfirmPolicy::Deny,
            conversation: None,
        }
    }
}

/// A new conversation id: 32 hex digits from the OS's random seed.
pub fn new_conversation() -> String {
    use std::hash::{BuildHasher, RandomState};
    let a = RandomState::new().hash_one(std::time::SystemTime::now());
    let b = RandomState::new().hash_one(std::process::id());
    format!("{a:016x}{b:016x}")
}

/// Told the screen point an action is about to land on, before it posts:
/// a UI flies its companion there and returns once it has landed.
pub type BeforeAct = Box<dyn FnMut(f64, f64) + Send>;

const KEEP_FRAMES: usize = 16;
const KEEP_TABLES: usize = 8;

pub struct Client<T: Transport> {
    pub cfg: ClientConfig,
    t: T,
    b: Backends,
    started: Instant,
    ids: u64,
    pub session: Option<String>,
    seq: u32,
    frames: VecDeque<(u32, Mapping)>,
    guard: FrameGuard,
    tables: VecDeque<(String, Vec<AxElement>)>,
    last_table: Option<(Vec<AxElement>, [u32; 2])>,
    table_serial: u32,
    arbiter: InputArbiter,
    in_flight: Vec<String>,
    /// The user's input interrupted the current batch of commands.
    interrupted: bool,
    stopped: bool,
    /// Confirmations shown to the user and not answered yet (`ConfirmPolicy::Ask`).
    pending_confirms: Vec<String>,
    /// Local-only notes (never sent to the brain or a model).
    pub log: Vec<String>,
    pub said: Vec<String>,
    pub labels: Vec<String>,
    pub results: Vec<CommandResult>,
    before_act: Option<BeforeAct>,
}

impl<T: Transport> Client<T> {
    pub fn new(cfg: ClientConfig, t: T, b: Backends) -> Self {
        let guard = FrameGuard::new(&cfg.scope);
        Client {
            cfg,
            t,
            b,
            started: Instant::now(),
            ids: 0,
            session: None,
            seq: 0,
            frames: VecDeque::new(),
            guard,
            tables: VecDeque::new(),
            last_table: None,
            table_serial: 0,
            arbiter: InputArbiter::new(),
            in_flight: Vec::new(),
            interrupted: false,
            stopped: false,
            pending_confirms: Vec::new(),
            log: Vec::new(),
            said: Vec::new(),
            labels: Vec::new(),
            results: Vec::new(),
            before_act: None,
        }
    }

    /// Call `f` with where each pointer action or element action lands,
    /// before it posts (dry runs included: they show where they would act).
    pub fn set_before_act(&mut self, f: BeforeAct) {
        self.before_act = Some(f);
    }

    fn about_to_act(&mut self, x: f64, y: f64) -> Result<(), String> {
        let Some(f) = self.before_act.as_mut() else { return Ok(()) };
        f(x, y);
        // That took a moment: Esc twice or the user's hand may have come meanwhile.
        self.poll_user_input()?;
        self.check_not_stopped()
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.ids += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.ids, data);
        self.t.send_text(text)
    }

    fn binding(&self) -> Option<TargetBinding> {
        self.cfg.scope.binding()
    }

    /// Send `session.create` and wait for `session.created`.
    pub fn start(&mut self, timeout: Duration) -> Result<SessionCreated, String> {
        let mut modes = vec![Mode::DryRun];
        if self.cfg.mode != Mode::DryRun {
            modes.push(self.cfg.mode);
        }
        let target_app = match &self.cfg.scope {
            CaptureScope::Private { name, .. } => Some(name.clone()),
            CaptureScope::FullScreen { .. } => None,
        };
        let mut capabilities = vec![CAPABILITIES[0].to_string()];
        if target_app.is_some() {
            capabilities.push(CAPABILITIES[1].to_string()); // element tables need a bound target
        }
        let create = SessionCreate {
            client: self.cfg.client_name.clone(),
            displays: self.b.capture.displays(),
            modes,
            mode: self.cfg.mode,
            input_backend: if self.cfg.mode == Mode::DryRun { "dry-run".into() } else { self.b.input.name().into() },
            target_app,
            capabilities,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            conversation: self.cfg.conversation.clone(),
        };
        self.send(ev::SESSION_CREATE, &create)?;
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(BrainEvent::SessionCreated(c)) = self.pump(deadline - Instant::now())? {
                return Ok(c);
            }
        }
        Err("no session.created from the brain".into())
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send(ev::INPUT_TEXT_APPEND, &json!({ "text": text }))
    }

    /// A spoken request: PCM16 mono at 24 kHz (what the brain transcribes),
    /// sent in half-second pieces, then `input.audio.end`, after which the
    /// brain transcribes it and starts the task. At most two minutes.
    pub fn send_audio(&mut self, pcm: &[i16]) -> Result<(), String> {
        if pcm.len() > AUDIO_MAX_SAMPLES {
            return Err("the recording is longer than two minutes".into());
        }
        for chunk in pcm.chunks(AUDIO_CHUNK_SAMPLES) {
            let bytes: Vec<u8> = chunk.iter().flat_map(|s| s.to_le_bytes()).collect();
            self.t.send_binary(media::encode(MediaKind::AudioIn, self.now(), 0, &bytes))?;
        }
        self.send(ev::INPUT_AUDIO_END, &json!({}))
    }

    /// Capture and send one frame if the scope allows it, then the target's
    /// element table (Private mode). Returns whether a frame was sent.
    pub fn capture_once(&mut self) -> Result<bool, String> {
        if self.stopped || self.guard.tripped().is_some() {
            return Ok(false);
        }
        let display = self.cfg.scope.display();
        let bounds = self.b.capture.display_bounds(display).ok_or("unknown display")?;
        let windows = self.b.capture.windows();
        let plan = match privacy::plan_capture(&self.cfg.scope, bounds, &windows) {
            Ok(p) => p,
            Err(why) => {
                self.log.push(format!("no frame: {why:?}"));
                return Ok(false);
            }
        };
        let frame = match self.b.capture.grab(display, &plan) {
            Ok(f) => f,
            Err(e) => {
                // The window closed, hid or hung between the plan and the
                // grab: no frame this time, and the session goes on.
                self.log.push(format!("no frame: {e}"));
                return Ok(false);
            }
        };
        if !self.guard.allow(frame.owner, self.b.probe.as_ref()) {
            self.log.push(format!("capture stopped: {}", self.guard.tripped().unwrap_or("guard")));
            return Ok(false);
        }
        self.seq += 1;
        let seq = self.seq;
        let size = [frame.width, frame.height];
        self.t.send_binary(media::encode(MediaKind::ScreenFrame, self.now(), seq, &frame.jpeg))?;
        let private = plan.keep.is_some();
        let meta = FrameMeta {
            seq,
            width: frame.width,
            height: frame.height,
            display,
            scale: frame.width as f64 / plan.region[2],
            changed_rect: None,
            region: private.then_some(plan.region),
            windows: plan.windows,
        };
        self.send(ev::FRAME_META, &meta)?;
        self.frames.push_back((seq, Mapping { region: plan.region, frame: size }));
        while self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        if let Some(target) = self.binding() {
            self.send_table(target, seq, plan.region, size)?;
        }
        Ok(true)
    }

    fn send_table(&mut self, target: TargetBinding, seq: u32, region: [f64; 4], size: [u32; 2]) -> Result<(), String> {
        let tree = self.b.ax.tree(target, region, size)?;
        let (elements, truncated) = privacy::element_table(&tree, target, size);
        if self.last_table.as_ref() == Some(&(elements.clone(), size))
            && let Some((table, _)) = self.tables.back()
        {
            let table = table.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements { table, frame_seq: seq, frame: size, elements: None, truncated: None, unchanged: Some(true) },
            );
        }
        self.table_serial += 1;
        let table = format!("t{}", self.table_serial);
        self.tables.push_back((table.clone(), elements.clone()));
        while self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.last_table = Some((elements.clone(), size));
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table,
                frame_seq: seq,
                frame: size,
                elements: Some(elements),
                truncated: truncated.then_some(true),
                unchanged: None,
            },
        )
    }

    /// Receive and handle at most one message.
    pub fn pump(&mut self, timeout: Duration) -> Result<Option<BrainEvent>, String> {
        let text = match self.t.recv(timeout)? {
            None | Some(Incoming::Binary(_)) => return Ok(None), // agent voice: not in this skeleton
            Some(Incoming::Closed) => return Err("brain closed the session".into()),
            Some(Incoming::Text(t)) => t,
        };
        let event = BrainEvent::parse(&text)?;
        self.handle(&event)?;
        Ok(Some(event))
    }

    fn handle(&mut self, event: &BrainEvent) -> Result<(), String> {
        match event {
            BrainEvent::SessionCreated(c) => self.session = Some(c.session.clone()),
            BrainEvent::Label(l) => self.labels.push(l.label.clone()),
            BrainEvent::Say(s) => self.said.push(s.text.clone()),
            BrainEvent::Error(e) => self.log.push(format!("brain error {}: {}", e.code, e.message)),
            BrainEvent::Commands(c) => {
                self.in_flight = c.cmds.iter().map(|c| c.cmd_id.clone()).collect();
                self.interrupted = false;
                let results: Vec<CommandResult> = c.cmds.iter().map(|c| self.execute(c)).collect();
                self.in_flight.clear();
                self.results.extend(results.iter().cloned());
                self.send(ev::COMMAND_RESULTS, &CommandResults { results })?;
            }
            BrainEvent::ConfirmRequest(r) if self.cfg.confirm == ConfirmPolicy::Ask && !self.stopped => {
                // The caller shows it; the brain waits for reply_confirm.
                self.pending_confirms.push(r.confirm_id.clone());
                self.log.push(format!("confirm asked: {}", r.summary));
            }
            BrainEvent::ConfirmRequest(r) => {
                let approved = self.cfg.confirm == ConfirmPolicy::Approve && !self.stopped;
                self.log.push(format!("confirm {:?}: {}", approved, r.summary));
                self.send(ev::CONFIRM_REPLY, &ConfirmReply { confirm_id: r.confirm_id.clone(), approved })?;
            }
            BrainEvent::AxQuery(q) => {
                // Only the bound target's elements; without one, nothing (no other app is read).
                let (elements, frame) = match (self.binding(), self.frames.back().map(|(_, m)| *m)) {
                    (Some(target), Some(m)) => match self.b.ax.tree(target, m.region, m.frame) {
                        Ok(tree) => (privacy::element_table(&tree, target, m.frame).0, Some(m.frame)),
                        // The app is busy or gone: no elements this time, and the session goes on.
                        Err(e) => {
                            self.log.push(format!("no elements: {e}"));
                            (Vec::new(), Some(m.frame))
                        }
                    },
                    _ => (Vec::new(), None),
                };
                let app = match &self.cfg.scope {
                    CaptureScope::Private { name, .. } => Some(name.clone()),
                    CaptureScope::FullScreen { .. } => None,
                };
                self.send(ev::AX_RESULT, &AxResult { query_id: q.query_id.clone(), app, elements, frame })?;
            }
            BrainEvent::TaskUpdated(_) | BrainEvent::Other(_) => {}
        }
        Ok(())
    }

    fn execute(&mut self, c: &WireCommand) -> CommandResult {
        let outcome = self.run(c);
        let at = self.now();
        match outcome {
            Ok(observed) => CommandResult { cmd_id: c.cmd_id.clone(), ok: true, at, error: None, observed: Some(observed) },
            Err(error) => CommandResult { cmd_id: c.cmd_id.clone(), ok: false, at, error: Some(error), observed: None },
        }
    }

    fn run(&mut self, c: &WireCommand) -> Result<Value, String> {
        self.poll_user_input()?;
        self.check_not_stopped()?;
        let line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if let Line::Wait { ms } = line {
            if self.cfg.mode != Mode::DryRun {
                self.wait(Duration::from_millis(ms))?;
            }
            return Ok(json!({ "via": "noop" }));
        }
        if !line.posts_input() {
            return Ok(json!({ "via": "noop" }));
        }
        let target = self.binding();
        safety::check_mode(self.cfg.mode, c.mode, self.cfg.drive_consent, target.is_some())?;
        if let Line::Open { name } = &line {
            return self.run_open(name, target.is_some());
        }
        if line.is_element() {
            return self.run_element(c, &line);
        }
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        let mapping = self.frames.iter().find(|(s, _)| *s == seq).map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let events = plan::plan(&line, &mapping)?;
        let first = events.iter().find_map(|e| match e {
            PlannedEvent::MouseMove { x, y } => Some((*x, *y)),
            _ => None,
        });
        if let Some((x, y)) = first {
            self.about_to_act(x, y)?;
        }
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        let via = self.b.input.post(&events, self.cfg.mode, target)?;
        Ok(json!({ "via": via }))
    }

    /// `open "name"`: no pointer, no keys. A dry run only finds it; drive
    /// opens it in front of the user. A session bound to one app opens
    /// nothing else. The brain hears the kind (app, site or folder), never
    /// what this computer has installed.
    fn run_open(&mut self, name: &str, bound: bool) -> Result<Value, String> {
        if bound {
            return Err("off_target_app".into());
        }
        let opener = self.b.open.as_mut().ok_or("open_unavailable")?;
        let what = opener.resolve(name)?;
        self.log.push(format!("open {} {}", what.kind, what.label));
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "open": what.kind }));
        }
        let via = opener.launch(&what)?;
        Ok(json!({ "via": via, "open": what.kind }))
    }

    fn run_element(&mut self, c: &WireCommand, line: &Line) -> Result<Value, String> {
        let target = self.binding().ok_or("no_target_app")?;
        let r = c.element.as_ref().ok_or("bad_command: element line without a table")?;
        let n = match line {
            Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } => *n,
            _ => unreachable!(),
        };
        if n != r.n {
            return Err("bad_command: element id differs from the table reference".into());
        }
        let (_, table) = self.tables.iter().find(|(t, _)| *t == r.table).ok_or("stale_target")?;
        let el = table.iter().find(|e| e.n == Some(n)).cloned().ok_or("stale_target")?;
        // Re-read: the element must still be there with the same role, name and frame.
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let tree = self.b.ax.tree(target, m.region, m.frame)?;
        let (now, _) = privacy::element_table(&tree, target, m.frame);
        let same = |e: &AxElement| {
            e.role == el.role
                && (e.title.as_ref(), e.label.as_ref(), e.placeholder.as_ref(), e.id.as_ref())
                    == (el.title.as_ref(), el.label.as_ref(), el.placeholder.as_ref(), el.id.as_ref())
                && (e.x - el.x).abs() <= 1
                && (e.y - el.y).abs() <= 1
                && (e.w - el.w).abs() <= 1
                && (e.h - el.h).abs() <= 1
        };
        let current = now.into_iter().find(same).ok_or("stale_target")?;
        let action = match line {
            Line::PressElement { .. } => AxAction::Press,
            Line::FocusElement { .. } => AxAction::Focus,
            Line::TypeElement { text, .. } => AxAction::Insert(text.clone()),
            _ => unreachable!(),
        };
        if current.enabled == Some(false) && action != AxAction::Focus {
            return Err("element_disabled".into());
        }
        if let Ok((x, y)) = m.to_global(current.x + current.w / 2, current.y + current.h / 2) {
            self.about_to_act(x, y)?;
        }
        let read_back = json!({ "role": current.role, "title": current.title, "label": current.label });
        if self.cfg.mode == Mode::DryRun {
            let verb = match action {
                AxAction::Press => "press",
                AxAction::Focus => "focus",
                AxAction::Insert(_) => "insert",
            };
            return Ok(json!({ "via": "dry-run", "planned": [format!("ax {verb} #{n}")], "element": read_back }));
        }
        let via = self.b.ax.act(target, &current, &action)?;
        Ok(json!({ "via": via, "element": read_back }))
    }

    fn check_not_stopped(&self) -> Result<(), String> {
        if self.stopped {
            return Err("bad_command: stopped by the user".into());
        }
        if self.interrupted {
            return Err("bad_command: interrupted by the user's input".into());
        }
        Ok(())
    }

    /// `wait MS`, watching the user's input so Esc twice ends it early.
    fn wait(&mut self, d: Duration) -> Result<(), String> {
        let end = Instant::now() + d;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(50)));
            self.poll_user_input()?;
            self.check_not_stopped()?;
        }
    }

    /// Read the OS input monitor and act on what the user did. Call it often
    /// while the session runs; commands call it before they act.
    pub fn poll_user_input(&mut self) -> Result<Decision, String> {
        let Some(events) = self.b.monitor.as_mut().map(|m| m.poll()) else { return Ok(Decision::Ignore) };
        let mut strongest = Decision::Ignore;
        for e in events {
            match self.on_user_event(e)? {
                Decision::KillAll => strongest = Decision::KillAll,
                Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                _ => {}
            }
        }
        Ok(strongest)
    }

    /// Feed one user input event from the OS monitor. Esc twice stops the
    /// session for good; other user input NACKs what is in flight, except in
    /// Background mode, where the user keeps working in other apps.
    pub fn on_user_event(&mut self, e: UserEvent) -> Result<Decision, String> {
        let busy = self.cfg.mode != Mode::Background && !self.in_flight.is_empty();
        let d = self.arbiter.observe(e, busy);
        match d {
            Decision::Ignore => {}
            Decision::Interrupt => self.halt(NackScope::UserInput)?,
            Decision::KillAll => self.halt(NackScope::Escape)?,
        }
        Ok(d)
    }

    /// The app's Stop button: the same as Esc twice.
    pub fn user_stop(&mut self) -> Result<(), String> {
        if self.stopped {
            return Ok(());
        }
        self.halt(NackScope::Escape)
    }

    /// Answer a confirmation `pump` handed over (`ConfirmPolicy::Ask`).
    /// After a stop, every answer is no.
    pub fn reply_confirm(&mut self, confirm_id: &str, approved: bool) -> Result<(), String> {
        let at = self.pending_confirms.iter().position(|id| id == confirm_id).ok_or("no such confirmation is open")?;
        self.pending_confirms.remove(at);
        let approved = approved && !self.stopped;
        self.log.push(format!("confirm {approved:?} by the user"));
        self.send(ev::CONFIRM_REPLY, &ConfirmReply { confirm_id: confirm_id.to_string(), approved })
    }

    /// The user took over (`UserInput`) or stopped everything (`Escape`):
    /// release what the agent holds, NACK what is in flight, and on a stop
    /// deny every open confirmation.
    fn halt(&mut self, scope: NackScope) -> Result<(), String> {
        if scope == NackScope::Escape {
            self.stopped = true;
        } else {
            self.interrupted = true;
        }
        let released = self.b.input.release_all();
        let nack = InputNack { scope, cmd_ids: self.in_flight.clone(), released };
        self.send(ev::INPUT_NACK, &nack)?;
        if scope == NackScope::Escape {
            for confirm_id in std::mem::take(&mut self.pending_confirms) {
                self.send(ev::CONFIRM_REPLY, &ConfirmReply { confirm_id, approved: false })?;
            }
        }
        Ok(())
    }

    /// `client.state` with the pointer and held keys. `frontmost` is the
    /// frontmost app instance; only the target's name is ever sent.
    pub fn send_state(&mut self, held: Vec<String>, pointer: Point, frontmost: Option<TargetBinding>) -> Result<(), String> {
        let state = ClientState {
            held,
            frontmost_app: privacy::frontmost_for_wire(frontmost, &self.cfg.scope),
            pointer,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
        };
        self.send(ev::CLIENT_STATE, &state)
    }
}
