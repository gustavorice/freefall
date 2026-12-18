//! One session from a terminal with the app's own backends, for the
//! end-to-end test's whole sessions (tests/win_e2e.rs): the core's runner,
//! bound to the app instance `--private NAME` names, with the app's input
//! monitor for Esc twice. Built only with the `e2e-fixture` feature: people
//! run the app (`freefall-app`), not this.

#[cfg(windows)]
fn main() {
    use freefall_client_core::protocol::Mode;
    use freefall_client_core::{consent, runner};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match runner::parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let mut b = match freefall_windows_app::real_backends() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let target = match &a.private {
        Some(name) => match b.core.capture.find_target(name) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        },
        None => runner::FAKE_TARGET,
    };
    let user_events = match b.monitor.take() {
        Some(m) => m,
        None if a.mode == Mode::DryRun => Box::new(Vec::new),
        None => {
            eprintln!("nothing listens for Esc twice here, so only --mode dry-run can run");
            std::process::exit(2);
        }
    };
    let hooks = runner::RunHooks {
        target,
        user_events,
        consent: Some(consent::Gate::terminal(a.yes)),
        owner_token: None,
    };
    let result = runner::run_with_output(freefall_windows_app::CLIENT_NAME, &a, b.core, hooks, |line| {
        println!("{line}")
    });
    std::process::exit(runner::exit_code(result));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-app-session runs on Windows only");
    std::process::exit(2);
}
