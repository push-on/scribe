//! Engines that scribe runs itself: Deepgram and Gemini.
//! Parakeet and Canary stay in scribe-local.exe (scribe 1.x), which main.rs calls unchanged.
use crate::keys::Store;
use crate::out::{r2, segments_from_words, Seg};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

pub struct Output {
    pub model: String,
    pub lang: Option<String>,
    pub segments: Vec<Seg>,
    pub words: Vec<Seg>,
}

/// One HTTP agent for the whole run, so later requests reuse the open TLS connection.
fn agent() -> ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(20)).timeout_read(Duration::from_secs(3600)).build()).clone()
}

// ---------------- Deepgram (Nova-3) ----------------

/// Bangla mixed with English: the Bangla and English models run at the same time on the same audio, then
/// mix::mix writes English words in English letters and adds English stretches the Bangla model dropped.
/// Without the English pass (it failed), the plain Bangla transcript.
pub fn deepgram_bangla(store: &Store, flac: &Path, log: &(dyn Fn(&str) + Sync)) -> Result<Output> {
    let (bn, en) = std::thread::scope(|s| {
        let en = s.spawn(|| deepgram(store, flac, Some("en"), log));
        (deepgram(store, flac, Some("bn"), log), en.join())
    });
    let bn = bn?;
    let en = match en {
        Ok(Ok(en)) => en,
        Ok(Err(e)) => {
            log(&format!("English pass failed, English words stay in Bangla script: {e:#}"));
            return Ok(bn);
        }
        Err(_) => return Ok(bn),
    };
    let words = crate::mix::mix(&bn.words, &en.words);
    Ok(Output { model: "deepgram-nova-3 bn+en".into(), lang: Some("bn".into()), segments: segments_from_words(&words), words })
}

/// Tries each saved Deepgram key in order; moves on when a key is rejected, out of credit or rate limited.
pub fn deepgram(store: &Store, flac: &Path, lang: Option<&str>, log: &(dyn Fn(&str) + Sync)) -> Result<Output> {
    let keys = store.of("deepgram");
    if keys.is_empty() {
        bail!("no Deepgram key saved: run `scribe keys` and add one, or use -e gemini");
    }
    let body = std::fs::read(flac)?;
    let mut q = String::from("model=nova-3&smart_format=true&punctuate=true&utterances=true&utt_split=0.8&");
    match lang {
        Some(l) if l != "auto" => q += &format!("language={l}"),
        _ => q += "detect_language=true",
    }
    let url = format!("https://api.deepgram.com/v1/listen?{q}");
    let mut last = String::new();
    for e in keys {
        let k = store.secret(&e.id)?;
        let r = agent().post(&url).set("Authorization", &format!("Token {k}")).set("Content-Type", "audio/flac").send_bytes(&body);
        match r {
            Ok(resp) => return parse_deepgram(resp.into_json()?, lang),
            Err(ureq::Error::Status(code, resp)) if matches!(code, 401 | 402 | 403 | 429) => {
                let msg = resp.into_string().unwrap_or_default();
                last = format!("{} ...{}: {code} {}", e.label, e.hint, msg.chars().take(200).collect::<String>());
                log(&format!("Deepgram key {} ...{} failed ({code}); trying the next key", e.label, e.hint));
            }
            Err(ureq::Error::Status(code, resp)) => {
                bail!("Deepgram error {code}: {}", resp.into_string().unwrap_or_default().chars().take(300).collect::<String>())
            }
            Err(err) => bail!("could not reach Deepgram: {err}"),
        }
    }
    bail!("every Deepgram key failed. Last: {last}")
}

