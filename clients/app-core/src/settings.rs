//! What the app remembers: the model, the voice, the mode, whether drive
//! mode is allowed. `key=value` lines in `settings.txt`
//! (`%APPDATA%\Freefall` on Windows, `~/.config/freefall` on Linux). Keys are
//! never stored here: each app keeps them apart (the Windows Credential
//! Manager; a file only the user can read on Linux), and gives them only to
//! the brain process it starts, as its environment.

use freefall_client_core::protocol::Mode;

/// A model vendor the app offers, as the brain names it.
#[derive(Debug, PartialEq, Eq)]
pub struct Vendor {
    /// Stored in the settings.
    pub id: &'static str,
    /// Shown on its button.
    pub name: &'static str,
    /// The brain's provider prefix (`vendor:model`).
    pub spec: &'static str,
    /// The environment variable the brain reads the key from; None: no key.
    pub key_env: Option<&'static str>,
    /// Used when the model field is empty.
    pub model: &'static str,
    /// Where to get a key, shown next to the key field.
    pub key_url: &'static str,
    /// Asks for the server's address (any OpenAI-compatible endpoint).
    pub endpoint: bool,
}

/// Gemini first: its Flash-Lite models are fast, see images, and have a free
/// tier. The other defaults are the Mac app's.
pub const VENDORS: &[Vendor] = &[
    Vendor {
        id: "gemini",
        name: "Google Gemini",
        spec: "gemini",
        key_env: Some("GEMINI_API_KEY"),
        model: "gemini-3.5-flash-lite",
        key_url: "aistudio.google.com/apikey",
        endpoint: false,
    },
    Vendor {
        id: "openrouter",
        name: "OpenRouter",
        spec: "openrouter",
        key_env: Some("OPENROUTER_API_KEY"),
        model: "google/gemini-3.1-flash-lite",
        key_url: "openrouter.ai/keys",
        endpoint: false,
    },
    Vendor {
        id: "openai",
        name: "OpenAI",
        spec: "openai",
        key_env: Some("OPENAI_API_KEY"),
        model: "gpt-6-luna",
        key_url: "platform.openai.com/api-keys",
        endpoint: false,
    },
    Vendor {
        id: "anthropic",
        name: "Anthropic (Claude)",
        spec: "anthropic",
        key_env: Some("ANTHROPIC_API_KEY"),
        model: "claude-haiku-5-5",
        key_url: "console.anthropic.com/settings/keys",
        endpoint: false,
    },
    Vendor {
        id: "groq",
        name: "Groq",
        spec: "groq",
        key_env: Some("GROQ_API_KEY"),
        model: "qwen/qwen3.8-27b",
        key_url: "console.groq.com/keys",
        endpoint: false,
    },
    Vendor {
        id: "ollama",
        name: "Ollama (local)",
        spec: "ollama",
        key_env: None,
        model: "qwen2.5vl:7b",
        key_url: "",
        endpoint: false,
    },
    Vendor {
        id: "lmstudio",
        name: "LM Studio (local)",
        spec: "lmstudio",
        key_env: None,
        model: "qwen2.5-vl-7b-instruct",
        key_url: "",
        endpoint: false,
    },
    Vendor {
        id: "other",
        name: "OpenAI-compatible",
        spec: "openai-compatible",
        key_env: Some("OPENAI_COMPATIBLE_API_KEY"),
        model: "",
        key_url: "",
        endpoint: true,
    },
    // A scripted model for a first look: no key, no network, dry run only.
    Vendor {
        id: "demo",
        name: "Demo",
        spec: "fake",
        key_env: None,
        model: "demo",
        key_url: "",
        endpoint: false,
    },
];

pub fn vendor(id: &str) -> Option<&'static Vendor> {
    VENDORS.iter().find(|v| v.id == id)
}

/// Who turns the user's speech into text for the brain (the brain's
/// `--stt`). The AI that thinks may be any; these three can also listen,
/// and Gemini and Groq have free tiers.
#[derive(Debug, PartialEq, Eq)]
pub struct Voice {
    /// Stored in the settings, and the [`Vendor`] whose key it uses.
    pub id: &'static str,
    pub stt: &'static str,
    pub key_env: &'static str,
}

pub const VOICES: &[Voice] = &[
    Voice {
        id: "gemini",
        stt: "gemini:gemini-3.5-flash-lite",
        key_env: "GEMINI_API_KEY",
    },
    Voice {
        id: "groq",
        stt: "groq:whisper-large-v3-turbo",
        key_env: "GROQ_API_KEY",
    },
    Voice {
        id: "openai",
        stt: "openai:gpt-4o-mini-transcribe",
        key_env: "OPENAI_API_KEY",
    },
];

