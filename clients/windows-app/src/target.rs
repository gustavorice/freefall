//! `--private NAME` to one running app: `pid:N`, or the name of an app with a
//! window on screen, which is its executable's file name with or without
//! `.exe`, in any case (`notepad`, `Notepad.exe`). Pure: the backend lists the
//! candidates, so the rules are tested on any OS.

/// An app with a window on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub pid: u32,
    /// The executable's file name, e.g. `notepad.exe`.
    pub exe: String,
    /// Owns the foreground window.
    pub foreground: bool,
}

/// `Notepad.EXE` and `notepad` both name `notepad`.
pub fn app_name(name: &str) -> String {
    let n = name.trim().to_lowercase();
    match n.strip_suffix(".exe") {
        Some(stem) if !stem.is_empty() => stem.to_string(),
        _ => n,
    }
}

/// The pid `name` stands for. Never `own_pid`: Freefall does not bind to
/// itself. Several instances of one app: the one in the foreground, else the
/// pids to choose from.
pub fn pick(name: &str, candidates: &[Candidate], own_pid: u32) -> Result<u32, String> {
    if let Some(n) = name.trim().strip_prefix("pid:") {
        let pid: u32 = n.trim().parse().map_err(|_| format!("bad pid in {name:?}"))?;
        if pid == own_pid {
            return Err("Freefall cannot bind to itself".into());
        }
        return Ok(pid);
    }
    let want = app_name(name);
    if want.is_empty() {
        return Err("--private needs an app name or pid:N".into());
    }
    let mut pids: Vec<u32> = Vec::new();
    let mut front = Vec::new();
    for c in candidates
        .iter()
        .filter(|c| c.pid != own_pid && app_name(&c.exe) == want)
    {
        if !pids.contains(&c.pid) {
            pids.push(c.pid);
        }
        if c.foreground && !front.contains(&c.pid) {
            front.push(c.pid);
        }
    }
    match (pids.as_slice(), front.as_slice()) {
        ([], _) => Err(format!(
            "no app named {name} has a window open (pass its executable name, or pid:N)"
        )),
        ([one], _) => Ok(*one),
        (_, [one]) => Ok(*one),
        (many, _) => {
            let list: Vec<String> = many.iter().map(u32::to_string).collect();
            Err(format!(
                "several {want} windows belong to different processes ({}): pass --private pid:N",
                list.join(", ")
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(pid: u32, exe: &str, foreground: bool) -> Candidate {
        Candidate {
            pid,
            exe: exe.into(),
            foreground,
        }
    }

    #[test]
    fn names_pick_one_app_instance() {
        let apps = [
            c(10, "Notepad.exe", false),
            c(10, "Notepad.exe", false),
            c(20, "chrome.exe", false),
            c(5, "freefall-windows.exe", true),
        ];
        assert_eq!(app_name(" Notepad.EXE "), "notepad");
        assert_eq!(app_name(".exe"), ".exe");
        assert_eq!(pick("notepad", &apps, 5), Ok(10));
        assert_eq!(pick("NOTEPAD.exe", &apps, 5), Ok(10));
        assert_eq!(pick("pid:20", &apps, 5), Ok(20));
        assert!(pick("pid:5", &apps, 5).is_err(), "never itself");
        assert!(
            pick("freefall-windows", &apps, 5).is_err(),
            "never itself by name either"
        );
        assert!(pick("pid:x", &apps, 5).is_err());
        assert!(pick("word", &apps, 5).unwrap_err().contains("no app named word"));
        assert!(pick("  ", &apps, 5).is_err());
    }

    #[test]
    fn several_instances_need_the_foreground_one_or_a_pid() {
        let two = [c(10, "app.exe", false), c(11, "app.exe", false)];
        let e = pick("app", &two, 1).unwrap_err();
        assert!(e.contains("10, 11") && e.contains("pid:N"), "{e}");
        let front = [c(10, "app.exe", false), c(11, "app.exe", true)];
        assert_eq!(pick("app", &front, 1), Ok(11));
    }
}
