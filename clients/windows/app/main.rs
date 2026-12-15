//! Freefall for Windows: the Drop by the pointer, push to talk and an icon
//! by the clock (`win::ui`). A GUI program, so no console window opens with it.
#![cfg_attr(windows, windows_subsystem = "windows")]

/// The brain's Python source, packed by build.rs.
#[cfg(windows)]
static BRAIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/brain.pack"));

#[cfg(windows)]
fn main() {
    std::process::exit(freefall_windows::win::ui::run(BRAIN));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-app is the Windows app; elsewhere run the brain and a client (see clients/README.md)");
    std::process::exit(2);
}
