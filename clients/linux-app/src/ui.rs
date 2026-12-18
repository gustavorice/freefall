//! The app's main loop. This thread owns the X connection: the Drop's
//! window, the talk keys, clicks on the Drop and its menu, the microphone
//! while the user speaks, and the worker's events. The worker
//! ([`freefall_app_core::worker`]) runs the brain and the sessions; small
//! threads ask Drive mode's question, open the browser, and serve the
//! Settings page. Nothing here waits on them: their answers come back on
//! channels, and every pass of the loop looks.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freefall_app_core::brain::Launcher;
use freefall_app_core::drop::{self, Button, Menu, MenuItem, Model, Out, P, Rect, State, Style};
use freefall_app_core::settings::Settings;
use freefall_app_core::text::{Text, fill};
use freefall_app_core::voice::{self, Empty};
use freefall_app_core::worker::{self, Ask, Cmd, Ev, Fly, Input, Outcome, Parts};
use freefall_client_core::protocol::Mode;
use freefall_client_core::transport::WsTransport;
use freefall_linux::display::{self, DisplayServer};

use crate::backends;
use crate::fonts::SystemFonts;
use crate::keys::KeyFile;
use crate::mic::Recorder;
use crate::open::real::{found, launch_uri, quiet};
use crate::overlay::{Nav, Overlay, Talk, XEvent};
use crate::page::{Change, Hooks, Page};
use crate::single::{self, Asked};
use crate::text::{self, Extra};
use crate::xdg;

/// How long the worker waits for the Drop to land before it acts anyway.
const FLY_WAIT: Duration = Duration::from_millis(2500);
/// How long Quit waits for the worker to stop the brain.
const QUIT_WAIT: Duration = Duration::from_secs(4);
/// The Drop's body takes clicks this far around its centre, in points: the
/// drop that shows, and a little more.
const BODY: f64 = 12.0;

/// Where the worker asks the Drop to fly: a token, the spot, and who waits.
type Flight = (u64, f64, f64, Sender<()>);
static FLIGHTS: Mutex<Vec<Flight>> = Mutex::new(Vec::new());
static NEXT_FLIGHT: AtomicU64 = AtomicU64::new(1);

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

/// The settings, shared with the Settings page's thread.
struct Store {
    s: Settings,
    file: PathBuf,
}

impl Store {
    fn save(&self) -> Result<(), String> {
        let io = |e: std::io::Error| format!("{}: {e}", self.file.display());
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        std::fs::write(&self.file, self.s.to_text()).map_err(io)
    }
}

fn lock(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(|p| p.into_inner())
}

/// A key saved in Settings, else one set where the app started.
fn read_key(keys: &KeyFile, name: &str) -> Option<String> {
    keys.read(name)
        .or_else(|| env(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()))
}

/// The microphone while the user speaks.
struct Recording {
    rec: Recorder,
    /// Started with a click on the Drop: another click sends.
    by_click: bool,
    /// Looks in a row that found the talk keys up.
    ups: u8,
}

/// What waits for Drive mode's question.
enum Pending {
    /// A request, with the app that was in front when it was made.
    Ask(Input, Option<(u32, String)>),
    Mode(Mode),
}

/// Answers from the app's small threads.
enum Note {
    /// Drive mode's question: yes, no, or None when no box could be shown.
    Consent(Option<bool>),
    /// The Settings page opened in the browser (true), or not; its address.
    Opened(bool, String),
}

/// What a menu item does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    /// A hint: nothing.
    None,
    Mode(Mode),
    Settings,
    Stop,
    Quit,
}

/// What took clicks in the frame on the screen.
#[derive(Default)]
struct Hits {
    buttons: Vec<(Button, Rect)>,
    body: Option<Rect>,
    menu: Option<Rect>,
}

impl Hits {
    fn button_at(&self, q: P) -> Option<Button> {
        self.buttons.iter().find(|(_, r)| r.contains(q)).map(|(b, _)| *b)
    }
}

