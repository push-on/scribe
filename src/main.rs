//! scribe 2: one command for every transcription engine.
//!   local   Parakeet / Canary through scribe-local.exe (scribe 1.x, unchanged, offline)
//!   cohere, cohere-nano  Cohere Transcribe 2, offline, through transcribe.cpp (cohere is the default)
//!   deepgram, gemini  cloud, with keys from `scribe keys` (Deepgram is the default for Bangla)
//! After every run a background `scribe clean` keeps the models folder's cache under 2 GB.
mod clean;
mod cohere;
mod engines;
mod keys;
mod media;
mod mix;
mod out;
mod web;
mod whisperx;

use anyhow::{bail, Result};
use clap::{Parser, ValueEnum};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Instant, UNIX_EPOCH};

#[derive(Copy, Clone, PartialEq, Eq, ValueEnum, Debug)]
enum Engine {
    /// Parakeet/Canary (scribe-local.exe), offline
    Local,
    /// Cohere Transcribe 2 (2B), offline, the default
    Cohere,
    /// Cohere Transcribe 2 Nano (450M), offline, smaller and faster
    CohereNano,
    /// Whisper Large V3 with WhisperX word alignment, local
    #[value(name = "whisperx")]
    Whisperx,
    /// Deepgram Nova-3 (cloud, needs a key)
    Deepgram,
    /// Gemini 3.5 Transcribe (cloud, needs a key)
    Gemini,
}

impl Engine {
    /// The engine's name on the command line and in output file names.
    fn name(self) -> String {
        self.to_possible_value().map(|v| v.get_name().to_string()).unwrap_or_default()
    }

    /// The Cohere model this engine runs, if it is one.
    fn cohere(self) -> Option<&'static str> {
        match self {
            Engine::Cohere => Some(cohere::FULL),
            Engine::CohereNano => Some(cohere::NANO),
            _ => None,
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "scribe",
    version,
    about = "Transcription: local Parakeet/Canary, WhisperX, Cohere Transcribe 2, Deepgram, Gemini. Output lands in ./transcripts and is cached.",
    after_help = "Keys: `scribe keys` opens the key window; `scribe keys list|import|test|add|remove` from the command line.\nBangla: `scribe -l bn clip.mp4` (Deepgram).\nSpace: `scribe clean` keeps the models folder's cache under 2 GB; it also runs in the background after every run."
)]
struct Args {
    /// Media files or folders (folders are scanned recursively)
    inputs: Vec<PathBuf>,
    /// Engine. Default: cohere; deepgram for --lang bn; local with --accurate, --fast or --mode
    #[arg(short = 'e', long, value_enum)]
    engine: Option<Engine>,
    /// Shortcut for --engine deepgram
    #[arg(long)]
    deepgram: bool,
    /// Shortcut for --engine gemini
    #[arg(long)]
    gemini: bool,
    /// Use the local engine with: accurate (Parakeet), fast (Canary) or auto
    #[arg(short, long)]
    mode: Option<String>,
    /// Canary. Shortcut for --mode fast
    #[arg(long)]
    fast: bool,
    /// Parakeet. Shortcut for --mode accurate
    #[arg(long)]
    accurate: bool,
    /// Output folder for transcripts
    #[arg(short, long, default_value = "transcripts")]
    out: PathBuf,
    /// What to print: auto, text, plain, json, srt, summary, none
    #[arg(short, long, default_value = "auto")]
    print: String,
    /// Extra files besides .json: srt,vtt (captions: 2 short lines, no punctuation), txt, md, caps (.caps.json for HyperFrames)
    #[arg(short, long)]
    save: Option<String>,
    /// Start time (HH:MM:SS[.ms], MM:SS or seconds)
    #[arg(long)]
    from: Option<String>,
    /// End time
    #[arg(long)]
    to: Option<String>,
    /// Language. Local Canary: en,de,es,fr. Cohere: 14 languages, detected when left out (no bn). Deepgram/Gemini: bn, en, ... or auto
    #[arg(short, long)]
    lang: Option<String>,
    /// Word timestamps in json (local accurate mode; the other engines always include them)
    #[arg(short, long)]
    words: bool,
    /// Re-transcribe even if a cached result exists
    #[arg(long)]
    force: bool,
    /// Models folder (default: $SCRIBE_MODELS or the folder above scribe.exe)
    #[arg(long)]
    models: Option<PathBuf>,
    /// Check ffmpeg, models, keys and cache size
    #[arg(long)]
    doctor: bool,
    /// No progress on stderr
    #[arg(short, long)]
    quiet: bool,
}

