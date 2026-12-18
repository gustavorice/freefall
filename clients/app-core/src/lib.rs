//! What the Freefall apps for Windows (`clients/windows-app`) and Linux
//! (`clients/linux-app`) share, all of it pure and tested on any OS:
//!
//! - [`drop`]: the Drop, the companion that waits in a corner, flies where
//!   the agent acts and says what it does; its model, layout and pixels.
//! - [`worker`]: the session thread. For each request it makes sure a brain
//!   runs, opens a session, sends the request and reports what happens.
//! - [`brain`]: starting the brain (the Python process that talks to the
//!   model) on a free local port, with the keys only in its environment.
//! - [`names`]: what a name means for `open "name"`, the rules both share.
//! - [`settings`], [`text`], [`voice`], [`update`]: what the app remembers,
//!   everything it says (English and Portuguese), judging a recording, and
//!   telling a new build from the one running.
//!
//! Each app adds its windows, its keys, its microphone and its backends.

pub mod brain;
pub mod drop;
pub mod names;
pub mod settings;
pub mod text;
pub mod update;
pub mod voice;
pub mod worker;

use freefall_client_core::backend::{Backends, Opener};
use freefall_client_core::session::{Client, ClientConfig, UserMonitor};
use freefall_client_core::transport::Transport;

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
