//! The Windows backends: Win32 and GDI for the window list and capture, UI
//! Automation for the element tree and background mode, low-level hooks for
//! Esc twice. Coordinates are physical pixels everywhere: the process is
//! per-monitor DPI aware, so global points and pixels are the same.

pub mod automation;
pub mod clip;
pub mod cred;
pub mod drive;
pub mod glyphs;
pub mod hooks;
pub mod job;
pub mod mic;
pub mod open;
pub mod overlay;
pub mod proc;
pub mod screen;
pub mod settings_ui;
pub mod tray;
pub mod ui;

use std::cell::RefCell;
use std::rc::Rc;

use freefall_client_core::backend::{Backends, Input};
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

/// Once per thread that uses the backends, before any window or COM call:
/// physical pixels everywhere (per-monitor DPI awareness), and COM for UI
/// Automation.
pub fn init() -> Result<(), String> {
    unsafe {
        // Fails when already set (a manifest, an earlier call) or before
        // Windows 10 1703; coordinates then follow the system DPI.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(|e| format!("COM: {e}"))
    }
}

/// Background mode acts through UI Automation; drive mode, which the session
/// allows only with the user's consent, posts system input.
pub struct WinInput {
    uia: automation::UiaInput,
    drive: drive::Drive,
}

impl Input for WinInput {
    fn name(&self) -> &'static str {
        "uia+sendinput"
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        match mode {
            Mode::Drive => self.drive.post(events),
            _ => self.uia.post(events, mode, target),
        }
    }

    fn held(&self) -> Vec<String> {
        self.drive.held()
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        Ok(self.drive.release_all())
    }
}

/// The real Windows backends: GDI capture, UI Automation, SendInput,
/// low-level hooks, and the shell to open apps, websites and folders.
pub fn real_backends() -> Result<crate::AppBackends, String> {
    init()?;
    let ax = Rc::new(RefCell::new(automation::Automation::new()?));
    let monitor = match hooks::InputMonitor::start() {
        Ok(mut m) => Some(Box::new(move || m.poll()) as freefall_client_core::session::UserMonitor),
        Err(e) => {
            eprintln!("freefall-windows: {e}: nothing can watch for Esc twice, so only dry-run can run");
            None
        }
    };
    Ok(crate::AppBackends {
        core: Backends {
            capture: Box::new(screen::Screen::new()),
            ax: Box::new(automation::UiaAx(ax.clone())),
            input: Box::new(WinInput {
                uia: automation::UiaInput(ax),
                drive: drive::Drive::new(),
            }),
            probe: Box::new(proc::ProcProbe),
        },
        monitor,
        opener: Some(Box::new(open::WinOpener::new())),
    })
}
