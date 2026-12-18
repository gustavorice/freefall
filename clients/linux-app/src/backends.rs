//! The backends for one request: the Linux client's own (X11 or the
//! Wayland portals, XTest, AT-SPI, the Esc-twice monitor), with the Drop
//! kept out of the screenshots and out of the agent's clicks, and `open`
//! from the desktop's application entries.

use freefall_app_core::AppBackends;
use freefall_client_core::backend::{Accessibility, AxAction, Backends, Capture, Frame, Input};
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use freefall_client_core::protocol::{AxElement, DisplayInfo, Mode};
use freefall_linux::display::{self, DisplayServer};
use freefall_linux::monitor::ChannelMonitor;
use freefall_linux::proc::ProcProbe;
use freefall_linux::{atspi_dbus, ax, input, x11};
use x11rb::rust_connection::RustConnection;

use crate::open::real::LinuxOpener;
use crate::overlay;

/// A connection of the worker's own, for hiding the Drop and shielding it.
fn own_connection() -> Option<RustConnection> {
    x11rb::connect(None).ok().map(|(c, _)| c)
}

/// The capture, with the Drop out of full-screen frames and the app the
/// request is for as the one `find_target("pid:N")` finds.
struct Unseen {
    inner: Box<dyn Capture>,
    conn: Option<RustConnection>,
    target: Option<TargetBinding>,
}

impl Capture for Unseen {
    fn refresh(&mut self) {
        self.inner.refresh()
    }
    fn displays(&self) -> Vec<DisplayInfo> {
        self.inner.displays()
    }
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        self.inner.display_bounds(display)
    }
    fn windows(&self) -> Vec<WindowInfo> {
        self.inner.windows()
    }
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        // Private mode reads only the target's own windows: no Drop there.
        if plan.keep.is_some() {
            return self.inner.grab(display, plan);
        }
        let _hidden = self.conn.as_ref().and_then(overlay::hide_for_grab);
        self.inner.grab(display, plan)
    }
    fn find_target(&mut self, name: &str) -> Result<TargetBinding, String> {
        match self.target {
            Some(t) if name == format!("pid:{}", t.pid) => Ok(t),
            _ => Err(format!("{name} is not the app this request is for")),
        }
    }
}

/// Drive-mode input that keeps the Drop from taking the agent's clicks.
struct Shielded {
    inner: Box<dyn Input>,
    conn: Option<RustConnection>,
}

impl Input for Shielded {
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        if mode == Mode::Drive
            && let Some(c) = &self.conn
        {
            overlay::shield(c);
        }
        self.inner.post(events, mode, target)
    }
    fn held(&self) -> Vec<String> {
        self.inner.held()
    }
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.inner.release_all()
    }
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.inner.let_go()
    }
}

/// Full screen: no app's tree is read.
struct NoAccessibility;

impl Accessibility for NoAccessibility {
    fn tree(&mut self, _t: TargetBinding, _r: [f64; 4], _f: [u32; 2]) -> Result<Vec<AxNode>, String> {
        Ok(Vec::new())
    }
    fn act(&mut self, _t: TargetBinding, _e: &AxElement, _a: &AxAction) -> Result<&'static str, String> {
        Err("no_target_app".into())
    }
}

/// The backends for a request in `mode`, for the app `pid` (Background mode
/// acts in it alone).
pub fn make(mode: Mode, pid: Option<u32>) -> Result<AppBackends, String> {
    let pid = pid.filter(|_| mode == Mode::Background);
    match display::detect(&|k| std::env::var(k).ok()) {
        DisplayServer::None => Err("no graphical session (DISPLAY is not set)".into()),
        DisplayServer::X11 => x11_backends(mode, pid),
        DisplayServer::Wayland => wayland_backends(mode, pid),
    }
}

fn x11_backends(mode: Mode, pid: Option<u32>) -> Result<AppBackends, String> {
    let target = match pid {
        Some(pid) => Some(TargetBinding {
            pid,
            start_time: ProcProbe.start_time(pid).ok_or("the app in front has already closed")?,
        }),
        None => None,
    };
    // AT-SPI only for an app of its own: full screen reads no app's tree.
    let ax: Box<dyn Accessibility> = match target {
        Some(_) => {
            let src = atspi_dbus::DbusSource::connect()
                .map_err(|err| format!("Background mode needs the accessibility bus (at-spi2-core): {err}"))?;
            Box::new(ax::AtspiAx::new(src, Box::new(ProcProbe)))
        }
        None => Box::new(NoAccessibility),
    };
    let capture = x11::X11Capture::new(x11::X11::connect()?, target)?;
    let input: Box<dyn Input> = if mode == Mode::Drive {
        Box::new(Shielded {
            inner: Box::new(x11::XTestInput::new(x11::X11::connect()?)?),
            conn: own_connection(),
        })
    } else {
        Box::new(input::ElementsOnly)
    };
    let (monitor, tx) = ChannelMonitor::new();
    let monitor = x11::start_monitor(tx)
        .ok()
        .map(|()| freefall_linux::user_monitor(monitor));
    Ok(AppBackends {
        core: Backends {
            capture: Box::new(Unseen {
                inner: Box::new(capture),
                conn: own_connection(),
                target,
            }),
            ax,
            input,
            probe: Box::new(ProcProbe),
        },
        monitor,
        opener: Some(Box::new(LinuxOpener::new())),
    })
}

/// Wayland: the portals capture and drive (the client's own backends); the
/// Drop is an XWayland window, hidden from grabs the same way.
fn wayland_backends(mode: Mode, pid: Option<u32>) -> Result<AppBackends, String> {
    let private = pid.map(|p| format!("pid:{p}"));
    let real = freefall_linux::real_backends(mode, private.as_deref())?;
    let monitor = real.monitor.map(freefall_linux::user_monitor);
    let mut core = real.backends;
    if mode == Mode::Drive {
        core.input = Box::new(Shielded {
            inner: core.input,
            conn: own_connection(),
        });
    }
    core.capture = Box::new(Unseen {
        inner: core.capture,
        conn: own_connection(),
        target: real.target,
    });
    Ok(AppBackends {
        core,
        monitor,
        opener: Some(Box::new(LinuxOpener::new())),
    })
}
