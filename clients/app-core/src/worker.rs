//! The app's session thread. For each request it makes sure a brain runs,
//! opens a session with it, sends the request, runs the brain's commands
//! through the core client, and reports what happens. It never touches the
//! window: commands come in on a channel, events go out through `emit`.
//!
//! One session per request: the input hooks run only while a task does, and
//! the scope (which app, which display) is the one of that request.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use freefall_client_core::privacy::{self, CaptureScope};
use freefall_client_core::protocol::{BrainEvent, Mode};
use freefall_client_core::safety::{ConfirmPolicy, Decision};
use freefall_client_core::session::{Client, ClientConfig};
use freefall_client_core::transport::Transport;

use super::settings::Settings;
use super::text::{Text, fill};
use crate::AppBackends;

/// A frame this often while a task runs, and one right after each batch.
const FRAME_EVERY: Duration = Duration::from_millis(700);
const PUMP: Duration = Duration::from_millis(50);
/// The brain lists the new task at once; past this, it did not take the request.
const START_TIMEOUT: Duration = Duration::from_secs(20);
const SESSION_TIMEOUT: Duration = Duration::from_secs(5);
/// A confirmation waits at most this long for the user; no answer is no.
pub const CONFIRM_MAX_S: u32 = 10;

/// What the user asked for.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// Typed words.
    Text(String),
    /// Spoken: 24 kHz mono PCM16. The brain transcribes it and starts the
    /// task with what it heard.
    Voice(Vec<i16>),
}

#[derive(Debug, Clone)]
pub struct Ask {
    pub input: Input,
    pub settings: Settings,
    /// The app in front when the user asked: pid and name.
    pub app: Option<(u32, String)>,
}

#[derive(Debug)]
pub enum Cmd {
    Ask(Ask),
    Stop,
    Confirm { id: String, approved: bool },
    Quit,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ev {
    /// Getting ready (the brain, the session), in words.
    Status(String),
    /// What the brain heard the user say: the task it starts.
    Heard(String),
    /// The brain's label for what it does now: Thinking, Working, Paused,
    /// Waiting for you.
    Label(String),
    Said(String),
    /// A command from the brain failed.
    Failed {
        line: String,
        error: String,
    },
    Confirm {
        id: String,
        summary: String,
        seconds: u32,
    },
    /// The request is over: no task runs now.
    Finished(Outcome),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done,
    /// It ended badly or never started: why, in words.
    Failed(String),
    Stopped(String),
}

/// A brain to connect to.
#[derive(Debug, Clone, PartialEq)]
pub struct BrainAt {
    pub url: String,
    /// The owner token this app gave a brain it started (core `owner.rs`):
    /// its sessions prove it, so that brain lets them use Drive and leaves
    /// confirmations to this app. None for a brain someone else started.
    pub owner_token: Option<String>,
    /// Changes whenever the brain behind `url` started anew.
    pub generation: u64,
}

/// Starts the brain for a request's settings, or names one that runs.
pub trait Brain {
    /// The brain for `s`. `status` shows progress; `cancel` set means the
    /// user gave up waiting.
    fn ensure(&mut self, s: &Settings, status: &mut dyn FnMut(&str), cancel: &AtomicBool) -> Result<BrainAt, String>;
    /// Stop the brain this launcher started, if any.
    fn shutdown(&mut self);
}

/// Opens the session's transport to a brain's URL.
pub type Connect<T> = Box<dyn FnMut(&str) -> Result<T, String> + Send>;

/// Shows where an action is about to land (screen pixels) and returns when
/// the user has seen it: the companion flies there first.
pub type Fly = Arc<dyn Fn(f64, f64) + Send + Sync>;

/// The backends for one request: its mode, and the process of the app that
/// was in front when the user asked (Background mode binds that app).
pub type MakeBackends = Box<dyn FnMut(Mode, Option<u32>) -> Result<AppBackends, String> + Send>;

pub struct Parts<T> {
    /// The client's name in session.create, `freefall-windows/0.1` or
    /// `freefall-linux/0.3`: the brain picks its platform's prompt from the
    /// part before the "/" (`platform_of`).
    pub client_name: &'static str,
    pub text: &'static Text,
    pub brain: Box<dyn Brain + Send>,
    pub connect: Connect<T>,
    pub backends: MakeBackends,
    pub emit: Box<dyn Fn(Ev) + Send>,
    /// Set by the window on Stop or Quit, so a slow start gives up. The
    /// window clears it before it sends a request.
    pub cancel: Arc<AtomicBool>,
    /// Whether the input monitor stopped because the OS no longer showed the
    /// user's input to it (Windows: `hooks::lost`), rather than for Esc twice.
    /// Linux never loses it: `|| false`.
    pub input_lost: fn() -> bool,
    pub fly: Option<Fly>,
}

/// Serve requests until Quit or until the window goes away.
pub fn run<T: Transport>(mut p: Parts<T>, rx: Receiver<Cmd>) {
    // Tasks the brain finished: it lists every task it ever had.
    let mut finished = HashSet::new();
    // Whether the user was told that Show only mode only previews.
    let mut told_preview = false;
    // One conversation for the app's run: each request's session names it,
    // so the brain shows the planner what the requests before it did.
    let conversation = freefall_client_core::session::new_conversation();
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Ask(ask) => {
                if run_task(&mut p, &mut finished, &mut told_preview, &conversation, ask, &rx) {
                    break;
                }
            }
            Cmd::Quit => break,
            Cmd::Stop | Cmd::Confirm { .. } => {}
        }
    }
    p.brain.shutdown();
}

