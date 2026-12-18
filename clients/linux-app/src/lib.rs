//! The Freefall app for Linux (`freefall-linux-app`): nothing to type in. The
//! Drop waits in a corner of the screen; hold Ctrl+Space anywhere and speak,
//! let go to send (or click the Drop, speak, click it again). While the
//! agent works the Drop shows what it does, flies to each spot before acting
//! there, says what the agent says, and goes back to its corner when the
//! request is over. Esc twice stops it at any time. A right click on the
//! Drop opens its menu: the mode, Settings (a page in the browser), Quit.
//!
//! What it shares with the Windows app is in [`freefall_app_core`] (the
//! Drop's model and drawing, the session worker, starting the brain, the
//! settings, the words); the screen, the input and the stop monitor are the
//! Linux client's ([`freefall_linux`]). This crate adds the window and the
//! keys (X11, or XWayland on Wayland), the microphone through the desktop's
//! own recorder, the fonts, `open "name"` from the desktop's application
//! entries, the keys file and the Settings page.
//!
//! The pure parts (desktop entries, XDG folders, `open`, the keys file, the
//! Settings page, the words) build and test on any OS; the rest is behind
//! `cfg(target_os = "linux")`.

pub mod desktop;
pub mod keys;
pub mod open;
pub mod page;
pub mod text;
pub mod xdg;

#[cfg(target_os = "linux")]
mod backends;
#[cfg(target_os = "linux")]
mod fonts;
#[cfg(target_os = "linux")]
mod mic;
#[cfg(target_os = "linux")]
mod overlay;
#[cfg(target_os = "linux")]
mod single;
#[cfg(target_os = "linux")]
mod ui;

/// `freefall-linux/0.3`: the brain tells the model it runs on Linux.
pub const CLIENT_NAME: &str = freefall_linux::CLIENT_NAME;

/// Run the app until the user quits it; the process's exit code.
pub fn main() -> i32 {
    #[cfg(target_os = "linux")]
    {
        ui::run()
    }
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("freefall-linux-app runs on Linux only");
        1
    }
}