struct App {
    t: &'static Text,
    x: &'static Extra,
    store: Arc<Mutex<Store>>,
    keys: KeyFile,
    overlay: Overlay,
    fonts: SystemFonts,
    model: Model,
    clock: Instant,
    talk: Talk,
    rec: Option<Recording>,
    /// Requests sent, and requests the worker finished: one `Finished` each.
    asked: u64,
    finished: u64,
    tx: Sender<Cmd>,
    events: Receiver<Ev>,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    /// The worker waits on these until its spot's flight lands.
    landing: HashMap<u64, Sender<()>>,
    /// The last window in front that was not ours, a panel or the desktop:
    /// its id, its process and the app's name.
    prev: Option<(u32, u32, String)>,
    pointer: P,
    moved_at: f64,
    last_paint: f64,
    /// The Drop at rest was drawn at this scale: the window can stay as is.
    rest_painted: Option<f64>,
    hits: Hits,
    /// The monitor the Drop is on, and its work area.
    screen: (Rect, Rect),
    screen_at: f64,
    /// Pixels per point (`Xft.dpi`).
    scale: f64,
    /// What each item of the open menu does, and the one the arrows chose.
    menu_actions: Vec<Action>,
    menu_sel: Option<usize>,
    page: Option<Page>,
    /// Later starts of the app.
    others: Receiver<Asked>,
    /// A newer build taking over waits until this is dropped: the talk keys
    /// are free then.
    handover: Option<Sender<()>>,
    notes_tx: Sender<Note>,
    notes: Receiver<Note>,
    /// Drive mode's question is on the screen.
    asking: bool,
    pending: Option<Pending>,
    quit: bool,
    fullscreen: bool,
    fullscreen_at: f64,
    checked_at: f64,
    raised_at: f64,
}

/// Run the app until the user quits it (or a newer one takes over). The
/// process's exit code.
pub fn run() -> i32 {
    let (t, x) = text::for_locale(&xdg::locale(&env));
    report_panics(xdg::data_dir(&env));
    if env("DISPLAY").is_none_or(|d| d.is_empty()) {
        tell(x.no_display, true);
        return 1;
    }
    // One app per session: a second start shows the first, and exits.
    let Ok(listener) = single::claim() else {
        return 0;
    };
    let (others_tx, others) = channel();
    single::listen(listener, others_tx);
    let mut app = match App::open(t, x, others) {
        Ok(app) => app,
        Err(e) => {
            tell(&e, true);
            return 1;
        }
    };
    app.run();
    0
}

