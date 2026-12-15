//! A whole client session against a scripted brain in memory, with the fake
//! OS backends. Nothing on this machine is captured or touched.

use std::time::{Duration, Instant};

use freefall_client_core::fakes::{self, FakeHandles};
use freefall_client_core::media;
use freefall_client_core::privacy::{AxNode, CaptureScope, TargetBinding};
use freefall_client_core::protocol::*;
use freefall_client_core::safety::{ConfirmPolicy, Decision, UserEvent, UserEventKind};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_client_core::{Client, ClientConfig};
use serde_json::{Value, json};

const APP: TargetBinding = TargetBinding { pid: 4242, start_time: 1 };
const T: Duration = Duration::from_millis(200);

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
    /// The next text event from the client (binary frames are returned as `media`).
    fn next(&mut self) -> (String, Value) {
        match self.0.recv(T).unwrap().expect("client sent nothing") {
            Incoming::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                (v["type"].as_str().unwrap().to_string(), v["data"].clone())
            }
            Incoming::Binary(b) => {
                let (kind, _, seq, _) = media::decode(&b).unwrap();
                ("media".into(), json!({"kind": kind as u8, "seq": seq}))
            }
            Incoming::Closed => panic!("closed"),
        }
    }
    fn expect(&mut self, kind: &str) -> Value {
        let (k, d) = self.next();
        assert_eq!(k, kind, "{d}");
        d
    }
    fn idle(&mut self) -> bool {
        self.0.recv(Duration::from_millis(20)).unwrap().is_none()
    }
}

fn session(mode: Mode, private: bool) -> (Client<MemTransport>, Brain, FakeHandles) {
    session_with(mode, private, |_| {})
}

fn session_with(mode: Mode, private: bool, set: impl FnOnce(&mut ClientConfig)) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(private.then_some(APP));
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = mode;
    if private {
        cfg.scope = CaptureScope::Private { display: 1, binding: APP, name: "FixtureApp".into() };
    }
    set(&mut cfg);
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    let create = brain.expect("session.create");
    assert_eq!(create["mode"], json!(mode.as_str()));
    (c, brain, handles)
}

fn command(brain: &mut Brain, c: &mut Client<MemTransport>, cmds: Value) -> Vec<Value> {
    brain.say("computer.commands", json!({ "cmds": cmds }));
    c.pump(T).unwrap();
    brain.expect("computer.command.results")["results"].as_array().unwrap().clone()
}

fn button(title: &str, rect: [i64; 4], enabled: bool) -> AxNode {
    AxNode { role: "button".into(), title: Some(title.into()), enabled, owner: Some(APP), rect, ..Default::default() }
}

#[test]
fn full_screen_dry_run_plans_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    assert_eq!(brain.expect("media")["seq"], json!(1));
    let meta = brain.expect("media.frame.meta");
    assert_eq!((meta["width"].clone(), meta.get("region")), (json!(1280), None));
    assert!(brain.idle(), "no element table without a bound target");
    let r = command(&mut brain, &mut c, json!([
        {"cmd_id": "c1", "line": "click 640 360", "frame_seq": 1, "mode": "dry-run"},
        {"cmd_id": "c2", "line": "type \"hello\"", "frame_seq": 1, "mode": "dry-run"},
        {"cmd_id": "c3", "line": "say \"hi\"", "frame_seq": 1, "mode": "dry-run"},
        {"cmd_id": "c4", "line": "click 640 360", "frame_seq": 99, "mode": "dry-run"},
        {"cmd_id": "c5", "line": "click 640 360", "frame_seq": 1, "mode": "drive"},
        {"cmd_id": "c6", "line": "press #1", "frame_seq": 1, "mode": "dry-run", "element": {"table": "t1", "n": 1}},
    ]));
    assert_eq!(r[0]["observed"]["via"], json!("dry-run"));
    assert_eq!(r[0]["observed"]["planned"], json!(["mouse_move 640.5 360.5", "mouse_down left", "mouse_up left"]));
    assert_eq!(r[1]["observed"]["planned"], json!(["unicode 5 chars"]));
    assert_eq!(r[2]["observed"]["via"], json!("noop"));
    assert_eq!(r[3]["error"], json!("no_frame_mapping"));
    assert!(r[4]["error"].as_str().unwrap().starts_with("bad_command: mode drive"));
    assert_eq!(r[5]["error"], json!("no_target_app"));
    assert!(h.posted.borrow().is_empty(), "dry-run never posts");
    assert!(h.ax_reads.borrow().is_empty(), "no app is read without a target");
}

