//! Freefall client for Linux.
//!
//! The session, protocol, safety and privacy rules come from
//! `freefall-client-core`. This crate adds the Linux backends, for X11
//! sessions:
//!
//! - Capture ([`x11`]): full screen from the root window. Private mode reads
//!   only the bound app instance's windows (owners from the X server's XRes,
//!   pinned with the /proc start time): from each window's own pixmap under
//!   a compositing manager, else only the parts no other app's window covers.
//! - Accessibility ([`a11y`]): AT-SPI over D-Bus ([`dbus`]), the target's
//!   application only. Background mode acts through it (Action,
//!   EditableText): no input events, so the pointer and the keyboard focus
//!   stay the user's.
//! - Esc twice: XInput2 raw events ([`x11::InputMonitor`]).
//!
//! Wayland (the ScreenCast and RemoteDesktop portals) and drive mode (XTest)
//! come later.

pub mod a11y;
pub mod atspi;
pub mod dbus;
pub mod display;
pub mod proc;
#[cfg(target_os = "linux")]
pub mod x11;

use freefall_client_core::backend::Backends;

pub const CLIENT_NAME: &str = "freefall-linux/0.1";

const WAYLAND: &str = "Wayland sessions are not supported yet: log in to an X11 session \
                       (\"Ubuntu on Xorg\", \"GNOME on Xorg\", Xfce, MATE...), or run with --fake";

/// The backends of this session's display server.
pub fn real_backends() -> Result<Backends, String> {
    match display::detect(&|k| std::env::var(k).ok()) {
        display::DisplayServer::X11 => x11_backends(),
        display::DisplayServer::Wayland => Err(WAYLAND.into()),
        display::DisplayServer::None => Err("no graphical session (DISPLAY is not set); run with --fake".into()),
    }
}

#[cfg(target_os = "linux")]
fn x11_backends() -> Result<Backends, String> {
    use std::cell::RefCell;
    use std::rc::Rc;

    use freefall_client_core::backend::Monitor;

    let capture = x11::X11::connect()?;
    if !capture.owners_from_server() {
        eprintln!("freefall-linux: the X server has no XRes: window owners come from _NET_WM_PID, which apps set themselves");
    }
    let address = a11y::bus_address(capture.root_string("AT_SPI_BUS"))
        .map_err(|e| eprintln!("freefall-linux: {e}: no element table, and background mode cannot act"))
        .ok();
    let atspi = Rc::new(RefCell::new(a11y::Atspi::new(address)));
    let monitor = match x11::InputMonitor::start() {
        Ok(m) => Some(Box::new(m) as Box<dyn Monitor>),
        Err(e) => {
            eprintln!("freefall-linux: {e}: nothing can watch for Esc twice, so only dry-run can run");
            None
        }
    };
    Ok(Backends {
        capture: Box::new(capture),
        ax: Box::new(a11y::AtspiAx(atspi.clone())),
        input: Box::new(a11y::AtspiInput(atspi)),
        probe: Box::new(proc::ProcProbe),
        monitor,
        // AT-SPI acts inside the bound app only: nothing opens other apps.
        open: None,
    })
}

#[cfg(not(target_os = "linux"))]
fn x11_backends() -> Result<Backends, String> {
    Err("the Linux backends run on Linux only; run with --fake".into())
}