impl App {
    /// The window, the keys, the worker, and the Drop in its corner.
    fn open(t: &'static Text, x: &'static Extra, others: Receiver<Asked>) -> Result<App, String> {
        let config = xdg::config_dir(&env);
        let file = config.join("settings.txt");
        let s = std::fs::read_to_string(&file)
            .map(|text| Settings::parse(&text))
            .unwrap_or_default();
        let keys = KeyFile::new(config.join("keys"));
        let mut overlay = Overlay::open()?;
        let fonts = SystemFonts::new()?;
        // On Wayland, XWayland shows no keys pressed in Wayland apps: the
        // Drop takes a click instead.
        let wayland = display::detect(&env) == DisplayServer::Wayland;
        let talk = if wayland { Talk::Nothing } else { overlay.grab_talk() };

        // The worker: brain, session and backends, off this thread.
        let (tx, rx) = channel::<Cmd>();
        let (etx, events) = channel::<Ev>();
        let cancel = Arc::new(AtomicBool::new(false));
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from))
            .unwrap_or_default();
        let brain_keys = keys.clone();
        let mut launcher = Launcher::new(
            t,
            Box::new(move |name: &str| read_key(&brain_keys, name)),
            &[],
            exe_dir.clone(),
            xdg::data_dir(&env),
            |url| WsTransport::connect(url, Duration::from_millis(500)).is_ok(),
        );
        launcher.bundled = bundled_python(&exe_dir);
        let fly: Fly = Arc::new(|x, y| {
            let token = NEXT_FLIGHT.fetch_add(1, Ordering::SeqCst);
            let (done, landed) = channel();
            if let Ok(mut f) = FLIGHTS.lock() {
                f.push((token, x, y, done));
            }
            let _ = landed.recv_timeout(FLY_WAIT);
        });
        let parts = Parts {
            client_name: crate::CLIENT_NAME,
            text: t,
            brain: Box::new(launcher),
            connect: Box::new(|url: &str| WsTransport::connect(url, Duration::from_secs(5))),
            backends: Box::new(backends::make),
            emit: Box::new(move |ev| {
                let _ = etx.send(ev);
            }),
            cancel: cancel.clone(),
            input_lost: || false,
            fly: Some(fly),
        };
        let worker = std::thread::Builder::new()
            .name("freefall-worker".into())
            .spawn(move || worker::run(parts, rx))
            .map_err(|e| e.to_string())?;

        let scale = overlay.scale();
        let (main, main_work) = overlay
            .monitors()
            .first()
            .copied()
            .ok_or("the X server shows no screen")?;
        let pointer = overlay.pointer();
        let mut model = Model::new(pointer, scale, 0.0, t.drop);
        model.set_home(drop::home_in(main_work, main, scale));
        model.reduce_motion = reduce_motion();
        // Hello: how to talk to it, and where its menu is, long enough to be
        // read after a start.
        let how = match talk {
            Talk::CtrlSpace => t.hint,
            Talk::CtrlShiftSpace => t.hotkey_taken,
            Talk::Nothing if wayland => x.click_hint,
            Talk::Nothing => t.hotkey_none,
        };
        model.say_for(&sentences(how, x.right_click), 0.0, 9.0);
        let needs_key =
            s.brain_url.trim().is_empty() && s.vendor().key_env.is_some_and(|n| read_key(&keys, n).is_none());
        let prev = overlay.front();
        let (notes_tx, notes) = channel();
        let mut app = App {
            t,
            x,
            store: Arc::new(Mutex::new(Store { s, file })),
            keys,
            overlay,
            fonts,
            model,
            clock: Instant::now(),
            talk,
            rec: None,
            asked: 0,
            finished: 0,
            tx,
            events,
            cancel,
            worker: Some(worker),
            landing: HashMap::new(),
            prev,
            pointer,
            moved_at: 0.0,
            last_paint: -1.0,
            rest_painted: None,
            hits: Hits::default(),
            screen: (main, main_work),
            screen_at: 0.0,
            scale,
            menu_actions: Vec::new(),
            menu_sel: None,
            page: None,
            others,
            handover: None,
            notes_tx,
            notes,
            asking: false,
            pending: None,
            quit: false,
            fullscreen: false,
            fullscreen_at: -10.0,
            checked_at: 0.0,
            raised_at: 0.0,
        };
        if needs_key {
            // First run: pick the AI and paste its key before anything else.
            app.open_settings();
        }
        Ok(app)
    }

    fn run(&mut self) {
        while !self.quit {
            self.tick();
            // Slowly while the Drop rests or hides: a key or a click is
            // still seen within 33 ms.
            let still = (self.model.resting() && self.rest_painted.is_some() || !self.overlay.shown())
                && self.rec.is_none()
                && self.model.menu.is_none();
            std::thread::sleep(Duration::from_millis(if still { 33 } else { 10 }));
        }
        self.shutdown();
    }

    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    fn busy(&self) -> bool {
        self.asked > self.finished
    }

    fn settings(&self) -> Settings {
        lock(&self.store).s.clone()
    }

    /// Change the settings and save them.
    fn change(&mut self, f: impl FnOnce(&mut Settings)) {
        let saved = {
            let mut st = lock(&self.store);
            f(&mut st.s);
            st.save()
        };
        if let Err(e) = saved {
            self.fail(&e);
        }
    }

    /// How to talk, for the menu.
    fn hint(&self) -> &'static str {
        match self.talk {
            Talk::CtrlSpace => self.t.hint,
            Talk::CtrlShiftSpace => self.t.hint_alt,
            Talk::Nothing => self.x.click_hint,
        }
    }

    /// Something went wrong: "Error" on the pill, why in the bubble.
    fn fail(&mut self, why: &str) {
        let now = self.now();
        self.model.set(State::Error, now);
        self.model.say(why, now);
    }

    /// One pass: later starts, the X events, the worker's events, the small
    /// threads' answers, the talk keys, then a frame.
    fn tick(&mut self) {
        while let Ok(asked) = self.others.try_recv() {
            match asked {
                Asked::Again => {
                    let now = self.now();
                    let t = self.t;
                    self.model.say(t.already_running, now);
                }
                Asked::Quit(done) => {
                    self.handover = Some(done);
                    self.quit = true;
                    return;
                }
            }
        }
        for ev in self.overlay.events() {
            match ev {
                XEvent::Talk => self.talk_start(false),
                XEvent::Click(button, at) => self.click(button, at),
                XEvent::Key(n) => self.menu_key(n),
                XEvent::Front => {
                    // This app's question box is no app to act in.
                    if !self.asking
                        && let Some(front) = self.overlay.front()
                    {
                        self.prev = Some(front);
                    }
                }
                XEvent::Screens => {
                    self.scale = self.overlay.scale();
                    self.screen_at = -10.0;
                }
            }
            if self.quit {
                return;
            }
        }
        let evs: Vec<Ev> = self.events.try_iter().collect();
        for ev in evs {
            self.on_event(ev);
        }
        while let Ok(note) = self.notes.try_recv() {
            self.on_note(note);
        }
        if let Some(send) = self.talk_check() {
            self.talk_end(send);
        }
        // Without the keyboard the menu still closes on Esc.
        if self.model.menu.is_some() && !self.overlay.has_keyboard() && self.overlay.escape_down() {
            self.close_menu();
        }
        if self.worker.as_ref().is_none_or(|w| w.is_finished()) {
            // The worker ended by itself (a crash, which the panic hook
            // reported): nothing more could run.
            self.quit = true;
            return;
        }
        self.frame();
    }

    fn click(&mut self, button: u8, at: P) {
        if self.model.menu.is_some() {
            match self.hits.button_at(at) {
                Some(Button::Item(i)) => self.choose(i),
                // A hint or the space between items: the menu stays.
                _ if self.hits.menu.is_some_and(|r| r.contains(at)) => {}
                _ => self.close_menu(),
            }
            return;
        }
        match self.hits.button_at(at) {
            Some(Button::Stop) if button == 1 => return self.stop(),
            Some(b @ (Button::Cancel | Button::Now)) if button == 1 => {
                let now = self.now();
                self.model.answer_confirm(b == Button::Now, now);
                return;
            }
            Some(_) => return,
            None => {}
        }
        if !self.hits.body.is_some_and(|r| r.contains(at)) {
            return;
        }
        match button {
            1 => match &self.rec {
                Some(r) if r.by_click => self.talk_end(true),
                Some(_) => {}
                None => self.talk_start(true),
            },
            3 if self.rec.is_none() => self.open_menu(),
            _ => {}
        }
    }

    /// The menu by the Drop: how to talk, the mode, Settings, Stop, Quit.
    fn open_menu(&mut self) {
        let t = self.t;
        let mode = self.settings().effective_mode();
        let mut items = vec![MenuItem::hint(self.hint()), MenuItem::hint(t.hint_stop)];
        let mut actions = vec![Action::None, Action::None];
        for (i, m) in [Mode::Drive, Mode::Background, Mode::DryRun].into_iter().enumerate() {
            let (name, what) = t.modes[i];
            let item = MenuItem::new(format!("{name} — {what}")).checked(m == mode);
            items.push(if i == 0 { item.line_above() } else { item });
            actions.push(Action::Mode(m));
        }
        items.push(MenuItem::new(t.settings).line_above());
        actions.push(Action::Settings);
        if self.busy() {
            items.push(MenuItem::new(t.stop));
            actions.push(Action::Stop);
        }
        items.push(MenuItem::new(t.quit).line_above());
        actions.push(Action::Quit);
        self.model.menu = Some(Menu { items });
        self.menu_actions = actions;
        self.menu_sel = None;
        self.overlay.grab_input();
        self.last_paint = -1.0;
    }

    fn close_menu(&mut self) {
        if self.model.menu.take().is_some() {
            self.overlay.ungrab_input();
            self.menu_actions.clear();
            self.menu_sel = None;
            self.last_paint = -1.0;
        }
    }

    fn choose(&mut self, i: usize) {
        let action = self.menu_actions.get(i).copied().unwrap_or(Action::None);
        if action == Action::None {
            return;
        }
        self.close_menu();
        match action {
            Action::Mode(m) => self.set_mode(m),
            Action::Settings => self.open_settings(),
            Action::Stop => self.stop(),
            Action::Quit => self.quit = true,
            Action::None => {}
        }
    }

    /// The arrows, Enter and Esc in the menu.
    fn menu_key(&mut self, n: Nav) {
        let Some(menu) = &self.model.menu else { return };
        let enabled: Vec<usize> = menu
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.enabled)
            .map(|(i, _)| i)
            .collect();
        match n {
            Nav::Escape | Nav::Other => self.close_menu(),
            Nav::Enter => {
                if let Some(i) = self.menu_sel {
                    self.choose(i);
                }
            }
            Nav::Up | Nav::Down if !enabled.is_empty() => {
                let len = enabled.len();
                let at = self.menu_sel.and_then(|s| enabled.iter().position(|&i| i == s));
                let next = match (n, at) {
                    (Nav::Down, Some(p)) => (p + 1) % len,
                    (Nav::Up, Some(p)) => (p + len - 1) % len,
                    (Nav::Up, None) => len - 1,
                    _ => 0,
                };
                self.menu_sel = Some(enabled[next]);
                self.last_paint = -1.0;
            }
            _ => {}
        }
    }

    /// While the user speaks: Some(true) to send (the keys went up, or the
    /// recording is full), Some(false) on Esc (drop it).
    fn talk_check(&mut self) -> Option<bool> {
        let r = self.rec.as_mut()?;
        let (held, esc) = self.overlay.talk_keys();
        if esc {
            return Some(false);
        }
        if r.rec.full() {
            return Some(true);
        }
        if r.by_click {
            return None;
        }
        // Up twice in a row: a key repeat can show it up for a moment.
        if held {
            r.ups = 0;
            None
        } else {
            r.ups += 1;
            (r.ups >= 2).then_some(true)
        }
    }

    /// The talk keys went down, or the Drop was clicked: listen.
    fn talk_start(&mut self, by_click: bool) {
        if self.rec.is_some() {
            return;
        }
        self.close_menu();
        let s = self.settings();
        if s.brain_url.trim().is_empty() && s.voice_for(&|n| read_key(&self.keys, n)).is_none() {
            let t = self.t;
            self.fail(t.no_voice);
            self.open_settings();
            return;
        }
        // A new request replaces the one running.
        if self.busy() {
            self.cancel.store(true, Ordering::SeqCst);
            let _ = self.tx.send(Cmd::Stop);
        }
        match Recorder::start() {
            Ok(rec) => {
                let now = self.now();
                self.model.bubble = None;
                self.model.set(State::Listening, now);
                if by_click {
                    let x = self.x;
                    self.model.say(x.click_to_send, now);
                }
                self.rec = Some(Recording { rec, by_click, ups: 0 });
            }
            Err(e) => {
                let why = self.t.mic_error(&e);
                self.fail(&why);
            }
        }
    }

    /// The user stopped speaking: send what was said (or say why not).
    fn talk_end(&mut self, send: bool) {
        let Some(r) = self.rec.take() else { return };
        let (samples, peak) = r.rec.finish();
        let now = self.now();
        let t = self.t;
        self.model.set_mic(0.0);
        self.model.bubble = None;
        if !send {
            self.model.set(State::Idle, now);
            return;
        }
        match voice::judge(samples.len(), peak) {
            Ok(()) => self.submit(Input::Voice(samples)),
            Err(why) => {
                self.model.set(State::Idle, now);
                self.model
                    .say(if why == Empty::TooShort { t.too_short } else { t.silent }, now);
            }
        }
    }

    /// The app the user speaks to: the one in front, else the last one that
    /// was, while it is open.
    fn target_app(&self) -> Option<(u32, String)> {
        self.overlay
            .front()
            .or_else(|| self.prev.clone().filter(|(w, _, _)| self.overlay.exists(*w)))
            .map(|(_, pid, name)| (pid, name))
    }

    /// Send a request to the worker, after Drive mode's question if it
    /// needs it.
    fn submit(&mut self, input: Input) {
        let app = self.target_app();
        let s = self.settings();
        if s.effective_mode() == Mode::Drive && !s.drive_allowed {
            let now = self.now();
            self.model.set(State::Idle, now);
            self.pending = Some(Pending::Ask(input, app));
            self.ask_consent();
            return;
        }
        self.send(input, app);
    }

    fn send(&mut self, input: Input, app: Option<(u32, String)>) {
        let now = self.now();
        self.cancel.store(false, Ordering::SeqCst);
        self.asked += 1;
        let _ = self.tx.send(Cmd::Ask(Ask {
            input,
            settings: self.settings(),
            app,
        }));
        self.model.set(State::Thinking, now);
    }

    /// Ask whether Drive mode may run; what waits for the answer is in
    /// `pending`. One question at a time: a later request waits for it.
    fn ask_consent(&mut self) {
        if self.asking {
            return;
        }
        let t = self.t;
        if question(t.drive_title, t.drive_body, self.notes_tx.clone()) {
            self.asking = true;
        } else {
            // No box to ask in: the Settings page has the choice.
            self.pending = None;
            let x = self.x;
            self.fail(x.consent_in_page);
            self.open_settings();
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        if mode == Mode::Drive && !self.settings().drive_allowed {
            self.pending = Some(Pending::Mode(mode));
            self.ask_consent();
            return;
        }
        self.change(|s| s.mode = mode);
    }

    fn stop(&mut self) {
        if self.busy() {
            self.cancel.store(true, Ordering::SeqCst);
            let _ = self.tx.send(Cmd::Stop);
        }
    }

    /// Settings: a page on this computer, opened in the browser.
    fn open_settings(&mut self) {
        let url = match &self.page {
            Some(p) if p.up() => p.url.clone(),
            _ => match Page::start(self.t, self.x, self.hooks()) {
                Ok(p) => {
                    let url = p.url.clone();
                    self.page = Some(p);
                    url
                }
                Err(e) => return self.fail(&e),
            },
        };
        // A browser that starts may take seconds: not on this thread.
        let tx = self.notes_tx.clone();
        let _ = std::thread::Builder::new()
            .name("freefall-browser".into())
            .spawn(move || {
                let ok = launch_uri(&url).is_ok();
                let _ = tx.send(Note::Opened(ok, url));
            });
    }

    /// What the Settings page reads and saves.
    fn hooks(&self) -> Hooks {
        let (read, write) = (self.store.clone(), self.store.clone());
        let (saved, keys) = (self.keys.clone(), self.keys.clone());
        let x = self.x;
        Hooks {
            settings: Box::new(move || lock(&read).s.clone()),
            saved: Box::new(move |name| saved.read(name).is_some()),
            save: Box::new(move |change: Change| {
                for (name, value) in &change.keys {
                    keys.write(name, value).map_err(|e| fill(x.keys_failed, &[&e]))?;
                }
                let mut st = lock(&write);
                st.s = change.settings;
                st.save()
            }),
        }
    }

    fn on_note(&mut self, note: Note) {
        let now = self.now();
        let (t, x) = (self.t, self.x);
        match note {
            Note::Consent(answer) => {
                self.asking = false;
                let pending = self.pending.take();
                match answer {
                    Some(true) => {
                        self.change(|s| s.drive_allowed = true);
                        match pending {
                            Some(Pending::Ask(input, app)) => self.send(input, app),
                            Some(Pending::Mode(m)) => self.change(|s| s.mode = m),
                            None => {}
                        }
                    }
                    Some(false) => {
                        if matches!(pending, Some(Pending::Ask(..))) {
                            self.fail(t.drive_off);
                        }
                    }
                    None => {
                        self.fail(x.consent_in_page);
                        self.open_settings();
                    }
                }
            }
            // Said only when nothing else is: a bubble may say why the page
            // opened.
            Note::Opened(true, _) => {
                if self.model.bubble.is_none() {
                    self.model.say(x.settings_opened, now);
                }
            }
            Note::Opened(false, url) => self.model.say_for(&fill(x.settings_failed, &[&url]), now, 20.0),
        }
    }

    fn on_event(&mut self, ev: Ev) {
        let now = self.now();
        // Events of a request the user already replaced, or of one being
        // stopped while the user speaks the next: not shown.
        let stale = self.rec.is_some() || self.finished + 1 != self.asked;
        match ev {
            Ev::Status(s) if !stale => {
                self.model.set(State::Thinking, now);
                self.model.say(&s, now);
            }
            Ev::Heard(s) if !stale => self.model.heard(&s, now),
            Ev::Label(l) if !stale => {
                let state = State::from_label(&l);
                if state != State::Idle && state != self.model.state {
                    self.model.set(state, now);
                }
            }
            Ev::Said(s) if !stale => self.model.say(&s, now),
            Ev::Confirm { id, summary, seconds } => {
                if stale {
                    let _ = self.tx.send(Cmd::Confirm { id, approved: false });
                } else {
                    self.model.request_confirm(&id, &summary, seconds as f64, now);
                }
            }
            Ev::Finished(outcome) => {
                self.finished += 1;
                if self.finished < self.asked || self.rec.is_some() {
                    return;
                }
                self.model.clear(Style::Heard);
                match outcome {
                    Outcome::Done => self.model.set(State::Done, now),
                    Outcome::Failed(why) => self.fail(&why),
                    Outcome::Stopped(why) => {
                        self.model.set(State::Idle, now);
                        self.model.say(&why, now);
                    }
                }
            }
            _ => {}
        }
    }

    /// The screens, the Drop's corner and its scale, again.
    fn refresh_screens(&mut self, now: f64) {
        self.screen_at = now;
        let monitors = self.overlay.monitors();
        let Some(&(main, main_work)) = monitors.first() else {
            return;
        };
        let tip = self.model.pose.tip;
        self.screen = monitors
            .iter()
            .copied()
            .find(|(m, _)| m.contains(tip))
            .unwrap_or((main, main_work));
        self.model.k = self.scale;
        // The corner moves with the panels and the main screen.
        self.model.set_home(drop::home_in(main_work, main, self.scale));
    }

    /// One frame: the worker's flights, the pointer, the model, the window.
    fn frame(&mut self) {
        let now = self.now();
        let flights: Vec<Flight> = FLIGHTS.lock().map(|mut f| f.drain(..).collect()).unwrap_or_default();
        for (token, x, y, done) in flights {
            self.model.fly(P::new(x, y), Some(token), now);
            self.landing.insert(token, done);
        }
        let pointer = self.overlay.pointer();
        if pointer != self.pointer {
            self.pointer = pointer;
            self.moved_at = now;
        }
        let tip = self.model.pose.tip;
        if now - self.screen_at > 1.0 || (!self.screen.0.contains(tip) && now - self.screen_at > 0.2) {
            self.refresh_screens(now);
        }
        if let Some(r) = &self.rec {
            self.model.set_mic(r.rec.level());
        }
        self.model.advance(pointer, now);
        for out in self.model.take_out() {
            match out {
                Out::Landed(token) => {
                    if let Some(done) = self.landing.remove(&token) {
                        let _ = done.send(());
                    }
                }
                Out::Confirm { id, approved } => {
                    let _ = self.tx.send(Cmd::Confirm { id, approved });
                }
            }
        }
        // A compositor may start or stop; other windows may be raised over
        // the Drop.
        if now - self.checked_at > 5.0 {
            self.checked_at = now;
            self.overlay.check_compositor();
        }
        if now - self.raised_at > 2.0 {
            self.raised_at = now;
            self.overlay.keep_on_top();
        }
        let m = &self.model;
        let calm =
            m.state == State::Idle && m.bubble.is_none() && !m.flying() && self.rec.is_none() && m.menu.is_none();
        // Out of the way of a video, a game or slides.
        if calm {
            if now - self.fullscreen_at > 1.0 {
                self.fullscreen_at = now;
                self.fullscreen = self.overlay.front_fullscreen();
            }
            if self.fullscreen {
                self.overlay.hide();
                self.hits = Hits::default();
                self.rest_painted = None;
                return;
            }
        }
        // At rest the picture does not change: what is on screen stays.
        if calm && m.resting() && self.overlay.shown() && self.rest_painted == Some(m.k) {
            return;
        }
        // 60 frames a second while things move, fewer while only breathing.
        let typing = m.bubble.as_ref().is_some_and(|b| b.moving(now));
        let lively = self.rec.is_some()
            || m.flying()
            || now - self.moved_at < 0.6
            || matches!(m.state, State::Listening | State::Thinking)
            || m.confirm.is_some()
            || typing;
        let hz = if lively {
            60.0
        } else if calm {
            15.0
        } else {
            30.0
        };
        if self.overlay.shown() && now - self.last_paint < 1.0 / hz - 0.004 {
            return;
        }
        self.last_paint = now;
        self.rest_painted = (calm && self.model.resting()).then_some(self.model.k);
        let l = drop::layout(&self.model, &mut self.fonts, self.screen.1);
        let at = l.button_at(pointer);
        if self.model.menu.is_some()
            && let Some(Button::Item(i)) = at
        {
            self.menu_sel = Some(i);
        }
        let hover = at.or(self.menu_sel.filter(|_| self.model.menu.is_some()).map(Button::Item));
        let over_panel = l.panel().is_some_and(|r| r.contains(pointer));
        self.model.hover_confirm(over_panel, now);
        let c = drop::paint(&self.model, &l, &mut self.fonts, hover);
        let body = body_rect(l.center, self.model.k);
        let menu = l.menu();
        let mut clickable: Vec<Rect> = l.buttons.iter().map(|(_, r)| *r).collect();
        clickable.push(body);
        clickable.extend(menu);
        if let Err(e) = self.overlay.show(&c, &clickable) {
            // The X server went away: the session ended.
            eprintln!("freefall: {e}");
            self.quit = true;
            return;
        }
        self.hits = Hits {
            buttons: l.buttons,
            body: Some(body),
            menu,
        };
    }

    /// Quit: stop the request, the microphone and the worker (which stops
    /// the brain).
    fn shutdown(&mut self) {
        self.close_menu();
        self.cancel.store(true, Ordering::SeqCst);
        self.rec = None;
        if self.busy() {
            let _ = self.tx.send(Cmd::Stop);
        }
        let _ = self.tx.send(Cmd::Quit);
        // Nobody waits for a landing any more.
        self.landing.clear();
        if let Ok(mut f) = FLIGHTS.lock() {
            f.clear();
        }
        self.overlay.hide();
        // A newer build waits for the keys before it takes them.
        self.overlay.release_talk();
        self.handover = None;
        // Past this the brain sees its stdin close when this process ends,
        // and ends too.
        if let Some(w) = self.worker.take() {
            let end = Instant::now() + QUIT_WAIT;
            while !w.is_finished() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// `a` then `b`, as two sentences.
fn sentences(a: &str, b: &str) -> String {
    let a = a.trim_end();
    if a.ends_with(['.', '!', '?', '…', ':']) {
        format!("{a} {b}")
    } else {
        format!("{a}. {b}")
    }
}

/// Where the Drop's body takes clicks: a square about the drop that shows.
fn body_rect(center: P, k: f64) -> Rect {
    let r = BODY * k;
    Rect {
        x: center.x - r,
        y: center.y - r,
        w: 2.0 * r,
        h: 2.0 * r,
    }
}

/// The Python inside the AppImage (`AppDir/python`, beside the
/// `AppDir/usr/bin` this program is in), the brain installed in it.
fn bundled_python(exe_dir: &Path) -> Option<PathBuf> {
    let python = exe_dir.parent()?.parent()?.join("python/bin/python3");
    python.is_file().then_some(python)
}

/// What `program` prints, if it runs within a second and succeeds.
fn output_of(program: &str, args: &[&str]) -> Option<String> {
    if !found(program) {
        return None;
    }
    let mut cmd = Command::new(program);
    let mut child = quiet(cmd.args(args)).spawn().ok()?;
    let end = Instant::now() + Duration::from_secs(1);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let out = child.wait_with_output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The desktop's animations are off (GNOME's setting, which others follow).
fn reduce_motion() -> bool {
    output_of(
        "gsettings",
        &["get", "org.gnome.desktop.interface", "enable-animations"],
    )
    .is_some_and(|o| o.trim() == "false")
}

/// Ask yes or no in a box of the desktop's (zenity, or kdialog on KDE), on
/// a thread: the answer comes as a [`Note::Consent`]. False when this
/// computer has neither.
fn question(title: &str, body: &str, tx: Sender<Note>) -> bool {
    let (program, args): (&str, Vec<String>) = if found("zenity") {
        (
            "zenity",
            vec![
                "--question".into(),
                "--width=460".into(),
                format!("--title={title}"),
                format!("--text={body}"),
            ],
        )
    } else if found("kdialog") {
        (
            "kdialog",
            vec!["--title".into(), title.into(), "--yesno".into(), body.into()],
        )
    } else {
        return false;
    };
    std::thread::Builder::new()
        .name("freefall-question".into())
        .spawn(move || {
            let mut cmd = Command::new(program);
            quiet(cmd.args(&args)).stdout(Stdio::null());
            let answer = cmd.status().ok().and_then(|s| match s.code() {
                Some(0) => Some(true),
                Some(1) => Some(false),
                // It could not show (no display, an option it lacks).
                _ => None,
            });
            let _ = tx.send(Note::Consent(answer));
        })
        .is_ok()
}

/// Say `msg` without the Drop (it could not start, or it crashed): in a box
/// if the desktop has a program for one, else as a notification; and on
/// stderr. `wait`: until the user closed the box.
fn tell(msg: &str, wait: bool) {
    eprintln!("freefall: {msg}");
    let text = format!("--text={msg}");
    let tries: [(&str, Vec<&str>); 3] = [
        ("zenity", vec!["--error", "--no-markup", "--title=Freefall", &text]),
        ("kdialog", vec!["--title", "Freefall", "--error", msg]),
        ("notify-send", vec!["Freefall", msg]),
    ];
    for (program, args) in tries {
        if !found(program) {
            continue;
        }
        let mut cmd = Command::new(program);
        quiet(cmd.args(&args)).stdout(Stdio::null());
        let Ok(mut child) = cmd.spawn() else { continue };
        // 0 or 1: the box showed (OK, or closed); else it could not.
        if !wait || child.wait().is_ok_and(|s| matches!(s.code(), Some(0 | 1))) {
            return;
        }
    }
}

/// A crash says why, in a box and in `~/.local/share/freefall/app.log`:
/// there is no terminal to print to.
fn report_panics(dir: PathBuf) {
    std::panic::set_hook(Box::new(move |info| {
        let text = format!("Freefall stopped: {info}");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("app.log"), &text);
        tell(&text, false);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_sentences() {
        assert_eq!(
            sentences("Hold Ctrl+Space and speak", "Right-click"),
            "Hold Ctrl+Space and speak. Right-click"
        );
        assert_eq!(
            sentences("Taken, so hold Ctrl+Shift+Space.", "Right-click"),
            "Taken, so hold Ctrl+Shift+Space. Right-click"
        );
    }

    #[test]
    fn body_is_a_square_about_the_centre() {
        let r = body_rect(P::new(100.0, 50.0), 2.0);
        assert_eq!((r.x, r.y, r.w, r.h), (76.0, 26.0, 48.0, 48.0));
        assert!(r.contains(P::new(100.0, 50.0)));
        assert!(!r.contains(P::new(130.0, 50.0)));
    }

    #[test]
    fn bundled_python_is_beside_usr_bin() {
        let root = std::env::temp_dir().join(format!("freefall-appdir-{}", std::process::id()));
        let bin = root.join("usr/bin");
        std::fs::create_dir_all(&bin).unwrap();
        assert_eq!(bundled_python(&bin), None);
        std::fs::create_dir_all(root.join("python/bin")).unwrap();
        std::fs::write(root.join("python/bin/python3"), b"").unwrap();
        assert_eq!(bundled_python(&bin), Some(root.join("python/bin/python3")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn keys_come_from_the_file_then_the_environment() {
        let dir = std::env::temp_dir().join(format!("freefall-keys-{}", std::process::id()));
        let keys = KeyFile::new(dir.join("keys"));
        // PATH is set in any test run; a saved key wins over it.
        assert!(read_key(&keys, "PATH").is_some());
        keys.write("FREEFALL_TEST_ONLY_KEY", "abc").unwrap();
        assert_eq!(read_key(&keys, "FREEFALL_TEST_ONLY_KEY").as_deref(), Some("abc"));
        keys.write("PATH", "saved").unwrap();
        assert_eq!(read_key(&keys, "PATH").as_deref(), Some("saved"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