fn models_dir(arg: &Option<PathBuf>) -> PathBuf {
    if let Some(m) = arg {
        return m.clone();
    }
    if let Ok(m) = std::env::var("SCRIBE_MODELS") {
        return m.into();
    }
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

fn local_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("scribe-local.exe")
}

fn main() {
    let raw: Vec<String> = std::env::args().collect();
    let code = match raw.get(1).map(String::as_str) {
        Some("keys") => keys_cmd(&raw[2..]),
        Some("clean") => clean_cmd(&raw[2..]),
        _ => run(&raw),
    };
    match code {
        Ok(c) => std::process::exit(c),
        Err(e) => {
            eprintln!("scribe: {e:#}");
            std::process::exit(1);
        }
    }
}

/// The engine for this run: the one asked for, else Deepgram for Bangla, else Cohere Transcribe 2.
fn pick(a: &Args, lang: Option<&str>, cohere_installed: bool) -> Engine {
    if a.deepgram {
        Engine::Deepgram
    } else if a.gemini {
        Engine::Gemini
    } else if let Some(e) = a.engine {
        e
    } else if lang.map_or(false, |l| l.starts_with("bn")) {
        // Default to the bilingual cloud merge only when no engine was selected.
        Engine::Deepgram
    } else if a.accurate || a.fast || a.mode.is_some() || !cohere_installed || !cohere::knows(lang) {
        // --accurate, --fast and --mode name a scribe-local model
        Engine::Local
    } else {
        Engine::Cohere
    }
}

fn run(raw: &[String]) -> Result<i32> {
    let a = Args::parse_from(raw);
    let lang = a.lang.as_deref().map(str::to_lowercase);
    let models = models_dir(&a.models);
    let engine = pick(&a, lang.as_deref(), cohere::installed(&models));
    if a.doctor {
        let code = if local_exe().is_file() { forward_local(raw)? } else { 0 };
        doctor_extra(&models);
        return Ok(code);
    }
    let res = if engine == Engine::Local { forward_local(raw) } else { transcribe(&a, engine, lang, &models) };
    clean::spawn_background(&models);
    res
}

fn transcribe(a: &Args, engine: Engine, lang: Option<String>, models: &Path) -> Result<i32> {
    let store = keys::Store::open(models)?;
    let from = a.from.as_deref().map(media::parse_time).transpose()?.unwrap_or(0.0);
    let to = a.to.as_deref().map(media::parse_time).transpose()?;
    let files = media::collect(&a.inputs);
    if files.is_empty() {
        bail!("no media files given");
    }
    std::fs::create_dir_all(&a.out)?;
    let save: Vec<String> = a.save.as_deref().unwrap_or("").split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
    let print = match a.print.as_str() {
        "auto" if files.len() == 1 => "text",
        "auto" => "summary",
        p => p,
    }
    .to_string();
    let quiet = a.quiet;
    let log = move |m: &str| {
        if !quiet {
            eprintln!("{m}");
        }
    };
    let tag = engine.name();
    let tmp = std::env::temp_dir().join(format!("scribe-{}", std::process::id()));
    std::fs::create_dir_all(&tmp)?;
    let failed = AtomicUsize::new(0);
    let next = AtomicUsize::new(0);
    // cloud work is mostly waiting, so a few files go at once; a local model does one at a time
    let workers = if engine == Engine::Whisperx || engine.cohere().is_some() { 1 } else { 4 };
    std::thread::scope(|s| {
        for _ in 0..files.len().min(workers) {
            s.spawn(|| loop {
                let n = next.fetch_add(1, Ordering::Relaxed);
                let Some(file) = files.get(n) else { break };
                let name = file.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                match transcribe_one(a, engine, &lang, models, &store, &save, &tag, &tmp, from, to, n, files.len(), file, &log) {
                    Ok((t, cached)) => report(&print, &name, &t, cached),
                    Err(e) => {
                        failed.fetch_add(1, Ordering::Relaxed);
                        eprintln!("FAILED {name}: {e:#}");
                    }
                }
            });
        }
    });
    cohere::close();
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(if failed.into_inner() > 0 { 2 } else { 0 })
}

