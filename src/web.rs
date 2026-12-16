//! `scribe keys`: the key window, a shadcn/ui page (ui/, built to ui/dist/index.html and embedded in the exe).
//! It is served on 127.0.0.1 for this session only and opened in the default browser, as an app window if it can.
//! Keys go in, never out: the page only sees names, order and the last 4 characters. Every API call needs the
//! session token from the URL, and the server stops once the window is closed.
use crate::keys::{self, Store, PROVIDERS};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

const PAGE: &str = include_str!("../ui/dist/index.html");
const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'";
/// The page pings every 30 s. With no request for this long (window gone without saying bye), stop.
const IDLE: Duration = Duration::from_secs(180);

/// `open_window` false (`scribe keys --no-open`): only print the address.
pub fn run(models: PathBuf, open_window: bool) -> Result<()> {
    Store::open(&models)?;
    let server = Server::http("127.0.0.1:0").map_err(|e| anyhow!("could not start the key window: {e}"))?;
    let port = server.server_addr().to_ip().map(|a| a.port()).ok_or_else(|| anyhow!("no port for the key window"))?;
    let host = format!("127.0.0.1:{port}");
    let token = token()?;
    let url = format!("http://{host}/#{token}");
    eprintln!("Key window: {url}\nIt stops when you close the window (or press Ctrl+C).");
    if open_window {
        open(&url);
    }
    let mut last = Instant::now();
    let mut bye: Option<Instant> = None;
    loop {
        if let Some(req) = server.recv_timeout(Duration::from_millis(500))? {
            last = Instant::now();
            bye = if handle(req, &models, &host, &token) { Some(last) } else { None };
        }
        // a reload also says bye, then asks for the page again within a moment
        if bye.map_or(false, |t| t.elapsed() > Duration::from_secs(3)) || last.elapsed() > IDLE {
            return Ok(());
        }
    }
}

/// Answers one request; true when the page said bye.
fn handle(mut req: Request, models: &Path, host: &str, token: &str) -> bool {
    let has = |req: &Request, name: &'static str, value: &str| req.headers().iter().any(|h| h.field.equiv(name) && h.value.as_str() == value);
    // only our own address, so another site can't reach this through DNS rebinding
    let host_ok = has(&req, "Host", host);
    let authed = has(&req, "X-Token", token);
    let post = *req.method() == Method::Post;
    let path = req.url().split(['?', '#']).next().unwrap_or("").to_string();
    let mut body = String::new();
    let _ = req.as_reader().take(1 << 20).read_to_string(&mut body);
    let (status, ctype, text, bye) = if !host_ok {
        (403, "text/plain", "forbidden".to_string(), false)
    } else if *req.method() == Method::Get && path == "/" {
        (200, "text/html; charset=utf-8", PAGE.to_string(), false)
    } else if post && path == "/api/bye" && body.trim() == token {
        // sendBeacon can't set headers, so the token comes as the body
        (200, "application/json", "{}".to_string(), true)
    } else if post && authed && path.starts_with("/api/") {
        let input: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        (200, "application/json", api(&path[5..], &input, models).to_string(), false)
    } else {
        (404, "text/plain", "not found".to_string(), false)
    };
    let mut resp = Response::from_string(text).with_status_code(status).with_header(header("Content-Type", ctype)).with_header(header("Cache-Control", "no-store"));
    if status == 200 && ctype.starts_with("text/html") {
        resp = resp.with_header(header("Content-Security-Policy", CSP));
    }
    let _ = req.respond(resp);
    bye
}

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("valid header")
}