#[test]
fn confirmations_are_denied_and_queries_never_read_other_apps() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert_eq!(c.cfg.confirm, ConfirmPolicy::Deny);
    brain.say("confirm.request", json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "press return (send)", "countdown_s": 60}));
    c.pump(T).unwrap();
    assert_eq!(brain.expect("confirm.reply"), json!({"confirm_id": "k1", "approved": false}));
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    assert_eq!(brain.expect("ax.result"), json!({"query_id": "q1", "app": null, "elements": []}));
    assert!(h.ax_reads.borrow().is_empty());
}

#[test]
fn a_ui_answers_confirmations_and_its_stop_denies_the_open_ones() {
    let (mut c, mut brain, _) = session_with(Mode::DryRun, false, |cfg| cfg.confirm = ConfirmPolicy::Ask);
    brain.say("confirm.request", json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "press return (send)", "countdown_s": 10}));
    assert!(matches!(c.pump(T).unwrap(), Some(BrainEvent::ConfirmRequest(r)) if r.confirm_id == "k1"));
    assert!(brain.idle(), "nothing is answered before the user answers");
    c.reply_confirm("k1", true).unwrap();
    assert_eq!(brain.expect("confirm.reply"), json!({"confirm_id": "k1", "approved": true}));
    assert!(c.reply_confirm("k1", true).is_err(), "answered once");
    assert!(c.reply_confirm("k9", true).is_err(), "only what the brain asked");

    brain.say("confirm.request", json!({"confirm_id": "k2", "summary": "delete the file", "countdown_s": 10}));
    c.pump(T).unwrap();
    c.user_stop().unwrap();
    assert_eq!(brain.expect("computer.input.nack"), json!({"scope": "escape", "cmd_ids": [], "released": []}));
    assert_eq!(brain.expect("confirm.reply"), json!({"confirm_id": "k2", "approved": false}));
    assert!(c.stopped());
    brain.say("confirm.request", json!({"confirm_id": "k3", "summary": "send", "countdown_s": 10}));
    c.pump(T).unwrap();
    assert_eq!(brain.expect("confirm.reply"), json!({"confirm_id": "k3", "approved": false}), "denied at once after a stop");
    c.user_stop().unwrap();
    assert!(brain.idle(), "a second stop sends nothing");
}

