//! Freefall client for Windows.
//!
//! The session, protocol, safety and privacy rules come from
//! `freefall-client-core`. This crate adds the Windows backends ([`win`],
//! Windows only):
//!
//! - capture: GDI. Full screen: a BitBlt of the monitor. Private mode: each
//!   top-level window of the bound process (pid plus creation time) draws
//!   itself (PrintWindow), composited and masked; another app's window never
//!   shows. No window, no frame.
//! - accessibility: UI Automation, scoped to the target's windows, one cache
//!   request per window ([`uia`] maps the elements).
//! - input: background mode acts through UI Automation patterns (Invoke,
//!   Value, Toggle, ...) on the target, without the pointer or the keyboard
//!   focus. Drive mode (SendInput, [`keys`]) runs with the user's consent,
//!   which the app's Settings give.
//! - Esc twice: low-level keyboard and mouse hooks.
//!
//! The app people run (`freefall-app`) is [`app`] (its pure parts) and
//! `win::ui` (its windows).
//!
//! Wherever it can, the code is pure and tested on any OS: [`target`] picks
//! the app `--private NAME` means, [`uia`] maps elements and hit tests,
//! [`keys`] maps keys for drive mode, [`launch`] finds the app, website or
//! folder `open "name"` means, [`app`] holds the Drop, the settings and the
//! worker that runs sessions.

pub mod app;
pub mod keys;
pub mod launch;
pub mod target;
pub mod uia;
#[cfg(windows)]
pub mod win;

use freefall_client_core::backend::{Backends, Opener};
use freefall_client_core::session::{Client, ClientConfig, UserMonitor};
use freefall_client_core::transport::Transport;

/// The brain picks its Windows prompt from the name before the "/".
pub const CLIENT_NAME: &str = "freefall-windows/0.1";

/// What the app runs a session with: the core's backends, and what the core
/// takes through setters: the user's input (takeover, Esc twice) and the
/// launcher behind `open "name"`.
pub struct AppBackends {
    pub core: Backends,
    /// Without it nothing may act: the user could neither take over nor stop.
    pub monitor: Option<UserMonitor>,
    pub opener: Option<Box<dyn Opener>>,
}

impl AppBackends {
    /// A session client on these backends, the monitor and the opener set.
    pub fn client<T: Transport>(self, cfg: ClientConfig, t: T) -> Client<T> {
        let mut c = Client::new(cfg, t, self.core);
        if let Some(m) = self.monitor {
            c.set_user_monitor(m);
        }
        if let Some(o) = self.opener {
            c.set_opener(o);
        }
        c
    }
}

/// The real Windows backends.
#[cfg(windows)]
pub fn real_backends() -> Result<AppBackends, String> {
    win::real_backends()
}

#[cfg(not(windows))]
pub fn real_backends() -> Result<AppBackends, String> {
    Err("the Windows backends run on Windows only".into())
}
