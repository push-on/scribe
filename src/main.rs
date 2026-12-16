//! scribe 2: one command for every transcription engine.
//!   local   Parakeet / Canary through scribe-local.exe (scribe 1.x, unchanged, offline)
//!   whisper whisper.cpp + large-v3 (offline; the default for Bangla)
//!   deepgram, gemini  cloud, with keys from `scribe keys`
mod engines;
mod gui;
mod keys;
mod media;
mod out;

use anyhow::{bail, Result};
use clap::{Parser, ValueEnum};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, UNIX_EPOCH};

#[derive(Copy, Clone, PartialEq, Eq, ValueEnum, Debug)]
enum Engine {
    /// Parakeet/Canary (scribe-local.exe), offline
    Local,
    /// whisper.cpp large-v3, offline; Bangla fallback when no Deepgram key
    Whisper,
    /// Deepgram Nova-3 (cloud, needs a key)
    Deepgram,
    /// Gemini 3.5 Transcribe (cloud, needs a key)
    Gemini,
}

#[derive(Parser, Debug)]
#[command(
    name = "scribe",
    version,
    about = "Transcription: local Parakeet/Canary, local Whisper (Bangla), Deepgram, Gemini. Output lands in ./transcripts and is cached.",
    after_help = "Keys: `scribe keys` opens the key window; `scribe keys list|import|test|add|remove` from the command line.\nBangla: `scribe -l bn clip.mp4` (Deepgram when a key is saved, else offline Whisper); `-e whisper` forces offline."
)]
struct Args {
    /// Media files or folders (folders are scanned recursively)
    inputs: Vec<PathBuf>,
    /// Engine. Default: local; for --lang bn, deepgram when a key is saved, else whisper
    #[arg(short = 'e', long, value_enum)]
    engine: Option<Engine>,
    /// Shortcut for --engine deepgram
    #[arg(long)]
    deepgram: bool,
    /// Shortcut for --engine gemini
    #[arg(long)]
    gemini: bool,
    /// Shortcut for --engine whisper
    #[arg(long)]
    whisper: bool,
    /// Local model choice: auto, accurate (Parakeet), fast (Canary)
    #[arg(short, long, default_value = "auto")]
    mode: String,
    /// Shortcut for --mode fast
    #[arg(long)]
    fast: bool,
    /// Shortcut for --mode accurate
    #[arg(long)]
    accurate: bool,
    /// Output folder for transcripts
    #[arg(short, long, default_value = "transcripts")]
    out: PathBuf,
    /// What to print: auto, text, plain, json, srt, summary, none
    #[arg(short, long, default_value = "auto")]
    print: String,
    /// Extra files besides .json: srt,vtt,txt,md
    #[arg(short, long)]
    save: Option<String>,
    /// Start time (HH:MM:SS[.ms], MM:SS or seconds)
    #[arg(long)]
    from: Option<String>,
    /// End time
    #[arg(long)]
    to: Option<String>,
    /// Language. Local Canary: en,de,es,fr. Whisper/Deepgram/Gemini: bn, en, ... or auto
    #[arg(short, long)]
    lang: Option<String>,
    /// Word timestamps in json (local accurate mode; Deepgram/Gemini always include them)
    #[arg(short, long)]
    words: bool,
    /// Re-transcribe even if a cached result exists
    #[arg(long)]
    force: bool,
    /// Models folder (default: $SCRIBE_MODELS or the folder above scribe.exe)
    #[arg(long)]
    models: Option<PathBuf>,
    /// Check ffmpeg, models, Whisper and keys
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
    exe.parent().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(r"D:\Code\Voice Models"))
}

fn local_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("scribe-local.exe")
}

fn main() {
    let raw: Vec<String> = std::env::args().collect();
    let code = if raw.get(1).map(String::as_str) == Some("keys") {
        keys_cmd(&raw[2..])
    } else {
        run(&raw)
    };
    match code {
        Ok(c) => std::process::exit(c),
        Err(e) => {
            eprintln!("scribe: {e:#}");
            std::process::exit(1);
        }
    }
}

