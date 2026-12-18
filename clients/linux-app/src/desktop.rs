//! Desktop entries (`.desktop` files): the apps a Linux desktop lists, by
//! the freedesktop.org Desktop Entry spec. Pure, so it is tested anywhere;
//! `open.rs` reads the files and starts what `launch` picks.

use std::collections::HashMap;

/// One app from a desktop entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The desktop file id: its path under `applications/`, `/` as `-`.
    pub id: String,
    /// Name, in the user's language when the file has it.
    pub name: String,
    /// Every other name it answers to: English Name, GenericName (both
    /// languages) and Keywords.
    pub other_names: Vec<String>,
    /// The Exec line, unexpanded.
    pub exec: String,
    pub terminal: bool,
}

/// The `[Desktop Entry]` keys of a file, escapes resolved (`\s`, `\n`,
/// `\t`, `\r`, `\\`). Keys keep their locale suffix (`Name[pt_BR]`).
pub fn keys(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
            continue;
        }
        if !inside {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            out.entry(k.trim().to_string()).or_insert_with(|| unescape(v.trim()));
        }
    }
    out
}

fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            // Other escapes are the Exec line's own (`\"`, `\$`): kept for it.
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The value for the user's locale (`pt_BR.UTF-8` tries `Name[pt_BR]`, then
/// `Name[pt]`), else the plain key.
pub fn localized<'a>(keys: &'a HashMap<String, String>, key: &str, locale: &str) -> Option<&'a str> {
    let lang = locale.split(['.', '@']).next().unwrap_or("");
    let short = lang.split('_').next().unwrap_or("");
    [lang, short]
        .iter()
        .filter(|l| !l.is_empty())
        .find_map(|l| keys.get(&format!("{key}[{l}]")))
        .or_else(|| keys.get(key))
        .map(String::as_str)
}

fn list(v: Option<&str>) -> Vec<String> {
    v.unwrap_or("")
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// The app a file describes, or None when it is not one the user opens:
/// not an Application, hidden, NoDisplay, shown only in other desktops, or
/// with nothing to run. `desktop` is `XDG_CURRENT_DESKTOP` (`ubuntu:GNOME`).
pub fn entry(id: &str, text: &str, locale: &str, desktop: &str) -> Option<Entry> {
    let k = keys(text);
    let yes = |key: &str| k.get(key).is_some_and(|v| v.trim() == "true");
    if k.get("Type").map(String::as_str) != Some("Application") || yes("Hidden") || yes("NoDisplay") {
        return None;
    }
    let ours: Vec<String> = desktop
        .split(':')
        .map(|d| d.trim().to_ascii_lowercase())
        .filter(|d| !d.is_empty())
        .collect();
    let named = |key: &str| {
        list(k.get(key).map(String::as_str))
            .iter()
            .any(|d| ours.contains(&d.to_ascii_lowercase()))
    };
    if k.contains_key("OnlyShowIn") && !named("OnlyShowIn") || named("NotShowIn") {
        return None;
    }
    let exec = k.get("Exec")?.trim().to_string();
    if exec.is_empty() {
        return None;
    }
    let name = localized(&k, "Name", locale)?.trim().to_string();
    if name.is_empty() {
        return None;
    }
    let mut other_names = Vec::new();
    let mut add = |s: &str| {
        let s = s.trim();
        if !s.is_empty() && s != name && !other_names.iter().any(|o: &String| o == s) {
            other_names.push(s.to_string());
        }
    };
    if let Some(n) = k.get("Name") {
        add(n);
    }
    for g in [
        localized(&k, "GenericName", locale),
        k.get("GenericName").map(String::as_str),
    ]
    .into_iter()
    .flatten()
    {
        add(g);
    }
    for w in list(localized(&k, "Keywords", locale))
        .into_iter()
        .chain(list(k.get("Keywords").map(String::as_str)))
    {
        add(&w);
    }
    Some(Entry {
        id: id.to_string(),
        name,
        other_names,
        exec,
        terminal: yes("Terminal"),
    })
}

/// The program and arguments of an Exec line, field codes dropped (nothing
/// is opened with the app: `%f %F %u %U` go away), `%c` as the app's name,
/// `%k` as the file's path. Quoting by the spec: double quotes, with `\"`,
/// `` \` ``, `\$` and `\\` inside them. Err for a line that is not well formed.
pub fn exec_args(exec: &str, name: &str, path: &str) -> Result<Vec<String>, String> {
    let mut args: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut started = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' => quoted = false,
                '\\' => match chars.next() {
                    Some(e @ ('"' | '`' | '$' | '\\')) => cur.push(e),
                    Some(other) => {
                        cur.push('\\');
                        cur.push(other);
                    }
                    None => return Err("an Exec line ends inside an escape".into()),
                },
                _ => cur.push(c),
            }
            continue;
        }
        match c {
            '"' => {
                quoted = true;
                started = true;
            }
            ' ' | '\t' => {
                if started {
                    args.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            '%' => {
                started = true;
                match chars.next() {
                    Some('%') => cur.push('%'),
                    Some('c') => cur.push_str(name),
                    Some('k') => cur.push_str(path),
                    Some('f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N' | 'v' | 'm' | 'i') => {}
                    Some(other) => return Err(format!("unknown field code %{other} in an Exec line")),
                    None => return Err("an Exec line ends with %".into()),
                }
            }
            _ => {
                cur.push(c);
                started = true;
            }
        }
    }
    if quoted {
        return Err("an Exec line has an unclosed quote".into());
    }
    if started {
        args.push(cur);
    }
    // A field code alone (`%U`) leaves an empty argument: not an argument.
    args.retain(|a| !a.is_empty());
    if args.is_empty() {
        return Err("an Exec line with nothing to run".into());
    }
    Ok(args)
}