pub fn voice(id: &str) -> Option<&'static Voice> {
    VOICES.iter().find(|v| v.id == id)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub vendor: String,
    /// Empty: the vendor's default.
    pub model: String,
    /// The OpenAI-compatible server's base URL (vendor "other").
    pub endpoint: String,
    pub mode: Mode,
    /// The user said yes to drive mode (the real pointer and keyboard).
    pub drive_allowed: bool,
    /// Who listens ([`VOICES`]); empty: the first that has a key, the AI's
    /// own vendor first.
    pub voice: String,
    /// A brain someone else runs (`ws://127.0.0.1:PORT/v1/session`); empty:
    /// the app starts its own.
    pub brain_url: String,
    /// A Freefall checkout whose `.venv` runs the brain; empty: look next to
    /// the app, then use the brain inside it.
    pub brain_folder: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            vendor: VENDORS[0].id.into(),
            model: String::new(),
            endpoint: String::new(),
            // The mouse and keyboard, as people expect; the first request
            // asks for consent before anything moves.
            mode: Mode::Drive,
            drive_allowed: false,
            voice: String::new(),
            brain_url: String::new(),
            brain_folder: String::new(),
        }
    }
}

/// One line, no `=` trouble: a value never spans lines.
fn clean(v: &str) -> String {
    v.replace(['\r', '\n'], " ").trim().to_string()
}

