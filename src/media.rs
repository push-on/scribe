//! Finding media files and turning them into 16 kHz mono audio with ffmpeg.
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const EXTS: &[&str] = &[
    "mp4", "mov", "mkv", "webm", "avi", "mxf", "m4v", "mts", "m2ts", "m4a", "mp3", "wav", "aac", "flac", "ogg", "opus", "wma", "aif", "aiff",
];

pub fn collect(inputs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for i in inputs {
        if i.is_dir() {
            walk(i, &mut out);
        } else {
            out.push(i.clone());
        }
    }
    out
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut items: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    items.sort();
    for p in items {
        if p.is_dir() {
            if p.file_name().map_or(false, |n| n == "transcripts") {
                continue;
            }
            walk(&p, out);
        } else if p.extension().and_then(|e| e.to_str()).map_or(false, |e| EXTS.contains(&e.to_ascii_lowercase().as_str())) {
            out.push(p);
        }
    }
}

/// HH:MM:SS[.ms], MM:SS or seconds.
pub fn parse_time(s: &str) -> Result<f64> {
    let mut total = 0.0;
    for part in s.split(':') {
        total = total * 60.0 + part.trim().parse::<f64>().map_err(|_| anyhow::anyhow!("bad time: {s}"))?;
    }
    Ok(total)
}

/// Writes 16 kHz mono 16-bit WAV of [from, to) and returns its duration in seconds.
pub fn to_wav(file: &Path, from: f64, to: Option<f64>, wav: &Path) -> Result<f64> {
    let mut c = Command::new("ffmpeg");
    c.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    if from > 0.0 {
        c.args(["-ss", &format!("{from}")]);
    }
    if let Some(t) = to {
        c.args(["-to", &format!("{t}")]);
    }
    c.arg("-i").arg(file).args(["-vn", "-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"]).arg(wav);
    let out = c.stdin(Stdio::null()).output().map_err(|_| anyhow::anyhow!("ffmpeg not found on PATH"))?;
    if !out.status.success() {
        bail!("ffmpeg could not read the audio: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let bytes = std::fs::metadata(wav)?.len();
    let secs = (bytes.saturating_sub(78)) as f64 / 32000.0;
    if secs < 0.1 {
        bail!("no audio in that range (is --from past the end of the file?)");
    }
    Ok(secs)
}

/// WAV -> FLAC (about half the upload size).
pub fn to_flac(wav: &Path, flac: &Path) -> Result<()> {
    let st = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(wav)
        .args(["-c:a", "flac"])
        .arg(flac)
        .stdin(Stdio::null())
        .status()?;
    if !st.success() {
        bail!("ffmpeg could not make FLAC");
    }
    Ok(())
}
