//! Settings, as a page in the user's browser: which AI thinks and its key,
//! who turns speech into text and its key, and whether Drive mode may use
//! the mouse and keyboard. No toolkit is linked for one form; the browser
//! the desktop already has shows it.
//!
//! The page is served on 127.0.0.1 only, at a random port and a random
//! path that only this app knows and opens, for a while after the last
//! visit. It checks the Host header (no other site's name can reach it),
//! changes nothing but on a POST from its own origin, runs no script
//! (Content-Security-Policy), and never sends a saved key back: a key field
//! left empty keeps the key.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use freefall_app_core::settings::{Settings, VENDORS, VOICES, vendor, voice};
use freefall_app_core::text::{Text, fill};
use freefall_client_core::owner;

use crate::keys;
use crate::text::Extra;

/// How long the page stays up after its last visit.
pub const IDLE: Duration = Duration::from_secs(20 * 60);
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;

/// What a save changes: the settings, and the keys typed in (by name).
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub settings: Settings,
    pub keys: Vec<(&'static str, String)>,
}

/// What the page reads and does.
pub struct Hooks {
    /// The settings as they are now.
    pub settings: Box<dyn Fn() -> Settings + Send>,
    /// Whether a key is saved under this name.
    pub saved: Box<dyn Fn(&str) -> bool + Send>,
    /// Save a change; Err says why on the page.
    pub save: Box<dyn Fn(Change) -> Result<(), String> + Send>,
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// The names keys may be saved under: the vendors' and the voices'.
fn key_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = VENDORS.iter().filter_map(|v| v.key_env).collect();
    names.extend(VOICES.iter().map(|v| v.key_env));
    names.dedup();
    names
}

const STYLE: &str = "\
:root{color-scheme:dark}\
*{box-sizing:border-box}\
body{margin:0;background:#16171b;color:#e8e8ea;font:15px/1.45 system-ui,-apple-system,'Segoe UI',Cantarell,Ubuntu,sans-serif}\
main{max-width:560px;margin:32px auto;padding:0 20px 40px}\
h1{font-size:22px;margin:0 0 18px;display:flex;align-items:center;gap:10px}\
h1 .dot{width:14px;height:14px;border-radius:50% 50% 50% 0;transform:rotate(-45deg);background:#ff7246;display:inline-block}\
h2{font-size:13px;text-transform:uppercase;letter-spacing:.06em;color:#9a9ca5;margin:0 0 10px}\
h3{font-size:14px;margin:16px 0 8px;color:#c9cad0}\
section{background:#1e1f24;border:1px solid #2c2e35;border-radius:14px;padding:18px;margin:0 0 16px}\
label.f{display:block;margin:10px 0 4px;color:#9a9ca5;font-size:13px}\
input[type=text],input[type=password],input[type=url],select{width:100%;background:#2a2c33;color:#e8e8ea;border:1px solid #3a3d46;border-radius:9px;padding:9px 11px;font:inherit}\
input:focus,select:focus{outline:2px solid #ff7246;outline-offset:1px}\
.vr{position:absolute;opacity:0;width:1px;height:1px}\
.vendors{display:flex;flex-wrap:wrap;gap:8px}\
.vendors label{border:1px solid #3a3d46;border-radius:999px;padding:6px 12px;cursor:pointer;background:#24262c;font-size:14px}\
.vendors label:hover{background:#2e3038}\
.panel{display:none;margin-top:6px}\
.ok{color:#38c98b;font-size:13px;margin:6px 0 0}\
.warn{color:#ffbb2e;font-size:13px;margin:6px 0 0}\
.sub{color:#9a9ca5;font-size:13px;margin:8px 0 0}\
a{color:#ff9c73}\
.check{display:flex;gap:10px;align-items:center;margin-top:12px;cursor:pointer}\
.check input{width:18px;height:18px;accent-color:#ff7246}\
.notice{border-radius:10px;padding:10px 14px;margin:0 0 16px;background:#1f3a2e;color:#9ff0c9}\
.notice.bad{background:#3a1f24;color:#ffb3c1}\
button{background:#ff7246;color:#fff;border:0;border-radius:10px;padding:11px 26px;font:inherit;font-weight:600;cursor:pointer}\
button:hover{background:#ff9c73}\
.row{display:flex;justify-content:flex-end;margin-top:6px}";