fn report(print: &str, name: &str, t: &out::Transcript, cached: bool) {
    match print {
        "text" => print!("{}", out::text(t)),
        "plain" => print!("{}", out::plain(t)),
        "srt" => print!("{}", out::srt(t)),
        "json" => println!("{}", serde_json::to_string_pretty(t).unwrap_or_default()),
        "summary" => println!(
            "{} {name}: {} segments, {:.0}s audio{}",
            if cached { "cached" } else { "ok" },
            t.segments.len(),
            t.duration,
            if cached { String::new() } else { format!(", {:.1}x", t.speed_x) }
        ),
        _ => {}
    }
}

/// One file: the cached transcript when it still matches the file, else a fresh one.
#[allow(clippy::too_many_arguments)]
fn transcribe_one(
    a: &Args,
    engine: Engine,
    lang: &Option<String>,
    models: &Path,
    store: &keys::Store,
    save: &[String],
    tag: &str,
    tmp: &Path,
    from: f64,
    to: Option<f64>,
    n: usize,
    count: usize,
    file: &PathBuf,
    log: &(dyn Fn(&str) + Sync),
) -> Result<(out::Transcript, bool)> {
    let stem = file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "audio".into());
    let base = a.out.join(format!("{stem}.{tag}"));
    let name = file.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let meta = std::fs::metadata(file)?;
    let size = meta.len();
    let mtime = meta.modified()?.duration_since(UNIX_EPOCH)?.as_secs();
    if !a.force {
        if let Ok(s) = std::fs::read_to_string(json_path(&base)) {
            // tolerate a BOM (Windows PowerShell 5.1 adds one when a transcript is edited and saved)
            if let Ok(t) = serde_json::from_str::<out::Transcript>(s.trim_start_matches('\u{feff}')) {
                let same_request = if engine == Engine::Whisperx {
                    whisperx::matches(&t, file, lang.as_deref())
                } else {
                    t.lang.is_some() == lang.is_some()
                };
                if t.size == size && t.mtime == mtime && t.from == from && t.to == to && same_request {
                    write_extras(&t, &base, &name, save)?;
                    return Ok((t, true));
                }
            }
        }
    }
    log(&format!("[{}/{count}] {name} -> {tag}", n + 1));
    let t0 = Instant::now();
    let flac = tmp.join(format!("{n}.flac"));
    let duration = media::to_flac(file, from, to, &flac)?;
    let o = match engine {
        Engine::Deepgram if lang.as_deref().map_or(false, |l| l.starts_with("bn")) => engines::deepgram_bangla(store, &flac, log),
        Engine::Deepgram => engines::deepgram(store, &flac, lang.as_deref(), log),
        Engine::Gemini => engines::gemini(store, &flac, lang.as_deref(), duration, log),
        Engine::Cohere | Engine::CohereNano => cohere::transcribe(models, engine.cohere().unwrap_or_default(), &flac, lang.as_deref(), log),
        Engine::Whisperx => whisperx::transcribe(models, &flac, lang.as_deref(), log),
        Engine::Local => unreachable!(),
    };
    let _ = std::fs::remove_file(&flac);
    let o = o?;
    let elapsed = t0.elapsed().as_secs_f64();
    let t = out::Transcript {
        file: file.canonicalize().unwrap_or(file.clone()).to_string_lossy().trim_start_matches(r"\\?\").to_string(),
        model: o.model,
        mode: tag.to_string(),
        lang: o.lang,
        duration: out::r2(duration),
        from,
        to,
        size,
        mtime,
        elapsed: (elapsed * 10.0).round() / 10.0,
        speed_x: if elapsed > 0.0 { (duration / elapsed * 10.0).round() / 10.0 } else { 0.0 },
        errors: 0,
        segments: o.segments,
        words: o.words,
    };
    std::fs::write(json_path(&base), serde_json::to_string_pretty(&t)?)?;
    write_extras(&t, &base, &name, save)?;
    Ok((t, false))
}

