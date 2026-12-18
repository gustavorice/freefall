//! `open "name"` on Windows: which installed app, website or folder a name
//! means. Pure, so it is tested on any OS; `win::open` lists the Start
//! menu's apps, finds the known folders and opens what this picks.
//!
//! In this order: a web address (`https://…`, `youtube.com`), a folder's
//! path, an app by its exact Start menu name (an installed WhatsApp wins
//! over web.whatsapp.com), Windows Settings, a known folder (Downloads,
//! Documentos, Área de Trabalho…), a well-known website (YouTube, Google,
//! Gmail…), then an app whose name has the words (`chrome` is Google
//! Chrome). Nothing else opens: no files, no programs by path, no network
//! paths, no other kinds of address.

use freefall_client_core::backend::Opened;

pub const NOT_FOUND: &str = "open_not_found";
const BAD_ADDRESS: &str = "bad_command: open takes web addresses (http, https) and Settings pages (ms-settings:) only";

/// An app the Start menu lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// The name the Start menu shows.
    pub name: String,
    /// What opens it: `shell:AppsFolder\<id>`, or the shortcut's path.
    pub launch: String,
}

/// Folders every user has, by the shell's names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Known {
    Downloads,
    Documents,
    Desktop,
    Pictures,
    Music,
    Videos,
    Profile,
    ThisPc,
    RecycleBin,
}

impl Known {
    /// The shell's own name for it, which ShellExecute opens.
    pub fn shell(self) -> &'static str {
        match self {
            Known::Downloads => "shell:Downloads",
            Known::Documents => "shell:Personal",
            Known::Desktop => "shell:Desktop",
            Known::Pictures => "shell:My Pictures",
            Known::Music => "shell:My Music",
            Known::Videos => "shell:My Video",
            Known::Profile => "shell:Profile",
            Known::ThisPc => "shell:MyComputerFolder",
            Known::RecycleBin => "shell:RecycleBinFolder",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Known::Downloads => "Downloads",
            Known::Documents => "Documents",
            Known::Desktop => "Desktop",
            Known::Pictures => "Pictures",
            Known::Music => "Music",
            Known::Videos => "Videos",
            Known::Profile => "Home",
            Known::ThisPc => "This PC",
            Known::RecycleBin => "Recycle Bin",
        }
    }
}

/// What the resolver may ask of the computer.
pub trait Env {
    /// The Start menu's apps.
    fn apps(&mut self) -> Vec<App>;
    fn is_dir(&self, path: &str) -> bool;
    /// A known folder's path; None opens it by its shell name.
    fn known(&self, k: Known) -> Option<String>;
}

/// What `name` stands for, or `open_not_found`.
pub fn resolve(name: &str, env: &mut dyn Env) -> Result<Opened, String> {
    let name = name.trim().trim_matches(['"', '\'']).trim();
    if name.is_empty() {
        return Err(NOT_FOUND.into());
    }
    if let Some(r) = address(name) {
        return r;
    }
    if let Some(r) = folder_path(name, env) {
        return r;
    }
    let query = fold(strip_program_suffix(name));
    let wanted = with_aliases(&query);
    let apps = env.apps();
    // Before the website test: Paint.NET is an app when it is installed.
    if let Some(app) = apps.iter().find(|a| wanted.iter().any(|w| same_name(w, &a.name))) {
        return Ok(app_opened(app));
    }
    if let Some(url) = domain(name) {
        return Ok(site(url));
    }
    if query.is_empty() {
        return Err(NOT_FOUND.into());
    }
    if let Some(o) = builtin(&wanted) {
        return Ok(o);
    }
    if let Some(k) = known_folder(&query) {
        let target = env.known(k).unwrap_or_else(|| k.shell().to_string());
        return Ok(Opened {
            kind: "folder",
            target,
            label: k.label().into(),
        });
    }
    if let Some(url) = known_site(&query) {
        return Ok(site(url.into()));
    }
    if let Some(app) = best_match(&apps, &wanted) {
        return Ok(app_opened(app));
    }
    Err(NOT_FOUND.into())
}