#[test]
fn taking_over_releases_what_the_agent_holds_in_drive_mode() {
    let (mut c, mut brain, h) = session_with(Mode::Drive, false, |cfg| cfg.drive_consent = true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "c1", "line": "hold shift", "frame_seq": 1, "mode": "drive"}]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    assert_eq!(*h.held.borrow(), ["shift"]);
    h.user_input.borrow_mut().push_back(UserEvent { kind: UserEventKind::MouseDown, tag: 0, t: 1.0 });
    brain.say("computer.commands", json!({"cmds": [{"cmd_id": "c2", "line": "click 10 10", "frame_seq": 1, "mode": "drive"}]}));
    c.pump(T).unwrap();
    assert_eq!(brain.expect("computer.input.nack"), json!({"scope": "user-input", "cmd_ids": ["c2"], "released": ["shift"]}));
    assert_eq!(brain.expect("computer.command.results")["results"][0]["ok"], json!(false));
    assert!(h.held.borrow().is_empty());

    // Without the user's consent, drive mode posts nothing.
    let (mut c, mut brain, h) = session(Mode::Drive, false);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "drive"}]));
    assert_eq!(r[0]["error"], json!("bad_command: drive needs consent"));
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn open_is_found_in_a_dry_run_opened_in_drive_and_never_leaves_a_bound_app() {
    // A dry run finds it and opens nothing. No frame is needed: there is no point.
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    let r = command(&mut brain, &mut c, json!([
        {"cmd_id": "c1", "line": "open \"YouTube\"", "mode": "dry-run"},
        {"cmd_id": "c2", "line": "open \"Downloads\"", "mode": "dry-run"},
        {"cmd_id": "c3", "line": "open \"Nothing Like It\"", "mode": "dry-run"},
    ]));
    assert_eq!(r[0]["observed"], json!({"via": "dry-run", "open": "site"}), "the brain hears the kind only");
    assert_eq!(r[1]["observed"], json!({"via": "dry-run", "open": "folder"}));
    assert_eq!(r[2]["error"], json!("open_not_found"));
    assert!(h.opened.borrow().is_empty(), "a dry run opens nothing");
    assert!(c.log.iter().any(|l| l == "open site YouTube"), "{:?}", c.log);

    // Drive opens it in front, with the user's consent only, and posts no input.
    let (mut c, mut brain, h) = session_with(Mode::Drive, false, |cfg| cfg.drive_consent = true);
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "c1", "line": "open \"notepad\"", "mode": "drive"}]));
    assert_eq!(r[0]["observed"], json!({"via": "shell", "open": "app"}));
    assert_eq!(h.opened.borrow()[0].target, "notepad.exe");
    assert!(h.posted.borrow().is_empty(), "no pointer, no keys");
    let (mut c, mut brain, h) = session(Mode::Drive, false);
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "c1", "line": "open \"notepad\"", "mode": "drive"}]));
    assert_eq!(r[0]["error"], json!("bad_command: drive needs consent"));
    assert!(h.opened.borrow().is_empty());

    // A session bound to one app opens nothing else.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "c1", "line": "open \"notepad\"", "mode": "background"}]));
    assert_eq!(r[0]["error"], json!("off_target_app"));
    assert!(h.opened.borrow().is_empty());

    // A client without an opener says so.
    let (client_end, brain_end) = mem_pair();
    let (mut backends, _) = fakes::backends(None);
    backends.open = None;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(ClientConfig::new("freefall-test/0.1"), client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    brain.expect("session.create");
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "c1", "line": "open \"notepad\"", "mode": "dry-run"}]));
    assert_eq!(r[0]["error"], json!("open_unavailable"));
}

#[test]
fn private_background_session_acts_on_the_target_without_the_pointer() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    h.tree.borrow_mut().extend([button("Search", [600, 300, 80, 30], true), button("Later", [100, 100, 80, 30], false)]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["region"], json!([92.0, 92.0, 816.0, 516.0]));
    assert_eq!(meta["windows"], json!(1));
    let table = brain.expect("ax.elements");
    assert_eq!(table["table"], json!("t1"));
    assert_eq!(table["elements"][0]["title"], json!("Search"));
    assert_eq!(table["elements"][1]["enabled"], json!(false));
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    assert_eq!(brain.expect("ax.elements")["unchanged"], json!(true));

    let el = |n| json!({"table": "t1", "n": n});
    let r = command(&mut brain, &mut c, json!([
        {"cmd_id": "c1", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)},
        {"cmd_id": "c2", "line": "type #1 \"Jev\"", "frame_seq": 2, "mode": "background", "element": el(1)},
        {"cmd_id": "c3", "line": "press #2", "frame_seq": 2, "mode": "background", "element": el(2)},
        {"cmd_id": "c4", "line": "press #1", "frame_seq": 2, "mode": "background", "element": {"table": "t9", "n": 1}},
        {"cmd_id": "c5", "line": "click 10 10", "frame_seq": 2, "mode": "background"},
    ]));
    assert_eq!(r[0]["observed"]["via"], json!("ax-press"));
    assert_eq!(r[1]["observed"]["via"], json!("ax-insert"));
    assert_eq!(r[2]["error"], json!("element_disabled"));
    assert_eq!(r[3]["error"], json!("stale_target"));
    assert_eq!(r[4]["observed"]["via"], json!("pid-events"));
    assert_eq!(h.acted.borrow().len(), 2);
    assert!(h.posted.borrow().iter().all(|(m, _)| *m == Mode::Background));

    // The element moved: the old table no longer holds.
    h.tree.borrow_mut()[0].rect = [10, 10, 80, 30];
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "c6", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)}]));
    assert_eq!(r[0]["error"], json!("stale_target"));
    // Queries answer with the target's elements only.
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    let res = brain.expect("ax.result");
    assert_eq!(res["app"], json!("FixtureApp"));
    assert_eq!(res["elements"].as_array().unwrap().len(), 2);
    assert!(h.ax_reads.borrow().iter().all(|b| *b == APP));
}