fn json_path(base: &Path) -> PathBuf {
    PathBuf::from(format!("{}.json", base.display()))
}

fn write_extras(t: &out::Transcript, base: &Path, name: &str, save: &[String]) -> Result<()> {
    for s in save {
        let (body, ext) = match s.as_str() {
            "srt" => (out::srt(t), "srt"),
            "vtt" => (out::vtt(t), "vtt"),
            "txt" => (out::text(t), "txt"),
            "md" => (out::md(t, name), "md"),
            "caps" => (out::caps(t), "caps.json"),
            other => bail!("unknown --save format: {other}"),
        };
        std::fs::write(format!("{}.{ext}", base.display()), body)?;
    }
    Ok(())
}

/// Runs scribe-local.exe (scribe 1.x) with the same arguments, minus the engine flags it doesn't know.
fn forward_local(raw: &[String]) -> Result<i32> {
    let exe = local_exe();
    if !exe.exists() {
        bail!("{} is missing", exe.display());
    }
    let mut args = Vec::new();
    let mut skip = false;
    for a in &raw[1..] {
        if skip {
            skip = false;
            continue;
        }
        match a.as_str() {
            "-e" | "--engine" => skip = true,
            "--deepgram" | "--gemini" => {}
            s if s.starts_with("--engine=") => {}
            _ => args.push(a.clone()),
        }
    }
    let st = Command::new(exe).args(args).status()?;
    Ok(st.code().unwrap_or(1))
}

fn doctor_extra(models: &Path) {
    whisperx::doctor(models);
    println!("\n-- scribe 2 --");
    for (name, file) in [("cohere", cohere::model_file(models, cohere::FULL)), ("cohere-nano", cohere::model_file(models, cohere::NANO)), ("cohere-dll", cohere::dll())] {
        println!("{name:<12}: {} ({})", if file.exists() { "installed" } else { "MISSING" }, file.display());
    }
    println!("cache       : {} of {} ({})", clean::gb(clean::cache_size(models)), clean::gb(clean::CAP), models.join("cache").display());
    match keys::Store::open(models) {
        Ok(s) => {
            for (id, name) in keys::PROVIDERS {
                println!("{name:<12}: {} key(s)", s.of(id).len());
            }
        }
        Err(e) => println!("keys        : {e}"),
    }
}

/// Makes this process's stdin/stdout/stderr non-inheritable before it starts a program that may outlive it
/// (the background clean, the browser). Otherwise that program holds a caller's output pipe open and the caller
/// (a script reading scribe's output) waits for it to exit.
pub(crate) fn seal_std_handles() {
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        unsafe {
            SetHandleInformation(GetStdHandle(h), HANDLE_FLAG_INHERIT, 0);
        }
    }
}

/// Splits `--models <dir>` off the arguments of `scribe keys` / `scribe clean`.
fn split_models(args: &[String]) -> (PathBuf, Vec<&str>) {
    let mut models_arg = None;
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--models" {
            models_arg = it.next().map(PathBuf::from);
        } else {
            rest.push(a.as_str());
        }
    }
    (models_dir(&models_arg), rest)
}

// ---------------- scribe clean ----------------

fn clean_cmd(args: &[String]) -> Result<i32> {
    let (models, _) = split_models(args);
    let r = clean::run(&models);
    println!("cache  {} -> {} (limit {}), {} file(s) removed", clean::gb(r.before), clean::gb(r.after), clean::gb(clean::CAP), r.files);
    println!("temp   {} leftover folder(s) removed", r.temp_dirs);
    println!("freed  {}", clean::gb(r.freed));
    Ok(0)
}

// ---------------- scribe keys ----------------