fn app_opened(app: &App) -> Opened {
    Opened {
        kind: "app",
        target: app.launch.clone(),
        label: app.name.clone(),
    }
}

fn site(url: String) -> Opened {
    let host = url.split("://").nth(1).unwrap_or(&url);
    let host = host.split(['/', '?', '#']).next().unwrap_or(host);
    let label = host.strip_prefix("www.").unwrap_or(host).to_string();
    Opened {
        kind: "site",
        target: url,
        label,
    }
}

/// Lowercase, without accents, punctuation as spaces (`+`, `#` and inner
/// dots stay: Notepad++, C#, node.js), one space between words.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        out.push(match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ý' | 'ÿ' => 'y',
            c if c.is_alphanumeric() || matches!(c, '+' | '#' | '.') => c,
            _ => ' ',
        });
    }
    let words: Vec<&str> = out
        .split_whitespace()
        .map(|w| w.trim_matches('.'))
        .filter(|w| !w.is_empty())
        .collect();
    words.join(" ")
}

/// The name as it is, or without what is in parentheses: "Outlook (new)"
/// is Outlook.
fn same_name(query: &str, name: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    if fold(name) == query {
        return true;
    }
    let mut bare = String::new();
    let mut depth = 0u32;
    for c in name.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            c if depth == 0 => bare.push(c),
            _ => {}
        }
    }
    fold(&bare) == query
}

/// `notepad.exe` is Notepad: a program's file name, as a name.
fn strip_program_suffix(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    for ext in [".exe", ".lnk", ".appref-ms"] {
        if lower.ends_with(ext) && !name.contains(['\\', '/']) {
            return &name[..name.len() - ext.len()];
        }
    }
    name
}

/// A full address: http and https open in the browser, ms-settings: in
/// Settings; any other kind is refused. None: not an address.
fn address(s: &str) -> Option<Result<Opened, String>> {
    let lower = s.to_ascii_lowercase();
    let (scheme, rest) = lower.split_once(':')?;
    // `C:\…` is a path, `localhost:8080` a host with a port and
    // "Minecraft: Java Edition" a name, not addresses.
    let is_scheme = scheme.len() > 1
        && scheme.starts_with(|c: char| c.is_ascii_lowercase())
        && scheme
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '-'))
        && !rest.starts_with(|c: char| c.is_ascii_digit() || c.is_whitespace());
    if !is_scheme {
        return None;
    }
    let clean = !s
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | '`' | '\\' | '^'));
    Some(match scheme {
        "http" | "https" => {
            let host = rest.trim_start_matches('/').split(['/', '?', '#']).next().unwrap_or("");
            if clean && rest.starts_with("//") && !host.is_empty() {
                Ok(site(s.to_string()))
            } else {
                Err(BAD_ADDRESS.into())
            }
        }
        "ms-settings"
            if clean
                && rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) =>
        {
            Ok(Opened {
                kind: "app",
                target: lower.clone(),
                label: "Settings".into(),
            })
        }
        _ => Err(BAD_ADDRESS.into()),
    })
}

/// A folder by its path (`D:\Fotos`, `C:/Users/ana/Projetos`). Network paths
/// never open: Windows would sign in to the server to look. None: not a path.
fn folder_path(s: &str, env: &dyn Env) -> Option<Result<Opened, String>> {
    if s.starts_with("\\\\") || s.starts_with("//") {
        return Some(Err("bad_command: open does not open network paths".into()));
    }
    let b = s.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/');
    if !drive {
        return None;
    }
    let path = s.replace('/', "\\");
    if !env.is_dir(&path) {
        return Some(Err(NOT_FOUND.into()));
    }
    let label = path
        .trim_end_matches('\\')
        .rsplit('\\')
        .next()
        .unwrap_or(&path)
        .to_string();
    Some(Ok(Opened {
        kind: "folder",
        target: path,
        label,
    }))
}

