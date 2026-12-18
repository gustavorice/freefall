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
//! folder `open "name"` means, [`app`] (the `freefall-app-core` crate,
//! shared with the Linux app) holds the Drop, the settings and the worker
//! that runs sessions.

pub mod keys;
pub mod launch;
pub mod target;
pub mod uia;
#[cfg(windows)]
pub mod win;

/// The parts of the app that are not windows (the Drop, the worker, the
/// brain's start, the settings, the words), shared with the Linux app.
pub use freefall_app_core as app;
pub use freefall_app_core::AppBackends;

/// The brain picks its Windows prompt from the name before the "/".
pub const CLIENT_NAME: &str = "freefall-windows/0.1";

/// The real Windows backends.
#[cfg(windows)]
pub fn real_backends() -> Result<AppBackends, String> {
    win::real_backends()
}

#[cfg(not(windows))]
pub fn real_backends() -> Result<AppBackends, String> {
    Err("the Windows backends run on Windows only".into())
}