/// The desktop file id of a file found at `rel` under `applications/`.
pub fn file_id(rel: &str) -> String {
    rel.trim_start_matches('/').replace('/', "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIREFOX: &str = "[Desktop Entry]\nVersion=1.0\nName=Firefox Web Browser\nName[pt_BR]=Navegador Web Firefox\n\
GenericName=Web Browser\nGenericName[pt_BR]=Navegador web\nKeywords=Internet;WWW;Browser;\nKeywords[pt_BR]=internet;navegador;\n\
Exec=firefox %u\nTerminal=false\nType=Application\n\n[Desktop Action new-window]\nName=New Window\nExec=firefox --new-window %u\n";

    #[test]
    fn an_app_has_its_names_in_both_languages_and_its_exec() {
        let e = entry("firefox.desktop", FIREFOX, "pt_BR.UTF-8", "ubuntu:GNOME").unwrap();
        assert_eq!(e.name, "Navegador Web Firefox");
        assert!(e.other_names.contains(&"Firefox Web Browser".to_string()));
        assert!(e.other_names.contains(&"Navegador web".to_string()));
        assert!(e.other_names.contains(&"Web Browser".to_string()));
        assert!(e.other_names.contains(&"navegador".to_string()));
        assert_eq!(e.exec, "firefox %u", "the action's Exec is not the app's");
        let en = entry("firefox.desktop", FIREFOX, "en_US.UTF-8", "GNOME").unwrap();
        assert_eq!(en.name, "Firefox Web Browser");
        assert_eq!(
            localized(&keys(FIREFOX), "Name", "pt.UTF-8"),
            Some("Firefox Web Browser")
        );
    }

    #[test]
    fn hidden_and_other_desktops_apps_are_left_out() {
        let base = "[Desktop Entry]\nType=Application\nName=X\nExec=x\n";
        assert!(entry("x.desktop", base, "C", "GNOME").is_some());
        assert!(entry("x.desktop", &format!("{base}NoDisplay=true\n"), "C", "GNOME").is_none());
        assert!(entry("x.desktop", &format!("{base}Hidden=true\n"), "C", "GNOME").is_none());
        assert!(entry("x.desktop", &format!("{base}OnlyShowIn=KDE;\n"), "C", "ubuntu:GNOME").is_none());
        assert!(
            entry(
                "x.desktop",
                &format!("{base}OnlyShowIn=KDE;GNOME;\n"),
                "C",
                "ubuntu:GNOME"
            )
            .is_some()
        );
        assert!(entry("x.desktop", &format!("{base}NotShowIn=GNOME;\n"), "C", "ubuntu:GNOME").is_none());
        assert!(entry("x.desktop", "[Desktop Entry]\nType=Link\nName=X\nURL=x\n", "C", "").is_none());
        assert!(entry("x.desktop", "[Desktop Entry]\nType=Application\nName=X\n", "C", "").is_none());
        assert!(entry("x.desktop", "[Other]\nType=Application\nName=X\nExec=x\n", "C", "").is_none());
    }

    #[test]
    fn exec_lines_drop_field_codes_and_keep_quoted_arguments() {
        let a = |e: &str| exec_args(e, "Files", "/usr/share/applications/f.desktop").unwrap();
        assert_eq!(a("firefox %u"), ["firefox"]);
        assert_eq!(a("nautilus --new-window %U"), ["nautilus", "--new-window"]);
        assert_eq!(
            a("/usr/bin/flatpak run --branch=stable --command=app com.x.App @@u %U @@"),
            [
                "/usr/bin/flatpak",
                "run",
                "--branch=stable",
                "--command=app",
                "com.x.App",
                "@@u",
                "@@"
            ]
        );
        assert_eq!(
            a(r#"sh -c "echo \"hi there\" \$HOME" %F"#),
            ["sh", "-c", r#"echo "hi there" $HOME"#]
        );
        assert_eq!(
            a("app --title=%c --desktop %k"),
            ["app", "--title=Files", "--desktop", "/usr/share/applications/f.desktop"]
        );
        assert_eq!(a("app 100%%"), ["app", "100%"]);
        assert_eq!(a(r#""/opt/My App/run" --x"#), ["/opt/My App/run", "--x"]);
        assert!(exec_args(r#"app "open"#, "", "").is_err());
        assert!(exec_args("app %z", "", "").is_err());
        assert!(exec_args("%U", "", "").is_err());
        // The file's own escapes first: `\\` is one backslash, `\s` a space.
        let k = keys("[Desktop Entry]\nExec=app \\s\"a\\\\\\\\b\"\n");
        assert_eq!(k["Exec"], "app  \"a\\\\b\"");
        assert_eq!(exec_args(&k["Exec"], "", "").unwrap(), ["app", "a\\b"]);
    }

    #[test]
    fn file_ids_join_subfolders_with_dashes() {
        assert_eq!(file_id("org.gnome.Nautilus.desktop"), "org.gnome.Nautilus.desktop");
        assert_eq!(file_id("kde4/konsole.desktop"), "kde4-konsole.desktop");
    }
}
