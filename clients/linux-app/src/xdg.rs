//! Where things are on a Linux desktop, by the XDG Base Directory and user
//! directories specs. Pure: the environment and file contents come in.

use std::path::PathBuf;

/// The folders apps are listed in, most important first: a desktop file id
/// found in an earlier one hides the same id in later ones.
pub fn application_dirs(env: &dyn Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let home = env("HOME").unwrap_or_default();
    let set = |k: &str| env(k).filter(|v| !v.trim().is_empty());
    let data_home = set("XDG_DATA_HOME").unwrap_or_else(|| format!("{home}/.local/share"));
    let data_dirs = set("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if p.is_absolute() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    add(PathBuf::from(&data_home).join("applications"));
    for d in data_dirs.split(':').filter(|d| !d.is_empty()) {
        add(PathBuf::from(d).join("applications"));
    }
    // Flatpak and Snap apps, when the session did not add their folders.
    add(PathBuf::from(&data_home).join("flatpak/exports/share/applications"));
    add(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    add(PathBuf::from("/var/lib/snapd/desktop/applications"));
    dirs
}

/// The user directories: `XDG_DOWNLOAD_DIR="$HOME/Downloads"` lines of
/// `~/.config/user-dirs.dirs`, as (name, absolute path). Only `$HOME/...`
/// and absolute paths count, as the spec says.
pub fn user_dirs(text: &str, home: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Some(name) = key.trim().strip_prefix("XDG_").and_then(|k| k.strip_suffix("_DIR")) else {
            continue;
        };
        let value = value.trim();
        let Some(value) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
            continue;
        };
        let value = value.replace("\\\"", "\"");
        let path = if let Some(rest) = value.strip_prefix("$HOME") {
            if !(rest.is_empty() || rest.starts_with('/')) {
                continue;
            }
            format!("{home}{rest}")
        } else if value.starts_with('/') {
            value
        } else {
            continue;
        };
        // The home folder itself means "this folder is not set".
        if path.trim_end_matches('/') == home.trim_end_matches('/') {
            continue;
        }
        out.push((name.to_string(), path));
    }
    out
}

/// The user's language for app names: LC_ALL, LC_MESSAGES, then LANG.
pub fn locale(env: &dyn Fn(&str) -> Option<String>) -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| env(k).filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "C".into())
}

/// Whether the user's language is Portuguese (`pt_BR.UTF-8`, `pt_PT`, `pt`).
pub fn portuguese(locale: &str) -> bool {
    let l = locale.to_ascii_lowercase();
    l == "pt" || l.starts_with("pt_") || l.starts_with("pt.") || l.starts_with("pt@")
}

/// The user's configuration folder (`~/.config`).
pub fn config_home(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    match env("XDG_CONFIG_HOME").filter(|v| v.starts_with('/')) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(env("HOME").unwrap_or_default()).join(".config"),
    }
}

/// Where the app keeps its settings and its data.
pub fn config_dir(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    config_home(env).join("freefall")
}

pub fn data_dir(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    match env("XDG_DATA_HOME").filter(|v| v.starts_with('/')) {
        Some(dir) => PathBuf::from(dir).join("freefall"),
        None => PathBuf::from(env("HOME").unwrap_or_default()).join(".local/share/freefall"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn apps_are_looked_for_in_the_users_folders_first() {
        let dirs = application_dirs(&env(&[("HOME", "/home/ana")]));
        assert_eq!(dirs[0], PathBuf::from("/home/ana/.local/share/applications"));
        assert_eq!(dirs[1], PathBuf::from("/usr/local/share/applications"));
        assert_eq!(dirs[2], PathBuf::from("/usr/share/applications"));
        assert!(dirs.contains(&PathBuf::from("/var/lib/flatpak/exports/share/applications")));
        let dirs = application_dirs(&env(&[
            ("HOME", "/home/ana"),
            ("XDG_DATA_HOME", "/data"),
            ("XDG_DATA_DIRS", "/usr/share:/var/lib/snapd/desktop:relative"),
        ]));
        assert_eq!(dirs[0], PathBuf::from("/data/applications"));
        assert_eq!(dirs[1], PathBuf::from("/usr/share/applications"));
        assert_eq!(dirs[2], PathBuf::from("/var/lib/snapd/desktop/applications"));
        assert!(!dirs.iter().any(|d| d.starts_with("relative")));
    }

    #[test]
    fn user_dirs_follow_the_users_file() {
        let text = "# written by xdg-user-dirs-update\nXDG_DESKTOP_DIR=\"$HOME/Área de Trabalho\"\n\
XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\nXDG_TEMPLATES_DIR=\"$HOME/\"\nXDG_MUSIC_DIR=\"/mnt/música\"\n\
XDG_VIDEOS_DIR=relative\nXDG_PICTURES_DIR=\"$HOMEfoo\"\n";
        let dirs = user_dirs(text, "/home/ana");
        assert_eq!(
            dirs,
            [
                ("DESKTOP".to_string(), "/home/ana/Área de Trabalho".to_string()),
                ("DOWNLOAD".to_string(), "/home/ana/Downloads".to_string()),
                ("MUSIC".to_string(), "/mnt/música".to_string()),
            ]
        );
    }

    #[test]
    fn the_language_and_the_apps_folders() {
        assert_eq!(locale(&env(&[("LANG", "pt_BR.UTF-8")])), "pt_BR.UTF-8");
        assert_eq!(
            locale(&env(&[("LANG", "pt_BR.UTF-8"), ("LC_ALL", "en_US.UTF-8")])),
            "en_US.UTF-8"
        );
        assert_eq!(locale(&env(&[])), "C");
        assert!(portuguese("pt_BR.UTF-8") && portuguese("pt_PT") && portuguese("pt"));
        assert!(!portuguese("en_US.UTF-8") && !portuguese("C") && !portuguese("ptx"));
        assert_eq!(
            config_dir(&env(&[("HOME", "/home/ana")])),
            PathBuf::from("/home/ana/.config/freefall")
        );
        assert_eq!(
            config_dir(&env(&[("HOME", "/h"), ("XDG_CONFIG_HOME", "/c")])),
            PathBuf::from("/c/freefall")
        );
        assert_eq!(
            data_dir(&env(&[("HOME", "/home/ana")])),
            PathBuf::from("/home/ana/.local/share/freefall")
        );
    }
}