fn keys_cmd(args: &[String]) -> Result<i32> {
    let (models, rest) = split_models(args);
    match rest.as_slice() {
        [] | ["menu"] | ["gui"] | ["--no-open"] => {
            web::run(models, rest != ["--no-open"])?;
            Ok(0)
        }
        ["list"] | ["list", "--json"] => {
            let s = keys::Store::open(&models)?;
            if rest.len() == 2 {
                println!("{}", serde_json::to_string_pretty(&s.entries)?);
            } else if s.entries.is_empty() {
                println!("no keys saved. Run `scribe keys` to add some.");
            } else {
                for (id, name) in keys::PROVIDERS {
                    for (n, e) in s.of(id).iter().enumerate() {
                        println!("{name:<12} {}. {:<32} ...{}  id={}", n + 1, e.label, e.hint, e.id);
                    }
                }
                for e in s.entries.iter().filter(|e| !keys::PROVIDERS.iter().any(|p| p.0 == e.provider)) {
                    println!("{:<12} -  {:<32} ...{}  id={}", e.provider, e.label, e.hint, e.id);
                }
            }
            Ok(0)
        }
        ["import"] => {
            let mut s = keys::Store::open(&models)?;
            let added = keys::import_autotranscript(&mut s)?;
            if added.is_empty() {
                println!("nothing new to import");
            } else {
                for a in added {
                    println!("imported {a}");
                }
            }
            Ok(0)
        }
        ["test"] | ["test", _] => {
            let s = keys::Store::open(&models)?;
            let mut bad = 0;
            for e in s.entries.iter().filter(|e| rest.len() == 1 || e.provider == rest[1] || e.id == rest[1]) {
                let r = s.secret(&e.id).map_err(|e| e.to_string()).and_then(|k| keys::check(&e.provider, &k));
                match r {
                    Ok(None) => println!("ok    {} ...{}", e.label, e.hint),
                    Ok(Some(n)) => println!("?     {} ...{}: {n}", e.label, e.hint),
                    Err(m) => {
                        bad += 1;
                        println!("BAD   {} ...{}: {m}", e.label, e.hint)
                    }
                }
            }
            Ok(if bad > 0 { 2 } else { 0 })
        }
        ["add", provider] | ["add", provider, _] => {
            // the key comes on stdin, never on the command line
            let mut k = String::new();
            std::io::stdin().read_to_string(&mut k)?;
            if let Err(m) = keys::check(provider, k.trim()) {
                bail!(m);
            }
            let mut s = keys::Store::open(&models)?;
            let e = s.add(provider, rest.get(2).copied().unwrap_or(""), &k)?;
            println!("saved {} ...{}", e.label, e.hint);
            Ok(0)
        }
        ["remove", id] => {
            let mut s = keys::Store::open(&models)?;
            if !s.entries.iter().any(|e| e.id == *id) {
                bail!("no key with id {id} (see `scribe keys list`)");
            }
            s.remove(id)?;
            println!("removed {id}");
            Ok(0)
        }
        _ => {
            println!("scribe keys            open the key window (--no-open: only print its address)\nscribe keys list      show saved keys (names and last 4 characters only)\nscribe keys import     copy keys from Auto Transcript Pro\nscribe keys test [p]   check keys still work\nscribe keys add <p> [name] < keyfile   add a key from stdin\nscribe keys remove <id>");
            Ok(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_engine() {
        let pick = |line: &str, installed| {
            let a = Args::parse_from(line.split(' '));
            super::pick(&a, a.lang.as_deref(), installed)
        };
        assert_eq!(pick("scribe a.mp4", true), Engine::Cohere);
        assert_eq!(pick("scribe -w -l en a.mp4", true), Engine::Cohere);
        assert_eq!(pick("scribe -l auto a.mp4", true), Engine::Cohere);
        assert_eq!(pick("scribe -l bn a.mp4", true), Engine::Deepgram);
        assert_eq!(pick("scribe -e whisperx -l bn a.mp4", true), Engine::Whisperx);
        // naming a Parakeet or Canary mode, or a language Cohere doesn't know, stays with scribe-local
        for line in ["scribe --accurate -w a.mp4", "scribe --fast a.mp4", "scribe -m auto a.mp4", "scribe -l sv a.mp4", "scribe --engine local --mode accurate a.mp4"] {
            assert_eq!(pick(line, true), Engine::Local, "{line}");
        }
        assert_eq!(pick("scribe a.mp4", false), Engine::Local);
        assert_eq!(pick("scribe -e cohere-nano a.mp4", true), Engine::CohereNano);
    }
}