//! A second start of the app. One app runs per user session; a second start
//! of the same exe tells the first where it is, but a different exe (a new
//! version, downloaded next to the old one) replaces the app that runs:
//! otherwise opening the new exe would leave the old version running.

/// Whether this start replaces the app that runs. `running` and `this`: the
/// bytes of the two exe files, None when one cannot be read. A running exe
/// whose file is gone or unreadable was replaced on disk, so it is replaced
/// too; when this exe cannot be read, nothing is known, and the running app
/// stays.
pub fn replaces(running: Option<&[u8]>, this: Option<&[u8]>) -> bool {
    match (running, this) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(running), Some(this)) => running != this,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_different_exe_replaces_the_running_app_and_the_same_exe_does_not() {
        assert!(replaces(Some(b"old version"), Some(b"new version")));
        assert!(
            !replaces(Some(b"same"), Some(b"same")),
            "a second click on the same exe"
        );
        assert!(replaces(None, Some(b"new")), "the running exe's file is gone");
        assert!(
            !replaces(Some(b"old"), None),
            "this exe cannot be read: nothing is known"
        );
        assert!(!replaces(None, None));
    }
}