impl Settings {
    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim();
            match k.trim() {
                "vendor" if vendor(v).is_some() => s.vendor = v.into(),
                "model" => s.model = clean(v),
                "endpoint" => s.endpoint = clean(v),
                "mode" => s.mode = Mode::parse(v).unwrap_or(s.mode),
                "drive_allowed" => s.drive_allowed = v == "true",
                "voice" if voice(v).is_some() => s.voice = v.into(),
                "brain_url" => s.brain_url = clean(v),
                "brain_folder" => s.brain_folder = clean(v),
                _ => {}
            }
        }
        s
    }

    pub fn to_text(&self) -> String {
        let mut out = String::from("# Freefall. API keys are kept apart, never in this file.\n");
        let mut put = |k: &str, v: &str| out.push_str(&format!("{k}={}\n", clean(v)));
        put("vendor", &self.vendor);
        put("model", &self.model);
        put("endpoint", &self.endpoint);
        put("mode", self.mode.as_str());
        put("drive_allowed", if self.drive_allowed { "true" } else { "false" });
        put("voice", &self.voice);
        put("brain_url", &self.brain_url);
        put("brain_folder", &self.brain_folder);
        out
    }

    pub fn vendor(&self) -> &'static Vendor {
        vendor(&self.vendor).unwrap_or(&VENDORS[0])
    }

    pub fn model(&self) -> String {
        let m = self.model.trim();
        if m.is_empty() {
            self.vendor().model.to_string()
        } else {
            m.to_string()
        }
    }

    /// The brain's `--provider`, e.g. `gemini:gemini-3.5-flash-lite`.
    pub fn spec(&self) -> String {
        format!("{}:{}", self.vendor().spec, self.model())
    }

    /// The mode a request really runs in: the Demo model replays a script
    /// without looking, so it only ever shows what it would do.
    pub fn effective_mode(&self) -> Mode {
        if self.vendor().spec == "fake" {
            Mode::DryRun
        } else {
            self.mode
        }
    }

    /// Who listens: the chosen voice when its key is saved; else the AI's
    /// own vendor when it can listen and has a key; else the first voice
    /// with a key. None: nobody can, and speaking needs a key first.
    /// `key` reads a saved key by its environment variable's name.
    pub fn voice_for(&self, key: &dyn Fn(&str) -> Option<String>) -> Option<&'static Voice> {
        let has = |v: &Voice| key(v.key_env).is_some_and(|k| !k.trim().is_empty());
        if let Some(v) = voice(&self.voice) {
            return has(v).then_some(v);
        }
        voice(&self.vendor)
            .filter(|v| has(v))
            .or_else(|| VOICES.iter().find(|v| has(v)))
    }

    /// The voice Settings sets up: the chosen one; else the AI's own vendor
    /// when it can listen; else whoever listens now; else Gemini, whose key
    /// is free.
    pub fn voice_shown(&self, key: &dyn Fn(&str) -> Option<String>) -> &'static Voice {
        voice(&self.voice)
            .or_else(|| voice(&self.vendor))
            .or_else(|| self.voice_for(key))
            .unwrap_or(&VOICES[0])
    }

    /// The environment of the brain the app starts: the vendor's key, the
    /// voice's key, and the endpoint of an OpenAI-compatible server. `key`
    /// reads the app's saved keys.
    pub fn brain_env(&self, key: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
        let v = self.vendor();
        let mut env: Vec<(String, String)> = Vec::new();
        let names = v.key_env.into_iter().chain(self.voice_for(key).map(|x| x.key_env));
        for name in names {
            if let Some(k) = key(name).filter(|k| !k.trim().is_empty()) {
                if !env.iter().any(|(n, _)| n == name) {
                    env.push((name.to_string(), k.trim().to_string()));
                }
            }
        }
        if v.endpoint && !self.endpoint.trim().is_empty() {
            env.push((
                "FREEFALL_OPENAI_COMPATIBLE_BASE_URL".into(),
                self.endpoint.trim().to_string(),
            ));
        }
        env
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_ignores_what_it_does_not_know() {
        let mut s = Settings::default();
        assert_eq!(
            (s.vendor.as_str(), s.mode, s.drive_allowed, s.brain_url.as_str()),
            ("gemini", Mode::Drive, false, "")
        );
        s.vendor = "groq".into();
        s.model = "  some/model\n".into();
        s.mode = Mode::Background;
        s.drive_allowed = true;
        s.voice = "openai".into();
        let back = Settings::parse(&s.to_text());
        assert_eq!(back.model, "some/model");
        assert_eq!(
            (back.vendor.as_str(), back.mode, back.drive_allowed, back.voice.as_str()),
            ("groq", Mode::Background, true, "openai")
        );
        let odd = Settings::parse(
            "vendor=nobody\nmode=flying\nvoice=parrot\nposition=1,2\nnonsense\nbrain_url= ws://127.0.0.1:9/v1/session \n",
        );
        assert_eq!(
            (odd.vendor.as_str(), odd.mode, odd.voice.as_str()),
            ("gemini", Mode::Drive, "")
        );
        assert_eq!(odd.brain_url, "ws://127.0.0.1:9/v1/session");
    }

    #[test]
    fn spec_env_and_the_demo_dry_run() {
        let mut s = Settings::default();
        assert_eq!(s.spec(), "gemini:gemini-3.5-flash-lite");
        let gemini = |name: &str| (name == "GEMINI_API_KEY").then(|| " k1 ".to_string());
        let blank = |_: &str| Some("  ".to_string());
        let none = |_: &str| None;
        assert_eq!(
            s.brain_env(&gemini),
            vec![("GEMINI_API_KEY".to_string(), "k1".to_string())]
        );
        assert!(s.brain_env(&blank).is_empty() && s.brain_env(&none).is_empty());
        s.vendor = "other".into();
        s.model = "my-vlm".into();
        s.endpoint = "http://127.0.0.1:9000/v1".into();
        assert_eq!(s.spec(), "openai-compatible:my-vlm");
        assert_eq!(
            s.brain_env(&none),
            vec![(
                "FREEFALL_OPENAI_COMPATIBLE_BASE_URL".to_string(),
                "http://127.0.0.1:9000/v1".to_string()
            )]
        );
        s.vendor = "demo".into();
        s.model.clear();
        assert_eq!((s.spec().as_str(), s.effective_mode()), ("fake:demo", Mode::DryRun));
        s.vendor = "ollama".into();
        assert_eq!((s.vendor().key_env, s.effective_mode()), (None, Mode::Drive));
        assert!(
            VENDORS
                .iter()
                .all(|v| v.key_env.is_none() || v.key_env.unwrap().ends_with("_API_KEY"))
        );
    }

    #[test]
    fn the_voice_is_whoever_can_listen() {
        let keys =
            |saved: &'static [&'static str]| move |name: &str| saved.contains(&name).then(|| format!("key-of-{name}"));
        // Claude thinks; only a Groq key is saved: Groq listens.
        let claude = Settings {
            vendor: "anthropic".into(),
            ..Settings::default()
        };
        let groq_only = keys(&["ANTHROPIC_API_KEY", "GROQ_API_KEY"]);
        assert_eq!(
            claude.voice_for(&groq_only).map(|v| v.stt),
            Some("groq:whisper-large-v3-turbo")
        );
        assert_eq!(
            claude.brain_env(&groq_only),
            vec![
                ("ANTHROPIC_API_KEY".to_string(), "key-of-ANTHROPIC_API_KEY".to_string()),
                ("GROQ_API_KEY".to_string(), "key-of-GROQ_API_KEY".to_string()),
            ]
        );
        // The AI's own vendor listens first, and its key goes once.
        let openai = Settings {
            vendor: "openai".into(),
            ..Settings::default()
        };
        let all = keys(&["GEMINI_API_KEY", "GROQ_API_KEY", "OPENAI_API_KEY"]);
        assert_eq!(openai.voice_for(&all).map(|v| v.id), Some("openai"));
        assert_eq!(openai.brain_env(&all).len(), 1);
        // Otherwise Gemini, Groq, OpenAI, in that order.
        assert_eq!(claude.voice_for(&all).map(|v| v.id), Some("gemini"));
        // A chosen voice without its key: nobody listens.
        let chosen = Settings {
            voice: "openai".into(),
            ..claude.clone()
        };
        assert_eq!(chosen.voice_for(&groq_only), None);
        assert_eq!(chosen.voice_for(&all).map(|v| v.id), Some("openai"));
        assert_eq!(claude.voice_for(&keys(&["ANTHROPIC_API_KEY"])), None);
        assert!(
            VOICES
                .iter()
                .all(|v| vendor(v.id).and_then(|x| x.key_env) == Some(v.key_env))
        );
        // Settings sets up the chosen voice, else the AI's own, else who
        // listens now, else Gemini.
        assert_eq!(chosen.voice_shown(&groq_only).id, "openai");
        assert_eq!(openai.voice_shown(&keys(&[])).id, "openai");
        assert_eq!(claude.voice_shown(&groq_only).id, "groq");
        assert_eq!(claude.voice_shown(&keys(&[])).id, "gemini");
    }
}