/// Extensions of files, which open never takes for a website.
const FILE_EXTENSIONS: &[&str] = &[
    "exe", "msi", "bat", "cmd", "ps1", "vbs", "lnk", "dll", "sys", "ini", "log", "txt", "md", "pdf", "doc", "docx",
    "xls", "xlsx", "ppt", "pptx", "csv", "json", "xml", "htm", "html", "png", "jpg", "jpeg", "gif", "bmp", "svg",
    "mp3", "mp4", "mov", "avi", "mkv", "wav", "zip", "rar", "7z", "iso", "apk", "py", "js", "ts", "rs",
];

/// `youtube.com`, `g1.globo.com/economia`: a website by its name. Returns
/// its https address.
fn domain(s: &str) -> Option<String> {
    if s.chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | '`' | '\\' | '^'))
    {
        return None;
    }
    let host = s.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    let tld = *labels.last()?;
    let label_ok = |l: &&str| {
        !l.is_empty()
            && l.len() <= 63
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    let ok = labels.len() >= 2
        && labels.iter().all(label_ok)
        && (2..=24).contains(&tld.len())
        && tld.chars().all(|c| c.is_ascii_alphabetic())
        && !FILE_EXTENSIONS.contains(&tld);
    ok.then(|| format!("https://{s}"))
}

/// Names that mean the same app, in English and Portuguese, folded.
const ALIASES: &[&[&str]] = &[
    &["notepad", "bloco de notas"],
    &["calculator", "calculadora", "calc"],
    &["settings", "configuracoes", "configuracao", "ajustes", "definicoes"],
    &[
        "file explorer",
        "explorer",
        "windows explorer",
        "explorador de arquivos",
        "explorador de ficheiros",
        "explorador",
    ],
    &["control panel", "painel de controle", "painel de controlo"],
    &["command prompt", "cmd", "prompt de comando", "linha de comandos"],
    &["task manager", "gerenciador de tarefas", "gestor de tarefas"],
    &["photos", "fotos"],
    &["clock", "relogio", "alarms clock", "alarmes e relogio"],
    &["calendar", "calendario"],
    &["microsoft store", "store", "loja", "loja da microsoft"],
    &["snipping tool", "ferramenta de captura"],
    &["visual studio code", "vscode", "vs code"],
    &["whatsapp", "zap", "zapzap", "whats"],
    &["word", "microsoft word"],
    &["excel", "microsoft excel"],
    &["powerpoint", "microsoft powerpoint", "power point"],
    &["edge", "microsoft edge"],
    &["chrome", "google chrome"],
    &["firefox", "mozilla firefox"],
    &["terminal", "windows terminal"],
];

/// The query and the other names of the same app.
fn with_aliases(query: &str) -> Vec<String> {
    let mut out = vec![query.to_string()];
    for group in ALIASES.iter().filter(|g| g.contains(&query)) {
        out.extend(group.iter().filter(|n| **n != query).map(|n| n.to_string()));
    }
    out
}

/// Parts of Windows that open the same way whatever the Start menu lists.
fn builtin(wanted: &[String]) -> Option<Opened> {
    let is = |name: &str| wanted.iter().any(|w| w == name);
    let (target, label) = if is("settings") {
        ("ms-settings:", "Settings")
    } else if is("control panel") {
        ("shell:ControlPanelFolder", "Control Panel")
    } else if is("file explorer") {
        ("explorer.exe", "File Explorer")
    } else {
        return None;
    };
    Some(Opened {
        kind: "app",
        target: target.into(),
        label: label.into(),
    })
}

/// Words around a folder's name: "a pasta de Downloads", "my documents".
const FOLDER_FILLER: &[&str] = &[
    "pasta", "folder", "a", "o", "as", "os", "the", "my", "meu", "meus", "minha", "minhas", "de", "do", "da", "dos",
    "das",
];