fn parse_deepgram(v: Value, lang: Option<&str>) -> Result<Output> {
    let ch = &v["results"]["channels"][0];
    let words: Vec<Seg> = ch["alternatives"][0]["words"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|w| Seg {
            start: r2(w["start"].as_f64().unwrap_or(0.0)),
            end: r2(w["end"].as_f64().unwrap_or(0.0)),
            text: w["punctuated_word"].as_str().or(w["word"].as_str()).unwrap_or("").to_string(),
            conf: w["confidence"].as_f64().unwrap_or(0.0),
        })
        .collect();
    let mut segments: Vec<Seg> = v["results"]["utterances"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|u| Seg {
            start: r2(u["start"].as_f64().unwrap_or(0.0)),
            end: r2(u["end"].as_f64().unwrap_or(0.0)),
            text: u["transcript"].as_str().unwrap_or("").trim().to_string(),
            conf: u["confidence"].as_f64().unwrap_or(0.0),
        })
        .filter(|s| !s.text.is_empty())
        .collect();
    if segments.is_empty() {
        segments = segments_from_words(&words);
    }
    let detected = ch["detected_language"].as_str().map(String::from);
    Ok(Output { model: "deepgram-nova-3".into(), lang: lang.filter(|l| *l != "auto").map(String::from).or(detected), segments, words })
}

// ---------------- Gemini (3.5 Transcribe, Interactions API) ----------------
// Same requests as Auto Transcript Pro's engine/providers/gemini.js: upload once through the Files API,
// then transcribe in parts of at most 25 minutes with word timings, then delete the upload.

const GBASE: &str = "https://generativelanguage.googleapis.com";
const GMODEL: &str = "models/gemini-3.5-transcribe";
const GREVISION: &str = "2026-05-20";
const PART: f64 = 1500.0;
const OVERLAP: f64 = 4.0;

pub fn gemini(store: &Store, flac: &Path, lang: Option<&str>, duration: f64, log: &dyn Fn(&str)) -> Result<Output> {
    let keys = store.of("gemini");
    if keys.is_empty() {
        bail!("no Gemini key saved: run `scribe keys` and add one");
    }
    let mut last = String::new();
    for e in keys {
        let k = store.secret(&e.id)?;
        match gemini_with(&k, flac, lang, duration, log) {
            Ok(o) => return Ok(o),
            Err(err) if err.to_string().starts_with("KEY:") => {
                last = format!("{} ...{}: {}", e.label, e.hint, &err.to_string()[4..]);
                log(&format!("Gemini key {} ...{} failed; trying the next key", e.label, e.hint));
            }
            Err(err) => return Err(err),
        }
    }
    bail!("every Gemini key failed. Last: {last}")
}

fn gerr(code: u16, resp: ureq::Response) -> anyhow::Error {
    let msg = resp.into_string().unwrap_or_default();
    let keyish = code == 401 || code == 429 || ((code == 400 || code == 403) && msg.to_lowercase().contains("api key"));
    let short: String = msg.chars().take(300).collect();
    if keyish { anyhow!("KEY:{code} {short}") } else { anyhow!("Gemini error {code}: {short}") }
}

fn gcall(r: std::result::Result<ureq::Response, ureq::Error>) -> Result<Value> {
    match r {
        Ok(resp) => Ok(resp.into_json()?),
        Err(ureq::Error::Status(code, resp)) => Err(gerr(code, resp)),
        Err(e) => Err(anyhow!("could not reach Gemini: {e}")),
    }
}