#[test]
fn private_capture_stops_for_good_when_the_pid_is_reused() {
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    h.alive.borrow_mut().insert(APP.pid, 999); // same pid, another process
    assert!(!c.capture_once().unwrap());
    h.alive.borrow_mut().insert(APP.pid, APP.start_time);
    assert!(!c.capture_once().unwrap(), "latched");
    assert!(brain.idle(), "nothing sent after the guard tripped");
    assert_eq!(*h.grabs.borrow(), 2);
    assert!(c.log.iter().any(|l| l.contains("pid was reused")));
}

#[test]
fn escape_twice_nacks_and_stops_every_later_command() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let esc = |t| UserEvent { kind: UserEventKind::KeyDown { escape: true }, tag: 0, t };
    assert_eq!(c.on_user_event(esc(1.0)).unwrap(), Decision::Ignore);
    assert_eq!(c.on_user_event(esc(1.4)).unwrap(), Decision::KillAll);
    assert_eq!(brain.expect("computer.input.nack"), json!({"scope": "escape", "cmd_ids": [], "released": []}));
    assert!(c.stopped());
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "background"}]));
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.posted.borrow().is_empty());
    assert!(!c.capture_once().unwrap());
}

#[test]
fn monitor_input_interrupts_the_batch_except_in_background_mode() {
    // Dry-run: the agent is busy, the user's click NACKs the batch and fails the rest of it.
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    c.capture_once().unwrap();
    while !brain.idle() {}
    h.user_input.borrow_mut().push_back(UserEvent { kind: UserEventKind::MouseDown, tag: 0, t: 1.0 });
    brain.say("computer.commands", json!({"cmds": [
        {"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "dry-run"},
        {"cmd_id": "c2", "line": "click 20 20", "frame_seq": 1, "mode": "dry-run"}]}));
    c.pump(T).unwrap();
    assert_eq!(brain.expect("computer.input.nack"), json!({"scope": "user-input", "cmd_ids": ["c1", "c2"], "released": []}));
    let r = brain.expect("computer.command.results")["results"].clone();
    assert_eq!((r[0]["ok"].clone(), r[1]["ok"].clone()), (json!(false), json!(false)), "{r}");
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "c3", "line": "click 10 10", "frame_seq": 1, "mode": "dry-run"}]));
    assert_eq!(r[0]["ok"], json!(true), "the next batch runs again");

    // Background: the user keeps working in other apps; only Esc twice counts.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    h.user_input.borrow_mut().push_back(UserEvent { kind: UserEventKind::MouseDown, tag: 0, t: 1.0 });
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "background"}]));
    assert_eq!(r[0]["ok"], json!(true));
    let esc = |t| UserEvent { kind: UserEventKind::KeyDown { escape: true }, tag: 0, t };
    h.user_input.borrow_mut().extend([esc(2.0), esc(2.3)]);
    brain.say("computer.commands", json!({"cmds": [{"cmd_id": "c2", "line": "click 10 10", "frame_seq": 1, "mode": "background"}]}));
    c.pump(T).unwrap();
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    assert_eq!(brain.expect("computer.command.results")["results"][0]["ok"], json!(false));
    assert!(c.stopped());
    assert_eq!(h.posted.borrow().len(), 3, "only the first click was posted");
}