const FOLDERS: &[(&str, Known)] = &[
    ("downloads", Known::Downloads),
    ("download", Known::Downloads),
    ("transferencias", Known::Downloads),
    ("documents", Known::Documents),
    ("documentos", Known::Documents),
    ("desktop", Known::Desktop),
    ("area trabalho", Known::Desktop),
    ("ambiente trabalho", Known::Desktop),
    ("pictures", Known::Pictures),
    ("imagens", Known::Pictures),
    ("images", Known::Pictures),
    ("music", Known::Music),
    ("musicas", Known::Music),
    ("musica", Known::Music),
    ("videos", Known::Videos),
    ("home", Known::Profile),
    ("pessoal", Known::Profile),
    ("usuario", Known::Profile),
    ("user", Known::Profile),
    ("profile", Known::Profile),
    ("this pc", Known::ThisPc),
    ("este computador", Known::ThisPc),
    ("computador", Known::ThisPc),
    ("computer", Known::ThisPc),
    ("pc", Known::ThisPc),
    ("recycle bin", Known::RecycleBin),
    ("lixeira", Known::RecycleBin),
    ("reciclagem", Known::RecycleBin),
    ("trash", Known::RecycleBin),
    ("lixo", Known::RecycleBin),
];

fn without(query: &str, filler: &[&str]) -> String {
    query
        .split(' ')
        .filter(|w| !filler.contains(w))
        .collect::<Vec<_>>()
        .join(" ")
}

fn known_folder(query: &str) -> Option<Known> {
    let q = without(query, FOLDER_FILLER);
    if q.is_empty() {
        return None;
    }
    FOLDERS.iter().find(|(name, _)| *name == q).map(|(_, k)| *k)
}

/// Words around a website's name: "o site do YouTube", "whatsapp web".
const SITE_FILLER: &[&str] = &[
    "site", "website", "pagina", "page", "web", "o", "a", "do", "da", "de", "the",
];

const SITES: &[(&str, &str)] = &[
    ("youtube", "https://www.youtube.com/"),
    ("yt", "https://www.youtube.com/"),
    ("google", "https://www.google.com/"),
    ("gmail", "https://mail.google.com/"),
    ("google maps", "https://www.google.com/maps"),
    ("google mapas", "https://www.google.com/maps"),
    ("maps", "https://www.google.com/maps"),
    ("mapas", "https://www.google.com/maps"),
    ("google drive", "https://drive.google.com/"),
    ("drive", "https://drive.google.com/"),
    ("google docs", "https://docs.google.com/"),
    ("docs", "https://docs.google.com/"),
    ("google sheets", "https://docs.google.com/spreadsheets/"),
    ("planilhas google", "https://docs.google.com/spreadsheets/"),
    ("google agenda", "https://calendar.google.com/"),
    ("google calendar", "https://calendar.google.com/"),
    ("google tradutor", "https://translate.google.com/"),
    ("google translate", "https://translate.google.com/"),
    ("tradutor", "https://translate.google.com/"),
    ("google fotos", "https://photos.google.com/"),
    ("google photos", "https://photos.google.com/"),
    ("gemini", "https://gemini.google.com/"),
    ("whatsapp", "https://web.whatsapp.com/"),
    ("zap", "https://web.whatsapp.com/"),
    ("zapzap", "https://web.whatsapp.com/"),
    ("instagram", "https://www.instagram.com/"),
    ("insta", "https://www.instagram.com/"),
    ("facebook", "https://www.facebook.com/"),
    ("messenger", "https://www.messenger.com/"),
    ("x", "https://x.com/"),
    ("twitter", "https://x.com/"),
    ("tiktok", "https://www.tiktok.com/"),
    ("linkedin", "https://www.linkedin.com/"),
    ("netflix", "https://www.netflix.com/"),
    ("spotify", "https://open.spotify.com/"),
    ("prime video", "https://www.primevideo.com/"),
    ("disney+", "https://www.disneyplus.com/"),
    ("disney plus", "https://www.disneyplus.com/"),
    ("globoplay", "https://globoplay.globo.com/"),
    ("g1", "https://g1.globo.com/"),
    ("uol", "https://www.uol.com.br/"),
    ("chatgpt", "https://chatgpt.com/"),
    ("chat gpt", "https://chatgpt.com/"),
    ("claude", "https://claude.ai/"),
    ("outlook", "https://outlook.live.com/"),
    ("hotmail", "https://outlook.live.com/"),
    ("wikipedia", "https://www.wikipedia.org/"),
    ("mercado livre", "https://www.mercadolivre.com.br/"),
    ("discord", "https://discord.com/app"),
    ("telegram", "https://web.telegram.org/"),
    ("twitch", "https://www.twitch.tv/"),
    ("github", "https://github.com/"),
    ("reddit", "https://www.reddit.com/"),
    ("pinterest", "https://www.pinterest.com/"),
];