fn gemini_with(k: &str, flac: &Path, lang: Option<&str>, duration: f64, log: &dyn Fn(&str)) -> Result<Output> {
    let a = agent();
    let body = std::fs::read(flac)?;
    let start = a
        .post(&format!("{GBASE}/upload/v1beta/files"))
        .set("x-goog-api-key", k)
        .set("X-Goog-Upload-Protocol", "resumable")
        .set("X-Goog-Upload-Command", "start")
        .set("X-Goog-Upload-Header-Content-Length", &body.len().to_string())
        .set("X-Goog-Upload-Header-Content-Type", "audio/flac")
        .set("Content-Type", "application/json")
        .send_string(r#"{"file":{"display_name":"scribe-upload"}}"#);
    let upload_url = match start {
        Ok(r) => r.header("x-goog-upload-url").map(String::from).ok_or_else(|| anyhow!("Gemini gave no upload URL"))?,
        Err(ureq::Error::Status(code, resp)) => return Err(gerr(code, resp)),
        Err(e) => bail!("could not reach Gemini: {e}"),
    };
    let up = gcall(
        a.post(&upload_url).set("X-Goog-Upload-Offset", "0").set("X-Goog-Upload-Command", "upload, finalize").send_bytes(&body),
    )?;
    let mut file = up["file"].clone();
    let name = file["name"].as_str().unwrap_or("").to_string();
    let result = (|| -> Result<Output> {
        for _ in 0..60 {
            match file["state"].as_str() {
                None | Some("ACTIVE") => break,
                Some("FAILED") => bail!("Gemini could not process the audio"),
                _ => {
                    std::thread::sleep(Duration::from_secs(2));
                    file = gcall(a.get(&format!("{GBASE}/v1beta/{name}")).set("x-goog-api-key", k).call())?;
                }
            }
        }
        let count = ((duration / PART).ceil() as usize).max(1);
        let mut words = Vec::new();
        for i in 0..count {
            let mut audio = serde_json::json!({"type":"audio","uri":file["uri"],"mime_type":file["mimeType"].as_str().unwrap_or("audio/flac")});
            let from = i as f64 * PART;
            if count > 1 {
                log(&format!("Gemini part {} of {count}", i + 1));
                let to = ((i + 1) as f64 * PART + OVERLAP).min(duration);
                audio["processing"] = serde_json::json!({"type":"static","start_offset":format!("{from}s"),"end_offset":format!("{to}s")});
            }
            let mut tc = serde_json::json!({"mode":{"type":"verbatim","timestamp_granularities":["word"]}});
            if let Some(l) = lang.filter(|l| *l != "auto") {
                tc["language_codes"] = serde_json::json!([gemini_lang(l)]);
            }
            let req = serde_json::json!({"model":GMODEL,"input":[audio],"generation_config":{"transcription_config":tc}});
            let v = gcall(
                a.post(&format!("{GBASE}/v1beta/interactions"))
                    .set("x-goog-api-key", k)
                    .set("Api-Revision", GREVISION)
                    .send_json(req),
            )?;
            let cut = if count > 1 { (i + 1) as f64 * PART } else { f64::INFINITY };
            let offset = if count > 1 { from } else { 0.0 };
            for w in gemini_words(&v) {
                let w = Seg { start: r2(w.start + offset), end: r2(w.end + offset), ..w };
                if w.start >= from - 0.001 && w.start < cut {
                    words.push(w);
                }
            }
        }
        let segments = segments_from_words(&words);
        Ok(Output { model: "gemini-3.5-transcribe".into(), lang: lang.map(String::from), segments, words })
    })();
    if !name.is_empty() {
        let _ = a.delete(&format!("{GBASE}/v1beta/{name}")).set("x-goog-api-key", k).call();
    }
    result
}

fn gemini_lang(l: &str) -> String {
    match l {
        "bn" => "bn-BD".into(),
        "en" => "en-US".into(),
        other => other.into(),
    }
}

fn secs(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim_end_matches('s').parse().unwrap_or(0.0),
        Value::Object(o) => {
            o.get("seconds").and_then(|x| x.as_f64().or(x.as_str().and_then(|s| s.parse().ok()))).unwrap_or(0.0)
                + o.get("nanos").and_then(|x| x.as_f64()).unwrap_or(0.0) / 1e9
        }
        _ => 0.0,
    }
}

/// Every word_info annotation, wherever the reply nests it.
fn gemini_words(v: &Value) -> Vec<Seg> {
    let mut out = Vec::new();
    fn walk(v: &Value, out: &mut Vec<Seg>) {
        match v {
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(o) => {
                if o.get("type").and_then(|t| t.as_str()) == Some("word_info") {
                    if let Some(t) = o.get("text").and_then(|t| t.as_str()) {
                        let s = o.get("start_offset").or(o.get("startOffset")).map(secs).unwrap_or(0.0);
                        let e = o.get("end_offset").or(o.get("endOffset")).map(secs).unwrap_or(s);
                        out.push(Seg { start: s, end: e, text: t.trim().to_string(), conf: 0.0 });
                        return;
                    }
                }
                o.values().for_each(|x| walk(x, out));
            }
            _ => {}
        }
    }
    walk(v, &mut out);
    out.retain(|w| !w.text.is_empty());
    out
}
