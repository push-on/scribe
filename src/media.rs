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

/// Writes 16 kHz mono FLAC of [from, to) in one ffmpeg pass and returns its duration in seconds.
pub fn to_flac(file: &Path, from: f64, to: Option<f64>, flac: &Path) -> Result<f64> {
    let mut c = Command::new("ffmpeg");
    c.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    if from > 0.0 {
        c.args(["-ss", &format!("{from}")]);
    }
    if let Some(t) = to {
        c.args(["-to", &format!("{t}")]);
    }
    // 16-bit samples in 1024-sample frames: the same FLAC the old WAV -> FLAC route made. Left to itself, ffmpeg
    // picks 24-bit for float sources (AAC, Opus) and the decoder's tiny frames as blocks: up to twice the upload.
    c.arg("-i").arg(file).args(["-vn", "-ar", "16000", "-ac", "1", "-sample_fmt", "s16", "-c:a", "flac", "-frame_size", "1024"]).arg(flac);
    let out = c.stdin(Stdio::null()).output().map_err(|_| anyhow::anyhow!("ffmpeg not found on PATH"))?;
    if !out.status.success() {
        bail!("ffmpeg could not read the audio: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let secs = flac_seconds(flac)?;
    if secs < 0.1 {
        bail!("no audio in that range (is --from past the end of the file?)");
    }
    Ok(secs)
}

/// The samples of a FLAC that to_flac wrote, as 32-bit floats.
pub fn pcm(flac: &Path) -> Result<Vec<f32>> {
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(flac)
        .args(["-f", "f32le", "-"])
        .stdin(Stdio::null())
        .output()?;
    if !out.status.success() {
        bail!("ffmpeg could not decode the audio: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

/// Duration from the STREAMINFO block, which comes first: "fLaC", a 4-byte block header, then at byte 18
/// 20 bits sample rate, 3 bits channels, 5 bits sample size, 36 bits total samples.
fn flac_seconds(flac: &Path) -> Result<f64> {
    use std::io::Read;
    let mut h = [0u8; 26];
    std::fs::File::open(flac)?.read_exact(&mut h)?;
    if &h[..4] != b"fLaC" {
        bail!("ffmpeg wrote no FLAC");
    }
    let v = u64::from_be_bytes(h[18..26].try_into()?);
    let rate = v >> 44;
    if rate == 0 {
        bail!("FLAC has no sample rate");
    }
    Ok((v & ((1 << 36) - 1)) as f64 / rate as f64)
}