#[test]
fn wait_waits_when_acting_and_not_in_dry_run() {
    let (mut c, mut brain, _) = session(Mode::Background, true);
    let t0 = Instant::now();
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "w", "line": "wait 300", "mode": "background"}]));
    assert!(t0.elapsed() >= Duration::from_millis(300));
    assert_eq!(r[0]["observed"]["via"], json!("noop"));
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let t0 = Instant::now();
    let r = command(&mut brain, &mut c, json!([{"cmd_id": "w", "line": "wait 5000", "mode": "dry-run"}]));
    assert!(t0.elapsed() < Duration::from_millis(1000) && r[0]["ok"] == json!(true));
}

#[test]
fn client_state_never_names_another_app() {
    let (mut c, mut brain, _) = session(Mode::DryRun, true);
    let other = TargetBinding { pid: 7, start_time: 7 };
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(other)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], Value::Null);
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(APP)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], json!("FixtureApp"));
}

#[test]
fn a_spoken_request_is_sent_as_audio_then_ended() {
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let pcm: Vec<i16> = (0..30_000).map(|i| (i % 200) as i16 - 100).collect();
    c.send_audio(&pcm).unwrap();
    let mut got = Vec::new();
    loop {
        match brain.0.recv(T).unwrap().expect("client sent nothing") {
            Incoming::Binary(b) => {
                let (kind, _, _, payload) = media::decode(&b).unwrap();
                assert_eq!(kind, media::MediaKind::AudioIn);
                got.extend(payload.chunks(2).map(|p| i16::from_le_bytes([p[0], p[1]])));
            }
            Incoming::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                assert_eq!((v["type"].clone(), v["data"].clone()), (json!("input.audio.end"), json!({})));
                break;
            }
            Incoming::Closed => panic!("closed"),
        }
    }
    assert_eq!(got, pcm, "every sample, in order, little endian");
    assert!(c.send_audio(&vec![0; 24_000 * 121]).is_err(), "the brain keeps two minutes at most");
}

#[test]
fn a_ui_hears_where_each_action_lands_before_it_posts() {
    use std::sync::{Arc, Mutex};
    let (mut c, mut brain, h) = session(Mode::Background, true);
    h.tree.borrow_mut().push(button("Search", [600, 300, 80, 30], true));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    c.set_before_act(Box::new(move |x, y| log.lock().unwrap().push((x, y))));
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    let table = brain.expect("ax.elements");
    let region: Vec<f64> = meta["region"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    let (w, h_px) = (meta["width"].as_f64().unwrap(), meta["height"].as_f64().unwrap());
    let global = |px: f64, py: f64| (region[0] + (px + 0.5) * region[2] / w, region[1] + (py + 0.5) * region[3] / h_px);
    let e = &table["elements"][0];
    let (ex, ey) = (e["x"].as_i64().unwrap() + e["w"].as_i64().unwrap() / 2, e["y"].as_i64().unwrap() + e["h"].as_i64().unwrap() / 2);
    let r = command(&mut brain, &mut c, json!([
        {"cmd_id": "c1", "line": "press #1", "frame_seq": 1, "mode": "background", "element": {"table": "t1", "n": 1}},
        {"cmd_id": "c2", "line": "type \"x\"", "frame_seq": 1, "mode": "background"},
        {"cmd_id": "c3", "line": "click 10 10", "frame_seq": 1, "mode": "background"},
    ]));
    assert!(r.iter().all(|x| x["ok"] == json!(true)), "{r:?}");
    let got = seen.lock().unwrap().clone();
    let want = [global(ex as f64, ey as f64), global(10.0, 10.0)];
    assert_eq!(got.len(), 2, "{got:?}");
    for (g, w) in got.iter().zip(want) {
        assert!((g.0 - w.0).abs() < 1e-6 && (g.1 - w.1).abs() < 1e-6, "{got:?} vs {want:?}");
    }
}