/// True when the window asked to quit meanwhile.
fn quit_waiting(rx: &Receiver<Cmd>) -> bool {
    loop {
        match rx.try_recv() {
            Ok(Cmd::Quit) | Err(TryRecvError::Disconnected) => return true,
            Ok(_) => {}
            Err(TryRecvError::Empty) => return false,
        }
    }
}

/// One request, from the brain's start to the task's end. True: quit.
fn run_task<T: Transport>(
    p: &mut Parts<T>,
    finished: &mut HashSet<String>,
    told_preview: &mut bool,
    conversation: &str,
    ask: Ask,
    rx: &Receiver<Cmd>,
) -> bool {
    let t = p.text;
    let spoken = matches!(ask.input, Input::Voice(_));
    let preview = ask.settings.effective_mode() == Mode::DryRun;
    let mut c = match open(p, &ask, conversation) {
        Ok(c) => c,
        Err(why) => {
            // What came in while it started belongs to this request; drop it
            // before saying it ended, so a request sent after that is served.
            let quit = quit_waiting(rx);
            let cancelled = p.cancel.load(Ordering::SeqCst);
            (p.emit)(Ev::Finished(if cancelled {
                Outcome::Stopped(t.cancelled.into())
            } else {
                Outcome::Failed(why)
            }));
            return quit;
        }
    };
    let stopped = |c: &Client<T>, input_lost: fn() -> bool| -> Option<Outcome> {
        c.stopped()
            .then(|| Outcome::Stopped(if input_lost() { t.stopped_lost } else { t.stopped }.into()))
    };
    let asked = Instant::now();
    let mut last_frame = Instant::now();
    let mut current: Option<String> = None;
    let mut why: Option<String> = None;
    let mut took_over = false;
    // Each command's line, for its failure message. A batch's results come
    // in over several pumps when it waits; `read` counts those seen.
    let mut lines: HashMap<String, String> = HashMap::new();
    let mut read = c.results.len();
    loop {
        loop {
            match rx.try_recv() {
                Ok(Cmd::Stop) => {
                    let _ = c.user_stop();
                    (p.emit)(Ev::Finished(Outcome::Stopped(t.stopped.into())));
                    return false;
                }
                Ok(Cmd::Quit) | Err(TryRecvError::Disconnected) => {
                    let _ = c.user_stop();
                    return true;
                }
                Ok(Cmd::Confirm { id, approved }) => {
                    let _ = c.reply_confirm(&id, approved);
                }
                Ok(Cmd::Ask(_)) => {} // one request at a time
                Err(TryRecvError::Empty) => break,
            }
        }
        if c.poll_user() == Ok(Decision::KillAll) || c.stopped() {
            (p.emit)(Ev::Finished(
                stopped(&c, p.input_lost).unwrap_or(Outcome::Stopped(t.stopped.into())),
            ));
            return false;
        }
        let event = match c.pump(PUMP) {
            Ok(e) => e,
            // An event this client does not know (a newer brain): skip it.
            Err(e) if e.starts_with("unknown event") || e.starts_with("bad ") => None,
            Err(e) => {
                (p.emit)(Ev::Finished(
                    stopped(&c, p.input_lost).unwrap_or(Outcome::Failed(fill(t.brain_lost, &[&e]))),
                ));
                return false;
            }
        };
        match event {
            // The brain listens between tasks; this app listens itself.
            Some(BrainEvent::Label(l)) if l.label != "Listening" && !l.label.is_empty() => {
                (p.emit)(Ev::Label(l.label));
            }
            Some(BrainEvent::Say(s)) => (p.emit)(Ev::Said(s.text)),
            Some(BrainEvent::Commands(batch)) => {
                lines.extend(batch.cmds.iter().map(|c| (c.cmd_id.clone(), c.line.clone())));
                // Show the brain what the batch did.
                let _ = c.capture_once();
                last_frame = Instant::now();
            }
            Some(BrainEvent::ConfirmRequest(r)) => {
                let seconds = (r.countdown_s.ceil().max(1.0) as u32).min(CONFIRM_MAX_S);
                (p.emit)(Ev::Confirm {
                    id: r.confirm_id,
                    summary: r.summary,
                    seconds,
                });
            }
            Some(BrainEvent::Error(e)) => {
                let message = t.brain_error(&e.code, &e.message);
                if current.is_none() {
                    (p.emit)(Ev::Finished(Outcome::Failed(message)));
                    return false;
                }
                why = Some(message);
            }
            Some(BrainEvent::TaskUpdated(u)) => {
                let id = u.task_id.to_string();
                match u.state.as_str() {
                    "active" if current.is_none() && !finished.contains(&id) => {
                        current = Some(id);
                        if spoken {
                            (p.emit)(Ev::Heard(u.title.clone()));
                        }
                    }
                    "done" | "stopped" => {
                        let ours = current.as_deref() == Some(id.as_str());
                        finished.insert(id);
                        if ours {
                            let outcome = if took_over {
                                Outcome::Stopped(t.took_over.into())
                            } else if u.state == "done" && why.is_none() {
                                // Once per run: what Show only did, and how to let it act.
                                let previewed = c
                                    .results
                                    .iter()
                                    .any(|r| r.ok && r.observed.as_ref().is_some_and(|o| o["via"] == "dry-run"));
                                if preview && previewed && !*told_preview {
                                    *told_preview = true;
                                    (p.emit)(Ev::Said(t.shown_only.into()));
                                }
                                Outcome::Done
                            } else {
                                Outcome::Failed(fill(t.ended_badly, &[why.as_deref().unwrap_or(t.stopped)]))
                            };
                            (p.emit)(Ev::Finished(outcome));
                            return false;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        for r in c.results[read..].iter().filter(|r| !r.ok) {
            let error = r.error.clone().unwrap_or_default();
            if error.contains("interrupted by the user") {
                // Esc twice ends the request below; the user's own hand on
                // the mouse or the keyboard is a takeover.
                took_over |= !c.stopped();
            } else if !error.contains("stopped by the user") {
                let line = lines.get(&r.cmd_id).cloned().unwrap_or_default();
                (p.emit)(Ev::Failed { line, error });
            }
        }
        read = c.results.len();
        if let Some(outcome) = stopped(&c, p.input_lost) {
            (p.emit)(Ev::Finished(outcome));
            return false;
        }
        if last_frame.elapsed() >= FRAME_EVERY {
            let _ = c.capture_once();
            last_frame = Instant::now();
        }
        if current.is_none() && asked.elapsed() > START_TIMEOUT {
            // Spoken: most likely it heard nothing it could act on.
            (p.emit)(Ev::Finished(Outcome::Failed(
                if spoken { t.not_heard } else { t.no_answer }.into(),
            )));
            return false;
        }
    }
}

/// The brain, the backends, the scope, the session: everything up to the
/// request being sent.
fn open<T: Transport>(p: &mut Parts<T>, ask: &Ask, conversation: &str) -> Result<Client<T>, String> {
    let t = p.text;
    let s = &ask.settings;
    if s.vendor().endpoint && s.endpoint.trim().is_empty() {
        return Err(t.no_endpoint.into());
    }
    if s.model().is_empty() {
        return Err(t.no_model.into());
    }
    let mode = s.effective_mode();
    if mode == Mode::Drive && !s.drive_allowed {
        return Err(t.drive_off.into());
    }
    let emit = &p.emit;
    let brain = p.brain.ensure(s, &mut |m| emit(Ev::Status(m.to_string())), &p.cancel)?;
    (p.emit)(Ev::Status(t.connecting.into()));
    let mut backends = (p.backends)(mode, ask.app.as_ref().map(|(pid, _)| *pid))?;
    if mode != Mode::DryRun && backends.monitor.is_none() {
        return Err(t.no_monitor.into());
    }
    let capture = &mut backends.core.capture;
    let displays = capture.displays();
    let windows = capture.windows();
    let app = ask
        .app
        .as_ref()
        .and_then(|(pid, name)| Some((capture.find_target(&format!("pid:{pid}")).ok()?, name)));
    let display = app
        .as_ref()
        .and_then(|(binding, _)| privacy::private_display(*binding, &displays, &windows))
        .or(displays.first().map(|d| d.id))
        .unwrap_or(1);
    let scope = match (mode, app) {
        (Mode::Background, Some((binding, name))) => CaptureScope::Private {
            display,
            binding,
            name: name.clone(),
        },
        (Mode::Background, None) => return Err(t.need_app.into()),
        _ => CaptureScope::FullScreen { display },
    };
    let mut cfg = ClientConfig::new(p.client_name);
    cfg.mode = mode;
    cfg.scope = scope;
    cfg.drive_consent = mode == Mode::Drive && s.drive_allowed;
    cfg.confirm = ConfirmPolicy::Ask;
    cfg.conversation = Some(conversation.to_string());
    cfg.owner_token = brain.owner_token;
    let transport = (p.connect)(&brain.url).map_err(|e| fill(t.brain_unreachable, &[&e]))?;
    let mut c = backends.client(cfg, transport);
    if let Some(fly) = p.fly.clone() {
        c.set_before_act(Box::new(move |x, y| fly(x, y)));
    }
    c.start(SESSION_TIMEOUT).map_err(|e| fill(t.brain_unreachable, &[&e]))?;
    // The keys the user asked with are not a takeover.
    let _ = c.poll_user();
    let _ = c.capture_once();
    match &ask.input {
        Input::Text(text) => c.send_text(text),
        Input::Voice(pcm) => c.send_audio(pcm),
    }
    .map_err(|e| fill(t.brain_lost, &[&e]))?;
    (p.emit)(Ev::Label("Thinking".into()));
    Ok(c)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver, Sender};

    use freefall_client_core::fakes;
    use freefall_client_core::privacy::TargetBinding;
    use freefall_client_core::transport::{Incoming, MemTransport, mem_pair};
    use serde_json::{Value, json};

    use super::*;
    use crate::text::PT;

    const T: Duration = Duration::from_secs(3);
    const CLIENT_NAME: &str = "freefall-windows/0.1";
    const APP: TargetBinding = TargetBinding {
        pid: 4242,
        start_time: 1,
    };

    struct FakeBrain(Result<BrainAt, String>);

    impl Brain for FakeBrain {
        fn ensure(&mut self, _: &Settings, status: &mut dyn FnMut(&str), _: &AtomicBool) -> Result<BrainAt, String> {
            status(PT.starting_brain);
            self.0.clone()
        }
        fn shutdown(&mut self) {}
    }

    /// The brain end of one session.
    struct Peer(MemTransport);

    impl Peer {
        fn say(&mut self, kind: &str, data: Value) {
            let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
            self.0.send_text(env.to_string()).unwrap();
        }
        /// Skip frames and other events until one of `kind` arrives.
        fn expect(&mut self, kind: &str) -> Value {
            let end = Instant::now() + T;
            while Instant::now() < end {
                match self.0.recv(Duration::from_millis(50)).unwrap() {
                    Some(Incoming::Text(text)) => {
                        let v: Value = serde_json::from_str(&text).unwrap();
                        if v["type"] == kind {
                            return v["data"].clone();
                        }
                    }
                    Some(Incoming::Closed) => panic!("closed while waiting for {kind}"),
                    _ => {}
                }
            }
            panic!("no {kind}");
        }
    }

    struct Rig {
        tx: Sender<Cmd>,
        events: Receiver<Ev>,
        peers: Receiver<MemTransport>,
        /// What each request asked the backends for: its mode and app.
        made: Receiver<(Mode, Option<u32>)>,
        thread: std::thread::JoinHandle<()>,
    }

    impl Rig {
        fn new(brain: Result<(String, u64), String>, target: Option<TargetBinding>) -> Rig {
            Rig::with_fly(brain, target, None)
        }

        fn with_fly(brain: Result<(String, u64), String>, target: Option<TargetBinding>, fly: Option<Fly>) -> Rig {
            let brain = brain.map(|(url, generation)| BrainAt {
                url,
                owner_token: None,
                generation,
            });
            Rig::with_brain(brain, target, fly)
        }

        fn with_brain(brain: Result<BrainAt, String>, target: Option<TargetBinding>, fly: Option<Fly>) -> Rig {
            let (tx, rx) = mpsc::channel();
            let (ev_tx, events) = mpsc::channel();
            let (peer_tx, peers) = mpsc::channel();
            let (made, made_rx) = mpsc::channel();
            let parts = Parts {
                client_name: CLIENT_NAME,
                text: &PT,
                brain: Box::new(FakeBrain(brain)),
                connect: Box::new(move |_url: &str| {
                    let (client, brain) = mem_pair();
                    peer_tx.send(brain).map_err(|e| e.to_string())?;
                    Ok(client)
                }),
                backends: Box::new(move |mode, pid| {
                    let _ = made.send((mode, pid));
                    Ok(AppBackends {
                        core: fakes::backends(target).0,
                        monitor: Some(fakes::monitor().0),
                        opener: Some(Box::new(fakes::FakeOpener::default())),
                    })
                }),
                emit: Box::new(move |e| {
                    let _ = ev_tx.send(e);
                }),
                cancel: Arc::new(AtomicBool::new(false)),
                input_lost: || false,
                fly,
            };
            let thread = std::thread::spawn(move || run(parts, rx));
            Rig {
                tx,
                events,
                peers,
                made: made_rx,
                thread,
            }
        }

        fn ask(&self, text: &str, mode: Mode, app: bool) {
            let settings = Settings {
                mode,
                drive_allowed: true,
                ..Settings::default()
            };
            let app = app.then(|| (APP.pid, "FixtureApp".to_string()));
            self.tx
                .send(Cmd::Ask(Ask {
                    input: Input::Text(text.into()),
                    settings,
                    app,
                }))
                .unwrap();
        }

        fn speak(&self, pcm: Vec<i16>) {
            let settings = Settings {
                mode: Mode::DryRun,
                ..Settings::default()
            };
            self.tx
                .send(Cmd::Ask(Ask {
                    input: Input::Voice(pcm),
                    settings,
                    app: None,
                }))
                .unwrap();
        }

        /// The brain end of the next session, after session.create.
        fn session(&self) -> (Peer, Value) {
            let mut peer = Peer(self.peers.recv_timeout(T).expect("no session"));
            let create = peer.expect("session.create");
            peer.say("session.created", json!({"session": "s_1", "brain": "freefall/test"}));
            (peer, create)
        }

        /// Events until (and with) the first that matches.
        fn until(&self, done: impl Fn(&Ev) -> bool) -> Vec<Ev> {
            let mut seen = Vec::new();
            loop {
                let e = self
                    .events
                    .recv_timeout(T)
                    .unwrap_or_else(|_| panic!("stuck after {seen:?}"));
                let last = done(&e);
                seen.push(e);
                if last {
                    return seen;
                }
            }
        }

        fn quit(self) {
            self.tx.send(Cmd::Quit).unwrap();
            self.thread.join().unwrap();
        }
    }

    fn finished(e: &Ev) -> bool {
        matches!(e, Ev::Finished(_))
    }

    #[test]
    fn a_request_runs_to_the_end_of_its_task() {
        let rig = Rig::new(Ok(("ws://brain".into(), 1)), None);
        rig.ask("open the menu", Mode::DryRun, false);
        let (mut b, create) = rig.session();
        assert_eq!(
            (create["mode"].clone(), create["client"].clone()),
            (json!("dry-run"), json!(CLIENT_NAME))
        );
        assert_eq!(
            create["platform"],
            json!("windows"),
            "the brain plans for the client's OS"
        );
        assert_eq!(rig.made.try_recv().ok(), Some((Mode::DryRun, None)));
        let conversation = create["conversation"].as_str().unwrap_or_default().to_string();
        assert_eq!(conversation.len(), 32, "{create}");
        assert_eq!(b.expect("input.text.append")["text"], json!("open the menu"));
        // An old task in the list, then ours.
        b.say(
            "task.updated",
            json!({"task_id": 7, "state": "done", "title": "earlier"}),
        );
        b.say(
            "task.updated",
            json!({"task_id": 8, "state": "active", "title": "open the menu"}),
        );
        b.say("computer.label.updated", json!({"label": "Clicking Menu"}));
        b.say("some.future.event", json!({}));
        b.say(
            "computer.commands",
            json!({"cmds": [
                {"cmd_id": "c1", "line": "click 10 20", "frame_seq": 1, "mode": "dry-run"},
                {"cmd_id": "c2", "line": "click 1 1", "frame_seq": 99, "mode": "dry-run"},
            ]}),
        );
        let results = b.expect("computer.command.results")["results"].clone();
        assert_eq!(
            (results[0]["ok"].clone(), results[1]["ok"].clone()),
            (json!(true), json!(false))
        );
        b.say("say", json!({"text": "Abri o menu."}));
        b.say(
            "task.updated",
            json!({"task_id": 8, "state": "done", "title": "open the menu"}),
        );
        let seen = rig.until(finished);
        assert_eq!(seen.first(), Some(&Ev::Status(PT.starting_brain.into())));
        assert!(seen.contains(&Ev::Label("Thinking".into())));
        assert!(seen.contains(&Ev::Label("Clicking Menu".into())));
        assert!(
            !seen.iter().any(|e| matches!(e, Ev::Heard(_))),
            "typed: nothing to hear"
        );
        assert!(seen.contains(&Ev::Failed {
            line: "click 1 1".into(),
            error: "no_frame_mapping".into()
        }));
        assert!(seen.contains(&Ev::Said("Abri o menu.".into())));
        assert_eq!(seen.last(), Some(&Ev::Finished(Outcome::Done)));

        // The next request opens a new session in the same conversation, so
        // the brain shows it what this one did; task 8 is not taken for it.
        rig.ask("again", Mode::DryRun, false);
        let (mut b, again) = rig.session();
        assert_eq!(again["conversation"], json!(conversation));
        b.expect("input.text.append");
        b.say(
            "task.updated",
            json!({"task_id": 8, "state": "done", "title": "open the menu"}),
        );
        b.say("error", json!({"code": "dry_run_only", "message": "scripted"}));
        assert_eq!(
            rig.until(finished).last(),
            Some(&Ev::Finished(Outcome::Failed(PT.demo_dry_run.into())))
        );
        rig.quit();
    }

    #[test]
    fn a_brain_this_app_started_gets_the_owner_proof_and_drive_with_open() {
        use freefall_client_core::owner::{Role, proof};
        let token = "ab".repeat(32);
        let at = BrainAt {
            url: "ws://brain".into(),
            owner_token: Some(token.clone()),
            generation: 1,
        };
        let rig = Rig::with_brain(Ok(at), None, None);
        rig.ask("abre o bloco de notas", Mode::Drive, false);
        let mut b = Peer(rig.peers.recv_timeout(T).expect("no session"));
        let create = b.expect("session.create");
        let nonce = create["owner_nonce"].as_str().expect("no owner nonce").to_string();
        assert_eq!(create["owner_proof"], json!(proof(&token, Role::App, &nonce)));
        assert!(
            !create.to_string().contains(&token),
            "the token never crosses the socket"
        );
        assert_eq!(
            (create["mode"].clone(), create["drive_consent"].clone()),
            (json!("drive"), json!(true))
        );
        assert!(
            create["capabilities"].as_array().unwrap().contains(&json!("open")),
            "{create}"
        );
        let answer = proof(&token, Role::Brain, &nonce);
        b.say(
            "session.created",
            json!({"session": "s_1", "brain": "freefall/test", "owner_proof": answer}),
        );
        b.expect("input.text.append");
        b.say(
            "task.updated",
            json!({"task_id": 3, "state": "active", "title": "abre o bloco de notas"}),
        );
        b.say(
            "task.updated",
            json!({"task_id": 3, "state": "done", "title": "abre o bloco de notas"}),
        );
        assert_eq!(rig.until(finished).last(), Some(&Ev::Finished(Outcome::Done)));
        rig.quit();
    }

    #[test]
    fn show_only_says_once_that_it_was_a_preview_and_how_to_let_it_act() {
        let rig = Rig::new(Ok(("ws://brain".into(), 1)), None);
        for round in 0..2 {
            rig.ask("abre o youtube", Mode::DryRun, false);
            let (mut b, _) = rig.session();
            b.expect("input.text.append");
            let id = 10 + round;
            b.say(
                "task.updated",
                json!({"task_id": id, "state": "active", "title": "abre o youtube"}),
            );
            b.say(
                "computer.commands",
                json!({"cmds": [{"cmd_id": "c1", "line": "open \"youtube\"", "mode": "dry-run"}]}),
            );
            let r = b.expect("computer.command.results")["results"][0].clone();
            assert_eq!(
                r["observed"],
                json!({"via": "dry-run", "planned": ["open"], "open": "site"}),
                "{r}"
            );
            b.say(
                "task.updated",
                json!({"task_id": id, "state": "done", "title": "abre o youtube"}),
            );
            let seen = rig.until(finished);
            assert_eq!(
                seen.contains(&Ev::Said(PT.shown_only.into())),
                round == 0,
                "once: {seen:?}"
            );
            assert_eq!(seen.last(), Some(&Ev::Finished(Outcome::Done)));
        }
        rig.quit();
    }

    #[test]
    fn stop_and_confirmations_reach_the_brain() {
        let rig = Rig::new(Ok(("ws://brain".into(), 1)), None);
        rig.ask("send it", Mode::DryRun, false);
        let (mut b, _) = rig.session();
        b.expect("input.text.append");
        b.say(
            "task.updated",
            json!({"task_id": 1, "state": "active", "title": "send it"}),
        );
        b.say(
            "confirm.request",
            json!({"confirm_id": "k1", "summary": "press return (send)", "countdown_s": 60}),
        );
        let seen = rig.until(|e| matches!(e, Ev::Confirm { .. }));
        assert_eq!(
            seen.last(),
            Some(&Ev::Confirm {
                id: "k1".into(),
                summary: "press return (send)".into(),
                seconds: 10
            })
        );
        rig.tx
            .send(Cmd::Confirm {
                id: "k1".into(),
                approved: true,
            })
            .unwrap();
        assert_eq!(b.expect("confirm.reply"), json!({"confirm_id": "k1", "approved": true}));
        b.say(
            "confirm.request",
            json!({"confirm_id": "k2", "summary": "delete", "countdown_s": 3}),
        );
        rig.until(|e| matches!(e, Ev::Confirm { .. }));
        rig.tx.send(Cmd::Stop).unwrap();
        assert_eq!(b.expect("computer.input.nack")["scope"], json!("escape"));
        assert_eq!(
            b.expect("confirm.reply"),
            json!({"confirm_id": "k2", "approved": false})
        );
        assert_eq!(
            rig.until(finished).last(),
            Some(&Ev::Finished(Outcome::Stopped(PT.stopped.into())))
        );
        rig.quit();
    }

    #[test]
    fn requests_that_cannot_start_say_why() {
        let rig = Rig::new(Err("sem Python".into()), None);
        rig.ask("x", Mode::DryRun, false);
        assert_eq!(
            rig.until(finished).last(),
            Some(&Ev::Finished(Outcome::Failed("sem Python".into())))
        );
        rig.quit();

        // Background mode acts in one app: without one, nothing starts.
        let rig = Rig::new(Ok(("ws://brain".into(), 1)), None);
        rig.ask("x", Mode::Background, false);
        assert_eq!(
            rig.until(finished).last(),
            Some(&Ev::Finished(Outcome::Failed(PT.need_app.into())))
        );
        rig.tx
            .send(Cmd::Ask(Ask {
                input: Input::Text("x".into()),
                settings: Settings::default(),
                app: None,
            }))
            .unwrap();
        assert_eq!(
            rig.until(finished).last(),
            Some(&Ev::Finished(Outcome::Failed(PT.drive_off.into())))
        );
        rig.quit();

        // With the app, the session is bound to it.
        let rig = Rig::new(Ok(("ws://brain".into(), 1)), Some(APP));
        rig.ask("x", Mode::Background, true);
        let (mut b, create) = rig.session();
        assert_eq!(rig.made.try_recv().ok(), Some((Mode::Background, Some(APP.pid))));
        assert_eq!(
            (create["mode"].clone(), create["target_app"].clone()),
            (json!("background"), json!("FixtureApp"))
        );
        b.expect("input.text.append");
        b.say("task.updated", json!({"task_id": 3, "state": "active", "title": "x"}));
        b.say(
            "error",
            json!({"code": "agent", "message": "Task ended without verification"}),
        );
        b.say("task.updated", json!({"task_id": 3, "state": "stopped", "title": "x"}));
        let end = fill(PT.ended_badly, &["Task ended without verification"]);
        assert_eq!(rig.until(finished).last(), Some(&Ev::Finished(Outcome::Failed(end))));
        rig.quit();
    }

    #[test]
    fn a_spoken_request_goes_as_audio_and_the_brain_says_what_it_heard() {
        let rig = Rig::new(Ok(("ws://brain".into(), 1)), None);
        let pcm: Vec<i16> = (0..30_000).map(|i| ((i % 200) as i16 - 100) * 50).collect();
        rig.speak(pcm.clone());
        let (mut b, _) = rig.session();
        let mut audio = Vec::new();
        let end = Instant::now() + T;
        loop {
            assert!(Instant::now() < end, "no input.audio.end");
            match b.0.recv(Duration::from_millis(50)).unwrap() {
                Some(Incoming::Binary(bytes)) => {
                    let (kind, _, _, payload) = freefall_client_core::media::decode(&bytes).unwrap();
                    if kind == freefall_client_core::media::MediaKind::AudioIn {
                        audio.extend(payload.chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]])));
                    }
                }
                Some(Incoming::Text(text)) => {
                    let v: Value = serde_json::from_str(&text).unwrap();
                    assert_ne!(v["type"], json!("input.text.append"));
                    if v["type"] == json!("input.audio.end") {
                        break;
                    }
                }
                _ => {}
            }
        }
        assert_eq!(audio, pcm);
        b.say("computer.label.updated", json!({"label": "Listening"}));
        b.say(
            "task.updated",
            json!({"task_id": 4, "state": "active", "title": "abra o menu"}),
        );
        b.say(
            "task.updated",
            json!({"task_id": 4, "state": "done", "title": "abra o menu"}),
        );
        let seen = rig.until(finished);
        assert!(seen.contains(&Ev::Heard("abra o menu".into())), "{seen:?}");
        assert!(!seen.contains(&Ev::Label("Listening".into())));
        assert_eq!(seen.last(), Some(&Ev::Finished(Outcome::Done)));

        // It could not make out the words.
        rig.speak(vec![1; 9_000]);
        let (mut b, _) = rig.session();
        b.expect("input.audio.end");
        b.say(
            "error",
            json!({"code": "audio", "message": "Cannot transcribe or start task"}),
        );
        assert_eq!(
            rig.until(finished).last(),
            Some(&Ev::Finished(Outcome::Failed(PT.voice_failed.into())))
        );
        rig.quit();
    }

    #[test]
    fn the_companion_flies_to_each_spot_before_the_action() {
        let spots = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = spots.clone();
        let fly: Fly = Arc::new(move |x, y| log.lock().unwrap().push((x.round(), y.round())));
        let rig = Rig::with_fly(Ok(("ws://brain".into(), 1)), None, Some(fly));
        rig.ask("click it", Mode::DryRun, false);
        let (mut b, _) = rig.session();
        b.expect("input.text.append");
        b.say(
            "task.updated",
            json!({"task_id": 1, "state": "active", "title": "click it"}),
        );
        b.say(
            "computer.commands",
            json!({"cmds": [
                {"cmd_id": "c1", "line": "click 10 20", "frame_seq": 1, "mode": "dry-run"},
                {"cmd_id": "c2", "line": "type \"hi\"", "frame_seq": 1, "mode": "dry-run"},
            ]}),
        );
        b.expect("computer.command.results");
        assert_eq!(spots.lock().unwrap().len(), 1, "only the click lands somewhere");
        b.say(
            "task.updated",
            json!({"task_id": 1, "state": "done", "title": "click it"}),
        );
        rig.until(finished);
        rig.quit();
    }
}
