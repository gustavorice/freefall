//! The API keys, apart from the settings: `~/.config/freefall/keys`, a file
//! only the user can read (0600, in a 0700 folder), one `NAME=value` line
//! per key, named by the environment variable the brain reads it from. The
//! app gives them only to the brain it starts; the Settings page never sends
//! one back.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// One writer at a time (the Settings page's thread and the app's).
static WRITING: Mutex<()> = Mutex::new(());

const HEADER: &str = "# Freefall API keys. Only you can read this file; the app gives them only to its brain.\n";

/// A key's name: an environment variable's (`GROQ_API_KEY`).
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && !name.as_bytes()[0].is_ascii_digit()
}

/// A key's value: one line of printable text without spaces.
pub fn valid_value(value: &str) -> bool {
    !value.is_empty() && value.len() <= 4096 && value.chars().all(|c| !c.is_control() && !c.is_whitespace())
}

/// The keys in a file's text, in order; lines that are not keys are skipped.
pub fn parse(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let (name, value) = (name.trim(), value.trim());
        if valid_name(name) && valid_value(value) {
            out.retain(|(n, _)| n != name);
            out.push((name.to_string(), value.to_string()));
        }
    }
    out
}

/// The file's text for `keys`.
pub fn format(keys: &[(String, String)]) -> String {
    let mut out = String::from(HEADER);
    for (name, value) in keys {
        out.push_str(&format!("{name}={value}\n"));
    }
    out
}

/// The keys file at `path`.
#[derive(Clone, Debug)]
pub struct KeyFile {
    pub path: PathBuf,
}

impl KeyFile {
    pub fn new(path: PathBuf) -> KeyFile {
        KeyFile { path }
    }

    fn all(&self) -> Vec<(String, String)> {
        std::fs::read_to_string(&self.path)
            .map(|t| parse(&t))
            .unwrap_or_default()
    }

    /// The key saved under `name`.
    pub fn read(&self, name: &str) -> Option<String> {
        self.all().into_iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// Save (or replace) the key `name`.
    pub fn write(&self, name: &str, value: &str) -> Result<(), String> {
        let value = value.trim();
        if !valid_name(name) {
            return Err(format!("not a key name: {name}"));
        }
        if !valid_value(value) {
            return Err("a key is one line, without spaces".into());
        }
        let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let mut keys = self.all();
        keys.retain(|(n, _)| n != name);
        keys.push((name.to_string(), value.to_string()));
        write_private(&self.path, &format(&keys))
    }
}

/// Write `text` to `path` so that only the user can read it: a 0700 folder,
/// a 0600 file written beside it and renamed over the old one.
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    let dir = path.parent().ok_or("the keys file has no folder")?;
    let io = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(io)?;
    let part = path.with_extension("part");
    let _ = std::fs::remove_file(&part);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    {
        use std::io::Write;
        let mut f = options.open(&part).map_err(io)?;
        f.write_all(text.as_bytes()).map_err(io)?;
        f.sync_all().map_err(io)?;
    }
    std::fs::rename(&part, path).map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("freefall-keys-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn names_are_environment_variables_and_values_one_word() {
        assert!(valid_name("GROQ_API_KEY") && valid_name("A1"));
        for bad in ["", "groq", "A-B", "1A", "A B", "A=B"] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert!(valid_value("gsk_abc-DEF.123"));
        for bad in ["", "a b", "a\nb", "a\tb", "a\0b"] {
            assert!(!valid_value(bad), "{bad:?}");
        }
        assert!(!valid_value(&"x".repeat(4097)));
    }

    #[test]
    fn the_file_keeps_one_value_per_name_and_skips_what_is_not_a_key() {
        let text = "# c\nGROQ_API_KEY=one\nnonsense\nlower=x\nGEMINI_API_KEY = two \nGROQ_API_KEY=three\nEMPTY=\n";
        let keys = parse(text);
        assert_eq!(
            keys,
            [
                ("GEMINI_API_KEY".to_string(), "two".to_string()),
                ("GROQ_API_KEY".to_string(), "three".to_string())
            ]
        );
        assert_eq!(parse(&format(&keys)), keys);
        assert!(format(&keys).starts_with('#'));
    }

    #[test]
    fn keys_are_saved_where_only_the_user_can_read_them() {
        let dir = scratch("save");
        let file = KeyFile::new(dir.join("cfg/keys"));
        assert_eq!(file.read("GROQ_API_KEY"), None);
        file.write("GROQ_API_KEY", " gsk_1 ").unwrap();
        file.write("GEMINI_API_KEY", "AIza2").unwrap();
        file.write("GROQ_API_KEY", "gsk_3").unwrap();
        assert_eq!(file.read("GROQ_API_KEY").as_deref(), Some("gsk_3"));
        assert_eq!(file.read("GEMINI_API_KEY").as_deref(), Some("AIza2"));
        assert!(file.write("GROQ_API_KEY", "two words").is_err());
        assert!(file.write("bad name", "x").is_err());
        assert_eq!(
            file.read("GROQ_API_KEY").as_deref(),
            Some("gsk_3"),
            "a refused key changes nothing"
        );
        assert!(!dir.join("cfg/keys.part").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir.join("cfg/keys")), 0o600);
            assert_eq!(mode(&dir.join("cfg")), 0o700);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
