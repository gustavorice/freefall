//! One app per user session. The first start listens on an abstract unix
//! socket named for the user; a second start of the same build tells it
//! (the Drop says it is already running) and exits; a different build (a
//! new AppImage) asks it to quit and takes its place.

use std::io::{Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

/// What another start asks of the running app.
#[derive(Debug)]
pub enum Asked {
    /// The same build started again: show that it runs.
    Again,
    /// A different build started: quit, it takes over. It gets the name once
    /// the sender is dropped, so the app first lets go of what the new one
    /// takes (the talk keys).
    Quit(Sender<()>),
}

/// How long a newer build waits for the old one to give way.
const REPLACE_WAIT: Duration = Duration::from_secs(10);

/// How long the old one keeps the name for its keys at most: a stuck app
/// still gives way, and the new one falls back to other keys.
const HANDOVER_WAIT: Duration = Duration::from_secs(3);

fn name() -> String {
    // The user's id keeps two users on one computer apart.
    let uid = std::fs::metadata("/proc/self")
        .map(|m| std::os::unix::fs::MetadataExt::uid(&m))
        .unwrap_or(0);
    format!("freefall-linux-app-{uid}")
}

/// A fingerprint of this build: the running program's size and the time it
/// was built (inside an AppImage the program keeps its build time, however
/// the AppImage itself was copied). Instant, where reading the program
/// would take a moment at each start.
pub fn build_id() -> u64 {
    let Some(meta) = std::env::current_exe().ok().and_then(|p| std::fs::metadata(p).ok()) else {
        return 0;
    };
    let built = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    freefall_app_core::brain::fnv64(format!("{}:{built}", meta.len()).as_bytes())
}

fn bind(name: &str) -> std::io::Result<UnixListener> {
    UnixListener::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes())?)
}

/// Take the session's place, or tell the app that has it. Ok(listener)
/// when this start runs; Err(()) when it should exit.
pub fn claim() -> Result<UnixListener, ()> {
    claim_as(&name(), build_id())
}

fn claim_as(name: &str, id: u64) -> Result<UnixListener, ()> {
    if let Ok(l) = bind(name) {
        return Ok(l);
    }
    let addr = SocketAddr::from_abstract_name(name.as_bytes()).map_err(|_| ())?;
    let Ok(mut s) = UnixStream::connect_addr(&addr) else {
        // Nobody answers: take it over once it is free.
        return bind(name).map_err(|_| ());
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.write_all(format!("{id:016x}\n").as_bytes());
    let mut answer = String::new();
    let _ = s.read_to_string(&mut answer);
    if answer.trim() != "quit" {
        return Err(());
    }
    let end = Instant::now() + REPLACE_WAIT;
    while Instant::now() < end {
        if let Ok(l) = bind(name) {
            return Ok(l);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(())
}

/// Answer later starts on a thread: each goes to `tx`.
pub fn listen(listener: UnixListener, tx: Sender<Asked>) {
    listen_as(listener, build_id(), tx, HANDOVER_WAIT)
}

fn listen_as(listener: UnixListener, id: u64, tx: Sender<Asked>, handover: Duration) {
    let mine = format!("{id:016x}");
    std::thread::Builder::new()
        .name("freefall-single".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut line = [0u8; 17];
                let n = s.read(&mut line).unwrap_or(0);
                let theirs = String::from_utf8_lossy(&line[..n]).trim().to_string();
                let newer = !theirs.is_empty() && theirs != mine && theirs != "0000000000000000";
                let _ = s.write_all(if newer { b"quit\n" } else { b"again\n" });
                drop(s);
                if !newer {
                    if tx.send(Asked::Again).is_err() {
                        return;
                    }
                    continue;
                }
                // The name (this listener) stays until the app has let go
                // of its keys, so the new one finds them free.
                let (done, released) = channel::<()>();
                if tx.send(Asked::Quit(done)).is_ok() {
                    let _ = released.recv_timeout(handover);
                }
                return;
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    #[test]
    fn a_build_has_one_fingerprint() {
        assert_ne!(build_id(), 0);
        assert_eq!(build_id(), build_id());
    }

    #[test]
    fn a_second_start_shows_the_first_and_a_new_build_takes_over_once_it_lets_go() {
        // A name of this test's own: never the app's, which may be running.
        let name = format!("freefall-test-single-{}", std::process::id());
        let first = claim_as(&name, 1).expect("the first start takes the name");
        let (tx, asked) = channel();
        listen_as(first, 1, tx, Duration::from_secs(30));
        // The same build again: the first is told, and this start exits.
        assert!(claim_as(&name, 1).is_err());
        assert!(matches!(asked.recv_timeout(Duration::from_secs(3)), Ok(Asked::Again)));
        // Another build: the first is asked to quit, and keeps the name
        // until it has let go of its keys; then the new one has it.
        let again = name.clone();
        let newer = std::thread::spawn(move || claim_as(&again, 2));
        let Ok(Asked::Quit(done)) = asked.recv_timeout(Duration::from_secs(3)) else {
            panic!("a newer build asks the first to quit");
        };
        std::thread::sleep(Duration::from_millis(400));
        assert!(!newer.is_finished(), "the name is free before the first let go");
        drop(done);
        assert!(newer.join().unwrap().is_ok());
    }

    #[test]
    fn an_app_that_never_lets_go_still_gives_way() {
        let name = format!("freefall-test-stuck-{}", std::process::id());
        let first = claim_as(&name, 1).expect("the first start takes the name");
        let (tx, asked) = channel();
        listen_as(first, 1, tx, Duration::from_millis(300));
        let again = name.clone();
        let newer = std::thread::spawn(move || claim_as(&again, 2));
        let Ok(Asked::Quit(_kept)) = asked.recv_timeout(Duration::from_secs(3)) else {
            panic!("a newer build asks the first to quit");
        };
        assert!(newer.join().unwrap().is_ok());
    }
}