/// The page for `s`. `notice` shows at the top: Ok(saved) or Err(why).
pub fn render(
    t: &Text,
    x: &Extra,
    s: &Settings,
    saved: &dyn Fn(&str) -> bool,
    notice: Option<Result<(), String>>,
) -> String {
    let mut h = String::with_capacity(16 * 1024);
    let lang = if t.save == "Salvar" { "pt-BR" } else { "en" };
    let _ = write!(
        h,
        "<!doctype html><html lang=\"{lang}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <meta name=\"referrer\" content=\"same-origin\"><title>{}</title><style>{STYLE}",
        esc(t.settings_title)
    );
    // Each vendor's radio shows its own panel and marks its own button.
    for v in VENDORS {
        let id = v.id;
        let _ = write!(
            h,
            "#v-{id}:checked~.panels .p-{id}{{display:block}}\
             #v-{id}:checked~.vendors label[for=v-{id}]{{border-color:#ff7246;background:#3a2a24;color:#fff}}\
             #v-{id}:focus-visible~.vendors label[for=v-{id}]{{outline:2px solid #ff7246}}"
        );
    }
    let _ = write!(
        h,
        "</style></head><body><main><h1><span class=\"dot\"></span>{}</h1>",
        esc(t.settings_title)
    );
    match notice {
        Some(Ok(())) => {
            let _ = write!(h, "<p class=\"notice\">{}</p>", esc(x.saved));
        }
        Some(Err(why)) => {
            let _ = write!(h, "<p class=\"notice bad\">{}</p>", esc(&why));
        }
        None => {}
    }
    h.push_str("<form method=\"post\" action=\"save\" autocomplete=\"off\">");

    let key_field = |h: &mut String, name: &str, url: &str, label: &str| {
        let has = saved(name);
        let _ = write!(
            h,
            "<label class=\"f\">{}<input type=\"password\" name=\"key-{name}\" autocomplete=\"off\" spellcheck=\"false\" placeholder=\"{}\"></label>",
            esc(label),
            esc(if has { x.keep_key } else { x.paste_key })
        );
        let _ = if has {
            write!(h, "<p class=\"ok\">{}</p>", esc(t.key_saved))
        } else {
            write!(h, "<p class=\"warn\">{}</p>", esc(t.key_missing))
        };
        if !url.is_empty() {
            let _ = write!(
                h,
                "<p class=\"sub\">{} <a href=\"https://{u}\" target=\"_blank\" rel=\"noopener noreferrer\">{u}</a></p>",
                esc(t.get_key_at),
                u = esc(url)
            );
        }
    };

    // The AI.
    let chosen = s.vendor();
    let _ = write!(h, "<section><h2>{}</h2>", esc(t.ai));
    for v in VENDORS {
        let _ = write!(
            h,
            "<input class=\"vr\" type=\"radio\" name=\"vendor\" id=\"v-{id}\" value=\"{id}\"{}>",
            if v.id == chosen.id { " checked" } else { "" },
            id = v.id
        );
    }
    h.push_str("<div class=\"vendors\">");
    for v in VENDORS {
        let _ = write!(h, "<label for=\"v-{}\">{}</label>", v.id, esc(t.vendor_name(v)));
    }
    h.push_str("</div><div class=\"panels\">");
    for v in VENDORS {
        let model = if v.id == chosen.id { s.model.trim() } else { "" };
        let _ = write!(
            h,
            "<div class=\"panel p-{id}\"><label class=\"f\">{}<input type=\"text\" name=\"model-{id}\" value=\"{}\" placeholder=\"{}\" spellcheck=\"false\"></label>",
            esc(t.model),
            esc(model),
            esc(v.model),
            id = v.id
        );
        if v.endpoint {
            let _ = write!(
                h,
                "<label class=\"f\">{}<input type=\"url\" name=\"endpoint\" value=\"{}\" placeholder=\"http://127.0.0.1:8000/v1\" spellcheck=\"false\"></label>",
                esc(t.endpoint),
                esc(&s.endpoint)
            );
        }
        match v.key_env {
            Some(name) => key_field(&mut h, name, v.key_url, t.key),
            None => {
                let _ = write!(h, "<p class=\"sub\">{}</p>", esc(t.key_none_needed));
            }
        }
        h.push_str("</div>");
    }
    h.push_str("</div></section>");

    // The voice.
    let listens = s.voice_for(&|n: &str| saved(n).then(|| "saved".to_string()));
    let auto_name = listens
        .and_then(|v| vendor(v.id))
        .map(|v| t.vendor_name(v))
        .unwrap_or("—");
    let _ = write!(
        h,
        "<section><h2>{}</h2><select name=\"voice\" aria-label=\"{}\">",
        esc(t.voice),
        esc(t.voice)
    );
    let _ = write!(
        h,
        "<option value=\"\"{}>{} ({})</option>",
        if voice(&s.voice).is_none() { " selected" } else { "" },
        esc(t.voice_auto),
        esc(auto_name)
    );
    for v in VOICES {
        let name = vendor(v.id).map(|x| t.vendor_name(x)).unwrap_or(v.id);
        let _ = write!(
            h,
            "<option value=\"{}\"{}>{}</option>",
            v.id,
            if s.voice == v.id { " selected" } else { "" },
            esc(name)
        );
    }
    let _ = write!(
        h,
        "</select><p class=\"sub\">{}</p><h3>{}</h3>",
        esc(t.voice_note),
        esc(x.voice_keys)
    );
    for v in VOICES {
        let (name, url) = vendor(v.id)
            .map(|x| (t.vendor_name(x), x.key_url))
            .unwrap_or((v.id, ""));
        key_field(&mut h, v.key_env, url, name);
    }
    h.push_str("</section>");

    // Drive mode.
    let _ = write!(
        h,
        "<section><h2>{}</h2><p class=\"sub\">{}</p><label class=\"check\"><input type=\"checkbox\" name=\"drive\" value=\"1\"{}> {}</label></section>",
        esc(t.modes[0].0),
        esc(x.drive_note),
        if s.drive_allowed { " checked" } else { "" },
        esc(t.allow_drive)
    );
    let _ = write!(
        h,
        "<p class=\"sub\">{}</p><p class=\"sub\">{}</p><div class=\"row\"><button type=\"submit\">{}</button></div></form></main></body></html>",
        esc(t.shortcut),
        esc(x.page_note),
        esc(t.save)
    );
    h
}

