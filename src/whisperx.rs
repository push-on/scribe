use crate::{engines::Output, out::Seg};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    process::Command,
};

fn python(models: &Path) -> PathBuf {
    models.join("whisperx-venv/Scripts/python.exe")
}

pub fn doctor(models: &Path) {
    let py = python(models);
    let ready = Command::new(&py).args(["-I", "-c", "import whisperx, faster_whisper, torch; print('CUDA' if torch.cuda.is_available() else 'CPU')"])
        .output().ok().filter(|out| out.status.success());
    let status = ready
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_else(|| "missing or broken".into());
    println!("whisperx    : {status} ({})", py.display());
    println!(
        "large-v3    : {}",
        if models.join("whisperx-models/large-v3/model.bin").is_file() {
            "installed"
        } else {
            "missing"
        }
    );
}

#[derive(Deserialize)]
struct ResultData {
    model: String,
    lang: String,
    segments: Vec<Seg>,
    words: Vec<Seg>,
}

pub fn transcribe(
    models: &Path,
    audio: &Path,
    lang: Option<&str>,
    log: &(dyn Fn(&str) + Sync),
) -> Result<Output> {
    let py = python(models);
    let result = audio.with_extension("wx.json");
    let output = Command::new(&py)
        .args(["-I", "-X", "utf8", "-c", include_str!("whisperx_worker.py")])
        .arg(models.join("whisperx-models"))
        .arg(audio)
        .arg(&result)
        .arg(lang.unwrap_or("auto"))
        .env("HF_HUB_DISABLE_TELEMETRY", "1")
        .output()
        .with_context(|| {
            format!(
                "cannot start {}. See WhisperX setup in README.md",
                py.display()
            )
        })?;
    let data = std::fs::read(&result);
    let _ = std::fs::remove_file(&result);
    if !output.status.success() {
        bail!(
            "WhisperX failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let data: ResultData = serde_json::from_slice(&data.context("missing WhisperX result")?)?;
    log(&data.model);
    Ok(Output {
        model: data.model,
        lang: Some(data.lang),
        segments: data.segments,
        words: data.words,
    })
}

pub fn matches(t: &crate::out::Transcript, file: &Path, lang: Option<&str>) -> bool {
    t.mode == "whisperx"
        && t.model
            .starts_with(&format!("WhisperX large-v3 [{}] ", lang.unwrap_or("auto")))
        && file
            .canonicalize()
            .is_ok_and(|p| p.to_string_lossy().trim_start_matches(r"\\?\") == t.file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Args, Engine};
    use clap::Parser;

    #[test]
    fn accepts_whisperx_with_bangla_and_captions() {
        let args = Args::try_parse_from([
            "scribe", "-e", "whisperx", "-l", "bn", "-s", "srt,caps", "a.wav",
        ])
        .unwrap();
        assert_eq!(args.engine, Some(Engine::Whisperx));
        assert_eq!(args.lang.as_deref(), Some("bn"));
    }

    #[test]
    fn cache_separates_requested_languages_and_sources() {
        let path = Path::new("Cargo.toml");
        let t = crate::out::Transcript {
            file: path
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .trim_start_matches(r"\\?\")
                .to_string(),
            model: "WhisperX large-v3 [auto] cuda / WhisperX aligned".into(),
            mode: "whisperx".into(),
            lang: Some("en".into()),
            duration: 1.,
            from: 0.,
            to: None,
            size: 0,
            mtime: 0,
            elapsed: 0.,
            speed_x: 0.,
            errors: 0,
            segments: vec![],
            words: vec![],
        };
        assert!(matches(&t, path, None));
        assert!(matches(&t, path, Some("auto")));
        assert!(!matches(&t, path, Some("bn")));
        assert!(!matches(&t, Path::new("README.md"), None));
    }
}
