//! What a name means for `open "name"`, the rules the Windows and Linux
//! apps share: folding a name for comparison, website names and addresses,
//! the folders every user has, and picking the app whose name has the words.
//! Each app adds its own: what is installed (the Start menu; the desktop's
//! application entries), its own aliases, and how things open.

use freefall_client_core::backend::Opened;

pub const NOT_FOUND: &str = "open_not_found";

/// An installed app, by one of its names. An app with several names (its
/// name in two languages, what it is) is listed once per name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// A name the system shows for it.
    pub name: String,
    /// What opens it: the Windows app's id or shortcut, the Linux app's
    /// desktop entry.
    pub launch: String,
}

/// Folders every user has.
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
    /// The label the plan and the log show.
    pub fn label(self) -> &'static str {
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

/// The query and the other names of the same app, from `aliases` (each
/// group: names of one app, folded).
pub fn with_aliases(query: &str, aliases: &[&[&str]]) -> Vec<String> {
    let mut out = vec![query.to_string()];
    for group in aliases.iter().filter(|g| g.contains(&query)) {
        out.extend(group.iter().filter(|n| **n != query).map(|n| n.to_string()));
    }
    out
}

/// A website to open: its address, and its host as the label.
pub fn site(url: String) -> Opened {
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
pub fn same_name(query: &str, name: &str) -> bool {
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

/// Extensions of files, which open never takes for a website.
const FILE_EXTENSIONS: &[&str] = &[
    "exe", "msi", "bat", "cmd", "ps1", "vbs", "lnk", "dll", "sys", "ini", "log", "txt", "md", "pdf", "doc", "docx",
    "xls", "xlsx", "ppt", "pptx", "csv", "json", "xml", "htm", "html", "png", "jpg", "jpeg", "gif", "bmp", "svg",
    "mp3", "mp4", "mov", "avi", "mkv", "wav", "zip", "rar", "7z", "iso", "apk", "py", "js", "ts", "rs",
];

/// `youtube.com`, `g1.globo.com/economia`: a website by its name. Returns
/// its https address.
pub fn domain(s: &str) -> Option<String> {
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

pub fn without(query: &str, filler: &[&str]) -> String {
    query
        .split(' ')
        .filter(|w| !filler.contains(w))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn known_folder(query: &str) -> Option<Known> {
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

pub fn known_site(query: &str) -> Option<&'static str> {
    let find = |q: &str| SITES.iter().find(|(name, _)| *name == q).map(|(_, url)| *url);
    find(query).or_else(|| {
        let q = without(query, SITE_FILLER);
        if q.is_empty() { None } else { find(&q) }
    })
}

/// Menu entries nobody means by an app's name.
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
pub fn best_match<'a>(apps: &'a [App], wanted: &[String]) -> Option<&'a App> {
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

    fn apps(names: &[&str]) -> Vec<App> {
        names
            .iter()
            .map(|n| App {
                name: n.to_string(),
                launch: format!("{n}.desktop"),
            })
            .collect()
    }

    #[test]
    fn names_fold_and_sites_and_folders_are_found_by_their_words() {
        assert_eq!(fold("  Área de Trabalho!! "), "area de trabalho");
        assert_eq!(fold("Notepad++"), "notepad++");
        assert!(same_name("outlook", "Outlook (new)"));
        assert_eq!(domain("youtube.com"), Some("https://youtube.com".into()));
        assert_eq!(domain("notas.txt"), None);
        assert_eq!(known_site("o site do youtube"), Some("https://www.youtube.com/"));
        assert_eq!(known_folder("a pasta de downloads"), Some(Known::Downloads));
        assert_eq!(known_folder("minhas musicas"), Some(Known::Music));
        assert_eq!(site("https://www.google.com/".into()).label, "google.com");
        let wanted = with_aliases("zap", &[&["whatsapp", "zap"]]);
        assert_eq!(wanted, vec!["zap".to_string(), "whatsapp".to_string()]);
    }

    #[test]
    fn the_best_match_has_every_word_then_the_fewest_others() {
        let list = apps(&["Google Chrome", "Chrome Remote Desktop", "Uninstall Chrome", "Firefox"]);
        let pick = |q: &str| best_match(&list, &[q.to_string()]).map(|a| a.name.clone());
        assert_eq!(pick("chrome"), Some("Google Chrome".into()));
        assert_eq!(pick("fire"), Some("Firefox".into()));
        assert_eq!(pick("chrome remote"), Some("Chrome Remote Desktop".into()));
        assert_eq!(pick("x"), None);
    }
}