/// `a=1&b=x+y%21` as pairs, decoded.
pub fn parse_form(body: &str) -> Vec<(String, String)> {
    body.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect()
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = |c: u8| (c as char).to_digit(16);
                match (hex(b[i + 1]), hex(b[i + 2])) {
                    (Some(h), Some(l)) => {
                        out.push((h * 16 + l) as u8);
                        i += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What a submitted form changes in `s`. A key field left empty keeps its
/// key; a typed one must look like a key.
pub fn apply(form: &[(String, String)], s: &Settings, x: &Extra) -> Result<Change, String> {
    let get = |k: &str| form.iter().find(|(n, _)| n == k).map(|(_, v)| v.trim());
    let mut out = s.clone();
    if let Some(v) = get("vendor").and_then(vendor) {
        out.vendor = v.id.into();
    }
    let v = out.vendor();
    let model = get(&format!("model-{}", v.id)).unwrap_or("");
    out.model = if model == v.model {
        String::new()
    } else {
        model.to_string()
    };
    if v.endpoint {
        out.endpoint = get("endpoint").unwrap_or("").to_string();
    }
    match get("voice") {
        Some("") => out.voice = String::new(),
        Some(id) if voice(id).is_some() => out.voice = id.into(),
        _ => {}
    }
    out.drive_allowed = get("drive") == Some("1");
    let mut keys_typed: Vec<(&'static str, String)> = Vec::new();
    for name in key_names() {
        let field = format!("key-{name}");
        let typed = form
            .iter()
            .filter(|(n, _)| *n == field)
            .map(|(_, v)| v.trim())
            .find(|v| !v.is_empty());
        if let Some(value) = typed {
            if !keys::valid_value(value) {
                return Err(fill(x.keys_failed, &["a key is one line, without spaces"]));
            }
            if !keys_typed.iter().any(|(n, _)| *n == name) {
                keys_typed.push((name, value.to_string()));
            }
        }
    }
    Ok(Change {
        settings: out,
        keys: keys_typed,
    })
}

/// One request, as far as the page needs it.
#[derive(Debug, Default, PartialEq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub host: String,
    pub origin: Option<String>,
    pub fetch_site: Option<String>,
    pub body: String,
}

/// Read one request: the head (16 KiB at most) and a body by its length
/// (64 KiB at most).
pub fn read_request(r: &mut impl BufRead) -> Result<Request, String> {
    let mut req = Request::default();
    let mut head = 0usize;
    let mut first = String::new();
    head += r.read_line(&mut first).map_err(|e| e.to_string())?;
    let mut parts = first.split_whitespace();
    req.method = parts.next().unwrap_or("").to_string();
    req.path = parts.next().unwrap_or("").to_string();
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        let n = r.read_line(&mut line).map_err(|e| e.to_string())?;
        head += n;
        if n == 0 || head > MAX_HEAD {
            return Err("bad request head".into());
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim().to_string();
        match k.trim().to_ascii_lowercase().as_str() {
            "host" => req.host = v,
            "origin" => req.origin = Some(v),
            "sec-fetch-site" => req.fetch_site = Some(v.to_ascii_lowercase()),
            "content-length" => length = v.parse().map_err(|_| "bad length")?,
            _ => {}
        }
    }
    if length > MAX_BODY {
        return Err("body too large".into());
    }
    let mut body = vec![0u8; length];
    r.read_exact(&mut body).map_err(|e| e.to_string())?;
    req.body = String::from_utf8_lossy(&body).into_owned();
    Ok(req)
}

/// An answer: status, extra headers, body.
#[derive(Debug, PartialEq)]
pub struct Answer {
    pub status: &'static str,
    pub location: Option<String>,
    pub body: String,
}

fn plain(status: &'static str) -> Answer {
    Answer {
        status,
        location: None,
        body: String::new(),
    }
}

/// The page's answer to `req`, for a page at `http://127.0.0.1:{port}/{token}/`.
pub fn answer(req: &Request, port: u16, token: &str, t: &Text, x: &Extra, hooks: &Hooks) -> Answer {
    let origin = format!("http://127.0.0.1:{port}");
    if req.host != format!("127.0.0.1:{port}") {
        return plain("421 Misdirected Request");
    }
    let (path, query) = req.path.split_once('?').unwrap_or((&req.path, ""));
    let Some(rest) = path.strip_prefix('/').and_then(|p| p.split_once('/')) else {
        return plain("404 Not Found");
    };
    if !owner::matches(rest.0, token) {
        return plain("404 Not Found");
    }
    match (req.method.as_str(), rest.1) {
        ("GET", "") => {
            let notice = (query == "saved").then_some(Ok(()));
            Answer {
                status: "200 OK",
                location: None,
                body: render(t, x, &(hooks.settings)(), &*hooks.saved, notice),
            }
        }
        ("POST", "save") => {
            // Only from the page itself: another site's form cannot post here.
            if req.origin.as_deref().is_some_and(|o| o != origin)
                || req
                    .fetch_site
                    .as_deref()
                    .is_some_and(|s| s != "same-origin" && s != "none")
            {
                return plain("403 Forbidden");
            }
            let form = parse_form(&req.body);
            let result = apply(&form, &(hooks.settings)(), x).and_then(|change| (hooks.save)(change));
            match result {
                Ok(()) => Answer {
                    status: "303 See Other",
                    location: Some(format!("/{token}/?saved")),
                    body: String::new(),
                },
                Err(why) => Answer {
                    status: "200 OK",
                    location: None,
                    body: render(t, x, &(hooks.settings)(), &*hooks.saved, Some(Err(why))),
                },
            }
        }
        _ => plain("404 Not Found"),
    }
}

/// The headers say: nothing but this page's own styles, no frames, and a
/// Referer only to the page itself. `same-origin`, not `no-referrer`: with
/// `no-referrer` a browser posts the form with `Origin: null`, which the
/// save refuses; either way other sites never see the page's address (its
/// token).
fn send(stream: &mut TcpStream, a: &Answer) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'\r\n\
         X-Frame-Options: DENY\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: same-origin\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n",
        a.status,
        a.body.len()
    );
    if let Some(l) = &a.location {
        head.push_str(&format!("Location: {l}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(a.body.as_bytes())?;
    stream.flush()
}

/// Marks the page down when its thread ends.
struct Down(Arc<AtomicBool>);

impl Drop for Down {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// The page while it is up.
pub struct Page {
    pub url: String,
    done: Arc<AtomicBool>,
}

impl Page {
    /// Serve the page on its own thread until `IDLE` passes without a visit.
    pub fn start(t: &'static Text, x: &'static Extra, hooks: Hooks) -> Result<Page, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("settings page: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token = owner::random_hex()?[..32].to_string();
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let url = format!("http://127.0.0.1:{port}/{token}/");
        let done = Arc::new(AtomicBool::new(false));
        let finished = done.clone();
        std::thread::Builder::new()
            .name("freefall-settings-page".into())
            .spawn(move || {
                // Down however the thread ends: the next Settings starts anew.
                let _down = Down(finished);
                let mut last = Instant::now();
                while last.elapsed() < IDLE {
                    match listener.accept() {
                        Ok((mut stream, peer)) => {
                            last = Instant::now();
                            if !peer.ip().is_loopback() {
                                continue;
                            }
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                            let Ok(clone) = stream.try_clone() else { continue };
                            let mut reader = BufReader::new(clone);
                            let a = match read_request(&mut reader) {
                                Ok(req) => answer(&req, port, &token, t, x, &hooks),
                                Err(_) => plain("400 Bad Request"),
                            };
                            let _ = send(&mut stream, &a);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(200)),
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Page { url, done })
    }

    /// Still serving.
    pub fn up(&self) -> bool {
        !self.done.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};
    use std::sync::Mutex;

    use freefall_app_core::text::PT;

    use super::*;
    use crate::text::{PT_EXTRA, PT_LINUX};

    fn hooks(saved_keys: &'static [&'static str]) -> (Hooks, Arc<Mutex<Vec<Change>>>) {
        let changes: Arc<Mutex<Vec<Change>>> = Arc::new(Mutex::new(Vec::new()));
        let log = changes.clone();
        let h = Hooks {
            settings: Box::new(|| Settings {
                vendor: "groq".into(),
                ..Settings::default()
            }),
            saved: Box::new(move |n| saved_keys.contains(&n)),
            save: Box::new(move |c| {
                log.lock().unwrap().push(c);
                Ok(())
            }),
        };
        (h, changes)
    }

    fn req(method: &str, path: &str, body: &str) -> Request {
        Request {
            method: method.into(),
            path: path.into(),
            host: "127.0.0.1:4000".into(),
            origin: (method == "POST").then(|| "http://127.0.0.1:4000".into()),
            fetch_site: None,
            body: body.into(),
        }
    }

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn the_page_shows_the_settings_and_never_a_key() {
        let s = Settings {
            vendor: "groq".into(),
            model: "my/model".into(),
            drive_allowed: true,
            ..Settings::default()
        };
        let page = render(&PT_LINUX, &PT_EXTRA, &s, &|n| n == "GROQ_API_KEY", None);
        assert!(page.contains("id=\"v-groq\" value=\"groq\" checked"));
        assert!(page.contains("name=\"model-groq\" value=\"my/model\""));
        assert!(page.contains("name=\"key-GROQ_API_KEY\""));
        assert!(page.contains(PT_LINUX.key_saved) && page.contains(PT.key_missing));
        assert!(page.contains("name=\"drive\" value=\"1\" checked"));
        assert!(!page.contains("<script"), "no script");
        assert!(page.contains("lang=\"pt-BR\""));
        // Text is escaped.
        let odd = Settings {
            endpoint: "\"><script>x</script>".into(),
            vendor: "other".into(),
            ..Settings::default()
        };
        let page = render(&PT_LINUX, &PT_EXTRA, &odd, &|_| false, Some(Err("<b>".into())));
        assert!(!page.contains("<script>x") && page.contains("&lt;script&gt;x") && page.contains("&lt;b&gt;"));
    }

    #[test]
    fn forms_are_decoded() {
        assert_eq!(
            parse_form("a=1&b=x+y%21&c=%C3%A1&d&e=%zz"),
            [
                ("a".to_string(), "1".to_string()),
                ("b".into(), "x y!".into()),
                ("c".into(), "á".into()),
                ("d".into(), "".into()),
                ("e".into(), "%zz".into())
            ]
        );
        assert_eq!(decode("%4"), "%4");
        assert_eq!(decode("100%"), "100%");
    }

    #[test]
    fn a_save_changes_the_settings_and_takes_only_typed_keys() {
        let s = Settings::default();
        let form = parse_form(
            "vendor=groq&model-gemini=g&model-groq=x%2Fy&key-GEMINI_API_KEY=&key-GROQ_API_KEY=+gsk_1+\
             &key-GROQ_API_KEY=&key-OPENAI_API_KEY=&voice=groq&drive=1&key-EVIL=z",
        );
        let c = apply(&form, &s, &PT_EXTRA).unwrap();
        assert_eq!(c.settings.vendor, "groq");
        assert_eq!(c.settings.model, "x/y");
        assert_eq!(c.settings.voice, "groq");
        assert!(c.settings.drive_allowed);
        assert_eq!(c.keys, [("GROQ_API_KEY", "gsk_1".to_string())]);
        // The default model is stored as "the default"; no tick, no drive.
        let c = apply(
            &parse_form("vendor=gemini&model-gemini=gemini-3.5-flash-lite&voice="),
            &c.settings,
            &PT_EXTRA,
        )
        .unwrap();
        assert_eq!(
            (
                c.settings.model.as_str(),
                c.settings.drive_allowed,
                c.settings.voice.as_str()
            ),
            ("", false, "")
        );
        // An unknown vendor keeps the one chosen; a bad key is refused.
        let c2 = apply(&parse_form("vendor=nobody"), &c.settings, &PT_EXTRA).unwrap();
        assert_eq!(c2.settings.vendor, "gemini");
        assert!(apply(&parse_form("key-GROQ_API_KEY=two+words"), &s, &PT_EXTRA).is_err());
        // The endpoint only for the OpenAI-compatible server.
        let c3 = apply(
            &parse_form("vendor=other&model-other=m&endpoint=http%3A%2F%2Fh%3A1%2Fv1"),
            &s,
            &PT_EXTRA,
        )
        .unwrap();
        assert_eq!(c3.settings.endpoint, "http://h:1/v1");
    }

    #[test]
    fn only_the_page_itself_reaches_it() {
        let (h, changes) = hooks(&[]);
        let get = |path: &str| answer(&req("GET", path, ""), 4000, TOKEN, &PT_LINUX, &PT_EXTRA, &h);
        assert_eq!(get(&format!("/{TOKEN}/")).status, "200 OK");
        assert_eq!(get("/").status, "404 Not Found");
        assert_eq!(get("/0123456789abcdef0123456789abcdee/").status, "404 Not Found");
        assert_eq!(get(&format!("/{TOKEN}/other")).status, "404 Not Found");
        let mut foreign = req("GET", &format!("/{TOKEN}/"), "");
        foreign.host = "evil.example:4000".into();
        assert_eq!(
            answer(&foreign, 4000, TOKEN, &PT_LINUX, &PT_EXTRA, &h).status,
            "421 Misdirected Request"
        );
        // A post from another site's page is refused; a GET changes nothing.
        let mut cross = req("POST", &format!("/{TOKEN}/save"), "vendor=openai");
        cross.origin = Some("https://evil.example".into());
        assert_eq!(
            answer(&cross, 4000, TOKEN, &PT_LINUX, &PT_EXTRA, &h).status,
            "403 Forbidden"
        );
        let mut cross = req("POST", &format!("/{TOKEN}/save"), "vendor=openai");
        cross.origin = None;
        cross.fetch_site = Some("cross-site".into());
        assert_eq!(
            answer(&cross, 4000, TOKEN, &PT_LINUX, &PT_EXTRA, &h).status,
            "403 Forbidden"
        );
        // A sandboxed frame or a page with no referrer posts as `null`.
        let mut cross = req("POST", &format!("/{TOKEN}/save"), "vendor=openai");
        cross.origin = Some("null".into());
        assert_eq!(
            answer(&cross, 4000, TOKEN, &PT_LINUX, &PT_EXTRA, &h).status,
            "403 Forbidden"
        );
        assert_eq!(get(&format!("/{TOKEN}/save?vendor=openai")).status, "404 Not Found");
        assert!(changes.lock().unwrap().is_empty());
        let ok = answer(
            &req("POST", &format!("/{TOKEN}/save"), "vendor=openai"),
            4000,
            TOKEN,
            &PT_LINUX,
            &PT_EXTRA,
            &h,
        );
        assert_eq!(ok.status, "303 See Other");
        assert_eq!(ok.location.as_deref(), Some(&*format!("/{TOKEN}/?saved")));
        assert_eq!(changes.lock().unwrap()[0].settings.vendor, "openai");
        assert!(get(&format!("/{TOKEN}/?saved")).body.contains(PT_EXTRA.saved));
    }

    #[test]
    fn requests_are_read_with_their_limits() {
        let raw = "POST /t/save HTTP/1.1\r\nHost: 127.0.0.1:9\r\nOrigin: http://127.0.0.1:9\r\nContent-Length: 5\r\n\r\na=1&b";
        let r = read_request(&mut Cursor::new(raw)).unwrap();
        assert_eq!(
            (r.method.as_str(), r.path.as_str(), r.host.as_str(), r.body.as_str()),
            ("POST", "/t/save", "127.0.0.1:9", "a=1&b")
        );
        assert_eq!(r.origin.as_deref(), Some("http://127.0.0.1:9"));
        let big = format!("POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1);
        assert!(read_request(&mut Cursor::new(big)).is_err());
        let long = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEAD));
        assert!(read_request(&mut Cursor::new(long)).is_err());
        assert!(
            read_request(&mut Cursor::new("GET / HTTP/1.1\r\nHost: x\r\n")).is_err(),
            "no end of head"
        );
    }

    #[test]
    fn the_page_serves_over_loopback() {
        let (h, changes) = hooks(&["GEMINI_API_KEY"]);
        let page = Page::start(&PT_LINUX, &PT_EXTRA, h).unwrap();
        assert!(page.up());
        let rest = page.url.strip_prefix("http://").unwrap();
        let (addr, path) = rest.split_once('/').unwrap();
        let exchange = |raw: String| {
            let mut s = TcpStream::connect(addr).unwrap();
            s.write_all(raw.as_bytes()).unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        };
        let got = exchange(format!("GET /{path} HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
        assert!(got.starts_with("HTTP/1.1 200 OK"), "{got}");
        assert!(got.contains("Content-Security-Policy: default-src 'none'"));
        assert!(got.contains(PT_LINUX.key_saved));
        let body = "vendor=gemini&key-GEMINI_API_KEY=AIza9";
        let got = exchange(format!(
            "POST /{path}save HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ));
        assert!(got.starts_with("HTTP/1.1 303"), "{got}");
        assert_eq!(
            changes.lock().unwrap()[0].keys,
            [("GEMINI_API_KEY", "AIza9".to_string())]
        );
    }
}