fn run(raw: &[String]) -> Result<i32> {
    let a = Args::parse_from(raw);
    let lang = a.lang.as_deref().map(str::to_lowercase);
    let engine = if a.deepgram {
        Engine::Deepgram
    } else if a.gemini {
        Engine::Gemini
    } else if a.whisper {
        Engine::Whisper
    } else if let Some(e) = a.engine {
        e
    } else if lang.as_deref().map_or(false, |l| l.starts_with("bn")) {
        // Deepgram handles Bangla mixed with English far better than Whisper; Whisper is the offline fallback.
        let has_key = keys::Store::open(&models_dir(&a.models)).map_or(false, |s| !s.of("deepgram").is_empty());
        if has_key { Engine::Deepgram } else { Engine::Whisper }
    } else {
        Engine::Local
    };

    if engine == Engine::Local || a.doctor {
        let code = forward_local(raw)?;
        if !a.doctor {
            return Ok(code);
        }
        doctor_extra(&models_dir(&a.models));
        return Ok(code);
    }

    let models = models_dir(&a.models);
    let store = keys::Store::open(&models)?;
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
    let tag = format!("{engine:?}").to_lowercase();
    let tmp = std::env::temp_dir().join(format!("scribe-{}", std::process::id()));
    std::fs::create_dir_all(&tmp)?;
    let mut failed = 0;
    for (n, file) in files.iter().enumerate() {
        let stem = file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "audio".into());
        let base = a.out.join(format!("{stem}.{tag}"));
        let name = file.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let res = (|| -> Result<(out::Transcript, bool)> {
            let meta = std::fs::metadata(file)?;
            let size = meta.len();
            let mtime = meta.modified()?.duration_since(UNIX_EPOCH)?.as_secs();
            if !a.force {
                if let Ok(s) = std::fs::read_to_string(json_path(&base)) {
                    // tolerate a BOM (Windows PowerShell 5.1 adds one when a transcript is edited and saved)
                    if let Ok(t) = serde_json::from_str::<out::Transcript>(s.trim_start_matches('\u{feff}')) {
                        if t.size == size && t.mtime == mtime && t.from == from && t.to == to && t.lang.is_some() == lang.is_some() {
                            write_extras(&t, &base, &name, &save)?;
                            return Ok((t, true));
                        }
                    }
                }
            }
            log(&format!("[{}/{}] {name} -> {tag}", n + 1, files.len()));
            let t0 = Instant::now();
            let wav = tmp.join(format!("{n}.wav"));
            let duration = media::to_wav(file, from, to, &wav)?;
            let o = match engine {
                Engine::Whisper => engines::whisper(&models, &wav, lang.as_deref().unwrap_or("bn"), &tmp.join(format!("{n}.w")), quiet)?,
                Engine::Deepgram | Engine::Gemini => {
                    let flac = tmp.join(format!("{n}.flac"));
                    media::to_flac(&wav, &flac)?;
                    let r = if engine == Engine::Deepgram {
                        engines::deepgram(&store, &flac, lang.as_deref(), &log)
                    } else {
                        engines::gemini(&store, &flac, lang.as_deref(), duration, &log)
                    };
                    let _ = std::fs::remove_file(&flac);
                    r?
                }
                Engine::Local => unreachable!(),
            };
            let _ = std::fs::remove_file(&wav);
            let elapsed = t0.elapsed().as_secs_f64();
            let t = out::Transcript {
                file: file.canonicalize().unwrap_or(file.clone()).to_string_lossy().trim_start_matches(r"\\?\").to_string(),
                model: o.model,
                mode: tag.clone(),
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
            write_extras(&t, &base, &name, &save)?;
            Ok((t, false))
        })();
        match res {
            Ok((t, cached)) => match print.as_str() {
                "text" => print!("{}", out::text(&t)),
                "plain" => print!("{}", out::plain(&t)),
                "srt" => print!("{}", out::srt(&t)),
                "json" => println!("{}", serde_json::to_string_pretty(&t)?),
                "summary" => println!(
                    "{} {name}: {} segments, {:.0}s audio{}",
                    if cached { "cached" } else { "ok" },
                    t.segments.len(),
                    t.duration,
                    if cached { String::new() } else { format!(", {:.1}x", t.speed_x) }
                ),
                _ => {}
            },
            Err(e) => {
                failed += 1;
                eprintln!("FAILED {name}: {e:#}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(if failed > 0 { 2 } else { 0 })
}

fn json_path(base: &Path) -> PathBuf {
    PathBuf::from(format!("{}.json", base.display()))
}

fn write_extras(t: &out::Transcript, base: &Path, name: &str, save: &[String]) -> Result<()> {
    for s in save {
        let body = match s.as_str() {
            "srt" => out::srt(t),
            "vtt" => out::vtt(t),
            "txt" => out::text(t),
            "md" => out::md(t, name),
            other => bail!("unknown --save format: {other}"),
        };
        std::fs::write(format!("{}.{s}", base.display()), body)?;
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
            "--deepgram" | "--gemini" | "--whisper" => {}
            s if s.starts_with("--engine=") => {}
            _ => args.push(a.clone()),
        }
    }
    let st = Command::new(exe).args(args).status()?;
    Ok(st.code().unwrap_or(1))
}

fn doctor_extra(models: &Path) {
    let w = models.join("whisper");
    let ok = |b: bool| if b { "ok" } else { "MISSING" };
    println!("\n-- scribe 2 --");
    println!("whisper-cli : {}", ok(w.join("bin/Release/whisper-cli.exe").exists()));
    println!("large-v3    : {}", ok(w.join("ggml-large-v3.bin").exists()));
    match keys::Store::open(models) {
        Ok(s) => {
            for (id, name) in keys::PROVIDERS {
                println!("{name:<12}: {} key(s)", s.of(id).len());
            }
        }
        Err(e) => println!("keys        : {e}"),
    }
}

// ---------------- scribe keys ----------------

fn keys_cmd(args: &[String]) -> Result<i32> {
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
    let models = models_dir(&models_arg);
    match rest.as_slice() {
        [] | ["menu"] | ["gui"] => {
            gui::run(models)?;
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
            println!("scribe keys            open the key window\nscribe keys list       show saved keys (names and last 4 characters only)\nscribe keys import     copy keys from Auto Transcript Pro\nscribe keys test [p]   check keys still work\nscribe keys add <p> [name] < keyfile   add a key from stdin\nscribe keys remove <id>");
            Ok(1)
        }
    }
}