fn known_site(query: &str) -> Option<&'static str> {
    let find = |q: &str| SITES.iter().find(|(name, _)| *name == q).map(|(_, url)| *url);
    find(query).or_else(|| {
        let q = without(query, SITE_FILLER);
        if q.is_empty() { None } else { find(&q) }
    })
}

/// Start menu entries nobody means by an app's name.
const NOISE: &[&str] = &[
    "uninstall",
    "desinstalar",
    "help",
    "ajuda",
    "readme",
    "leia",
    "manual",
    "documentation",
    "documentacao",
    "license",
    "licenca",
    "support",
    "suporte",
    "website",
    "faq",
    "release",
    "changelog",
];

/// The app whose name has every word of a wanted name, as a word or the
/// start of one: the most exact words, then the fewest other words, then
/// the shortest name.
fn best_match<'a>(apps: &'a [App], wanted: &[String]) -> Option<&'a App> {
    let mut best: Option<((usize, usize, usize), &App)> = None;
    for want in wanted {
        let qw: Vec<&str> = want.split(' ').collect();
        if want.chars().count() < 2 {
            continue;
        }
        for app in apps {
            let name = fold(&app.name);
            let nw: Vec<&str> = name.split(' ').collect();
            if nw.iter().any(|w| NOISE.contains(w) && !qw.contains(w)) {
                continue;
            }
            if !qw.iter().all(|q| nw.iter().any(|w| w.starts_with(q))) {
                continue;
            }
            let exact = qw.iter().filter(|q| nw.contains(q)).count();
            let key = (qw.len() - exact, nw.len().saturating_sub(qw.len()), name.len());
            if best
                .as_ref()
                .is_none_or(|(k, b)| key < *k || (key == *k && app.name < b.name))
            {
                best = Some((key, app));
            }
        }
    }
    best.map(|(_, a)| a)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeEnv {
        apps: Vec<App>,
        dirs: Vec<&'static str>,
        listed: u32,
    }

    impl Env for FakeEnv {
        fn apps(&mut self) -> Vec<App> {
            self.listed += 1;
            self.apps.clone()
        }
        fn is_dir(&self, path: &str) -> bool {
            self.dirs.contains(&path)
        }
        fn known(&self, k: Known) -> Option<String> {
            (k == Known::Downloads).then(|| "C:\\Users\\ana\\Downloads".to_string())
        }
    }

    fn env(names: &[&str]) -> FakeEnv {
        let apps = names
            .iter()
            .map(|n| App {
                name: n.to_string(),
                launch: format!("shell:AppsFolder\\{}", n.replace(' ', "")),
            })
            .collect();
        FakeEnv {
            apps,
            dirs: vec!["D:\\Fotos", "C:\\Users\\ana\\Projetos"],
            listed: 0,
        }
    }

    fn open(e: &mut FakeEnv, name: &str) -> Result<(String, String), String> {
        resolve(name, e).map(|o| (o.kind.to_string(), o.target))
    }

    fn ok(kind: &str, target: &str) -> Result<(String, String), String> {
        Ok((kind.to_string(), target.to_string()))
    }

    #[test]
    fn folds_case_accents_and_punctuation() {
        assert_eq!(fold("  Área de   Trabalho! "), "area de trabalho");
        assert_eq!(fold("Notepad++"), "notepad++");
        assert_eq!(fold("WhatsApp."), "whatsapp");
        assert_eq!(fold("Alarmes & Relógio"), "alarmes relogio");
        assert_eq!(fold("node.js"), "node.js");
    }

    #[test]
    fn web_addresses_and_site_names_open_in_the_browser() {
        let mut e = env(&[]);
        assert_eq!(open(&mut e, "youtube.com"), ok("site", "https://youtube.com"));
        assert_eq!(
            open(&mut e, "g1.globo.com/economia"),
            ok("site", "https://g1.globo.com/economia")
        );
        assert_eq!(
            open(&mut e, "https://www.google.com/search?q=gatos"),
            ok("site", "https://www.google.com/search?q=gatos")
        );
        assert_eq!(open(&mut e, "YouTube"), ok("site", "https://www.youtube.com/"));
        assert_eq!(
            open(&mut e, "o site do YouTube"),
            ok("site", "https://www.youtube.com/")
        );
        assert_eq!(open(&mut e, "Google"), ok("site", "https://www.google.com/"));
        assert_eq!(open(&mut e, "\"gmail\""), ok("site", "https://mail.google.com/"));
        assert_eq!(
            open(&mut e, "WhatsApp"),
            ok("site", "https://web.whatsapp.com/"),
            "no app: the web version"
        );
        assert_eq!(open(&mut e, "whatsapp web"), ok("site", "https://web.whatsapp.com/"));
        assert_eq!(resolve("www.youtube.com", &mut e).unwrap().label, "youtube.com");
        assert_eq!(
            open(&mut e, "ms-settings:network-wifi"),
            ok("app", "ms-settings:network-wifi")
        );
    }

    #[test]
    fn other_addresses_files_and_network_paths_never_open() {
        let mut e = env(&["Notepad"]);
        for bad in [
            "file:///C:/Windows/System32/cmd.exe",
            "javascript:alert(1)",
            "shell:Startup",
            "search-ms:query=x",
            "ms-settings:x&y",
            "http:example.com",
            "https://",
            "https://exa mple.com",
        ] {
            assert!(open(&mut e, bad).unwrap_err().starts_with("bad_command"), "{bad}");
        }
        assert!(
            open(&mut e, "\\\\server\\share")
                .unwrap_err()
                .starts_with("bad_command")
        );
        assert!(open(&mut e, "//server/share").unwrap_err().starts_with("bad_command"));
        assert_eq!(
            open(&mut e, "C:\\Windows\\notepad.exe"),
            Err(NOT_FOUND.into()),
            "only folders by path"
        );
        assert_eq!(open(&mut e, "relatorio.pdf"), Err(NOT_FOUND.into()));
        assert_eq!(
            open(&mut e, "notepad.exe"),
            ok("app", "shell:AppsFolder\\Notepad"),
            "a program's name is its app"
        );
    }

    #[test]
    fn folders_by_path_or_by_name_in_english_and_portuguese() {
        let mut e = env(&[]);
        assert_eq!(open(&mut e, "D:\\Fotos"), ok("folder", "D:\\Fotos"));
        assert_eq!(
            open(&mut e, "C:/Users/ana/Projetos"),
            ok("folder", "C:\\Users\\ana\\Projetos")
        );
        assert_eq!(open(&mut e, "E:\\Nada"), Err(NOT_FOUND.into()));
        assert_eq!(
            open(&mut e, "Downloads"),
            ok("folder", "C:\\Users\\ana\\Downloads"),
            "the folder's real path"
        );
        assert_eq!(
            open(&mut e, "a pasta de downloads"),
            ok("folder", "C:\\Users\\ana\\Downloads")
        );
        assert_eq!(open(&mut e, "Meus Documentos"), ok("folder", "shell:Personal"));
        assert_eq!(open(&mut e, "Área de Trabalho"), ok("folder", "shell:Desktop"));
        assert_eq!(open(&mut e, "the Desktop folder"), ok("folder", "shell:Desktop"));
        assert_eq!(open(&mut e, "Este Computador"), ok("folder", "shell:MyComputerFolder"));
        assert_eq!(open(&mut e, "lixeira"), ok("folder", "shell:RecycleBinFolder"));
        assert_eq!(
            open(&mut e, "a pasta"),
            Err(NOT_FOUND.into()),
            "no folder in filler words"
        );
    }

    #[test]
    fn apps_by_exact_name_win_over_websites_then_by_their_words() {
        let mut e = env(&[
            "WhatsApp",
            "Google Chrome",
            "Microsoft Edge",
            "Outlook (new)",
            "Bloco de Notas",
            "Calculadora",
            "Visual Studio Code",
            "Uninstall Spotify",
            "Spotify",
            "Word",
            "YouTube Music",
            "Microsoft Teams (work or school)",
        ]);
        assert_eq!(
            open(&mut e, "whatsapp"),
            ok("app", "shell:AppsFolder\\WhatsApp"),
            "the app, not the web"
        );
        assert_eq!(open(&mut e, "zap"), ok("app", "shell:AppsFolder\\WhatsApp"));
        assert_eq!(open(&mut e, "Outlook"), ok("app", "shell:AppsFolder\\Outlook(new)"));
        assert_eq!(
            open(&mut e, "notepad"),
            ok("app", "shell:AppsFolder\\BlocodeNotas"),
            "English name, Portuguese Windows"
        );
        assert_eq!(open(&mut e, "calc.exe"), ok("app", "shell:AppsFolder\\Calculadora"));
        assert_eq!(open(&mut e, "chrome"), ok("app", "shell:AppsFolder\\GoogleChrome"));
        assert_eq!(open(&mut e, "edge"), ok("app", "shell:AppsFolder\\MicrosoftEdge"));
        assert_eq!(open(&mut e, "vs code"), ok("app", "shell:AppsFolder\\VisualStudioCode"));
        assert_eq!(
            open(&mut e, "spotify"),
            ok("app", "shell:AppsFolder\\Spotify"),
            "never the uninstaller"
        );
        assert_eq!(
            open(&mut e, "teams"),
            ok("app", "shell:AppsFolder\\MicrosoftTeams(workorschool)")
        );
        assert_eq!(
            open(&mut e, "youtube"),
            ok("site", "https://www.youtube.com/"),
            "YouTube Music is another app"
        );
        assert_eq!(
            open(&mut e, "google"),
            ok("site", "https://www.google.com/"),
            "Google is the site, not Chrome"
        );
        assert_eq!(open(&mut e, "wor"), ok("app", "shell:AppsFolder\\Word"));
        assert_eq!(open(&mut e, "configurações"), ok("app", "ms-settings:"));
        assert_eq!(open(&mut e, "explorador de arquivos"), ok("app", "explorer.exe"));
        assert_eq!(
            open(&mut e, "Painel de Controle"),
            ok("app", "shell:ControlPanelFolder")
        );
        assert_eq!(open(&mut e, "Photoshop"), Err(NOT_FOUND.into()));
        assert_eq!(open(&mut e, "   "), Err(NOT_FOUND.into()));
        assert_eq!(resolve("chrome", &mut e).unwrap().label, "Google Chrome");

        let mut e = env(&["Paint.NET", "Minecraft: Java Edition"]);
        assert_eq!(
            open(&mut e, "paint.net"),
            ok("app", "shell:AppsFolder\\Paint.NET"),
            "an installed app, not the site"
        );
        assert_eq!(
            open(&mut e, "Minecraft: Java Edition"),
            ok("app", "shell:AppsFolder\\Minecraft:JavaEdition")
        );
        assert_eq!(
            open(&mut e, "minecraft"),
            ok("app", "shell:AppsFolder\\Minecraft:JavaEdition")
        );
    }
}