/// Every reply is {ok, message, state}, so the page redraws from one answer.
fn api(cmd: &str, input: &Value, models: &Path) -> Value {
    let arg = |k: &str| input[k].as_str().unwrap_or("").to_string();
    let res = (|| -> Result<String> {
        let mut store = Store::open(models)?;
        Ok(match cmd {
            "state" | "ping" => String::new(),
            "add" => {
                let provider = arg("provider").trim().to_lowercase().replace(' ', "-");
                let key = arg("key");
                if provider.is_empty() || key.trim().is_empty() {
                    bail!("Not saved: enter a service and a key");
                }
                let note = keys::check(&provider, key.trim()).map_err(|m| anyhow!("Not saved: {m}"))?;
                let e = store.add(&provider, &arg("label"), &key).map_err(|e| anyhow!("Not saved: {e}"))?;
                format!("Saved {} ...{}{}", e.label, e.hint, note.map(|n| format!(" ({n})")).unwrap_or_default())
            }
            "test" => {
                let e = find(&store, &arg("id"))?;
                match keys::check(&e.provider, &store.secret(&e.id)?) {
                    Ok(None) => format!("{} ...{} works", e.label, e.hint),
                    Ok(Some(n)) => format!("{} ...{}: {n}", e.label, e.hint),
                    Err(m) => bail!("{} ...{}: {m}", e.label, e.hint),
                }
            }
            "up" => {
                store.move_up(&arg("id"))?;
                String::new()
            }
            "remove" => {
                let e = find(&store, &arg("id"))?;
                store.remove(&e.id)?;
                format!("Removed {} ...{}", e.label, e.hint)
            }
            "import" => match keys::import_autotranscript(&mut store)? {
                v if v.is_empty() => "Nothing new to import".into(),
                v => format!("Imported {}", v.join(", ")),
            },
            _ => bail!("unknown request"),
        })
    })();
    let (ok, message) = match res {
        Ok(m) => (true, m),
        Err(e) => (false, format!("{e:#}")),
    };
    json!({ "ok": ok, "message": message, "state": state(models) })
}

fn find(store: &Store, id: &str) -> Result<keys::Entry> {
    store.entries.iter().find(|e| e.id == id).cloned().ok_or_else(|| anyhow!("that key is gone; reopen the window"))
}

/// Names, order and last 4 characters: an Entry holds nothing secret.
fn state(models: &Path) -> Value {
    let entries = Store::open(models).map(|s| s.entries).unwrap_or_default();
    let mut ids: Vec<String> = PROVIDERS.iter().map(|p| p.0.to_string()).collect();
    for e in &entries {
        if !ids.contains(&e.provider) {
            ids.push(e.provider.clone());
        }
    }
    let providers: Vec<Value> = ids
        .iter()
        .map(|id| {
            let keys: Vec<&keys::Entry> = entries.iter().filter(|e| &e.provider == id).collect();
            json!({ "id": id, "name": keys::display(id), "known": PROVIDERS.iter().any(|p| p.0 == id), "keys": keys })
        })
        .collect();
    json!({ "dir": models.join("keys").display().to_string(), "providers": providers })
}

fn token() -> Result<String> {
    use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    let mut b = [0u8; 16];
    if unsafe { BCryptGenRandom(std::ptr::null_mut(), b.as_mut_ptr(), b.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) } != 0 {
        bail!("Windows gave no random numbers");
    }
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// An app window (no tabs or address bar) when the default browser is Chromium-based (Helium, Chrome, Edge,
/// Brave, Vivaldi), else a tab in the default browser.
fn open(url: &str) {
    crate::seal_std_handles();
    let chromium = default_browser().filter(|b| {
        let name = b.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        ["chrome.exe", "msedge.exe", "brave.exe", "vivaldi.exe"].contains(&name.as_str())
    });
    if let Some(b) = chromium {
        let started = Command::new(b)
            .arg(format!("--app={url}"))
            .arg("--window-size=680,860")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if started.is_ok() {
            return;
        }
    }
    let _ = Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
}

/// The program Windows opens http links with.
fn default_browser() -> Option<PathBuf> {
    use windows_sys::Win32::UI::Shell::{AssocQueryStringW, ASSOCF_NONE, ASSOCSTR_EXECUTABLE};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (assoc, verb) = (wide("http"), wide("open"));
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    if unsafe { AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_EXECUTABLE, assoc.as_ptr(), verb.as_ptr(), buf.as_mut_ptr(), &mut len) } != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
}
