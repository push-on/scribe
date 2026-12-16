//! Transcript format (same JSON shape as scribe 1.x) and the srt/vtt/txt/md writers.
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Seg {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Transcript {
    pub file: String,
    pub model: String,
    pub mode: String,
    pub lang: Option<String>,
    pub duration: f64,
    pub from: f64,
    pub to: Option<f64>,
    pub size: u64,
    pub mtime: u64,
    pub elapsed: f64,
    pub speed_x: f64,
    pub errors: u32,
    pub segments: Vec<Seg>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<Seg>,
}

pub fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn hms(t: f64) -> String {
    let s = t.max(0.0) as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn stamp(t: f64, sep: char) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02}{sep}{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

pub fn text(t: &Transcript) -> String {
    t.segments.iter().map(|s| format!("[{}] {}\n", hms(s.start + t.from), s.text)).collect()
}

pub fn plain(t: &Transcript) -> String {
    t.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ") + "\n"
}

pub fn srt(t: &Transcript) -> String {
    t.segments
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{}\n{} --> {}\n{}\n\n", i + 1, stamp(s.start + t.from, ','), stamp(s.end + t.from, ','), s.text))
        .collect()
}

pub fn vtt(t: &Transcript) -> String {
    let mut o = String::from("WEBVTT\n\n");
    for s in &t.segments {
        o += &format!("{} --> {}\n{}\n\n", stamp(s.start + t.from, '.'), stamp(s.end + t.from, '.'), s.text);
    }
    o
}

pub fn md(t: &Transcript, name: &str) -> String {
    let mut o = format!("# {name}\n\n_{} | {} | {}_\n\n", t.model, hms(t.duration), t.mode);
    for s in &t.segments {
        o += &format!("**[{}]** {}\n\n", hms(s.start + t.from), s.text);
    }
    o
}

/// Groups timed words into caption-sized segments: break on sentence end, a pause over 0.8 s, or 12 s length.
pub fn segments_from_words(words: &[Seg]) -> Vec<Seg> {
    let mut out: Vec<Seg> = Vec::new();
    let mut cur: Option<Seg> = None;
    for w in words {
        if let Some(c) = &mut cur {
            let gap = w.start - c.end;
            if gap > 0.8 || w.end - c.start > 12.0 {
                out.push(cur.take().unwrap());
            } else {
                c.text.push(' ');
                c.text += &w.text;
                c.end = w.end;
            }
        }
        if cur.is_none() {
            cur = Some(w.clone());
        }
        let ends = cur.as_ref().map_or(false, |c| c.text.ends_with(['.', '?', '!', '।']));
        if ends {
            out.push(cur.take().unwrap());
        }
    }
    out.extend(cur);
    out
}
