//! The Windows backends: Win32 and GDI for the window list and capture, UI
//! Automation for the element tree and background mode, low-level hooks for
//! Esc twice. Coordinates are physical pixels everywhere: the process is
//! per-monitor DPI aware, so global points and pixels are the same.

pub mod automation;
pub mod hooks;
pub mod proc;
pub mod screen;

use std::cell::RefCell;
use std::rc::Rc;

use freefall_client_core::backend::{Backends, Monitor};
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
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| format!("COM: {e}"))
    }
}

/// The real Windows backends: GDI capture, UI Automation, low-level hooks.
pub fn real_backends() -> Result<Backends, String> {
    init()?;
    let ax = Rc::new(RefCell::new(automation::Automation::new()?));
    let monitor = match hooks::InputMonitor::start() {
        Ok(m) => Some(Box::new(m) as Box<dyn Monitor>),
        Err(e) => {
            eprintln!("freefall-windows: {e}: nothing can watch for Esc twice, so only dry-run can run");
            None
        }
    };
    Ok(Backends {
        capture: Box::new(screen::Screen::new()),
        ax: Box::new(automation::UiaAx(ax.clone())),
        input: Box::new(automation::UiaInput(ax)),
        probe: Box::new(proc::ProcProbe),
        monitor,
    })
}
