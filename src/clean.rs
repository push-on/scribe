//! Keeps the models folder small. `scribe clean` runs it, and every transcription run starts it in the background.
//!   <models>\cache   the shared cache (earshot's decoded audio and embeddings, model downloads under hf\).
//!                    Files unused for 30 days go first, then the least recently used until the folder is under 2 GB.
//!                    Model weights (cache\hf, about 1.1 GB) count toward the 2 GB but are never deleted.
//!   %TEMP%\scribe-*  work folders of runs that were stopped, once they are a day old.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

pub const CAP: u64 = 2 << 30;
const MAX_AGE: Duration = Duration::from_secs(30 * 86_400);
const TEMP_AGE: Duration = Duration::from_secs(86_400);

pub struct Report {
    pub before: u64,
    pub after: u64,
    pub files: usize,
    pub temp_dirs: usize,
    pub freed: u64,
}

struct File {
    path: PathBuf,
    size: u64,
    used: SystemTime,
}

/// Total bytes under <models>\cache.
pub fn cache_size(models: &Path) -> u64 {
    let mut v = Vec::new();
    walk(&models.join("cache"), &mut v);
    v.iter().map(|f| f.size).sum()
}

pub fn run(models: &Path) -> Report {
    let now = SystemTime::now();
    let cache = models.join("cache");
    let keep = cache.join("hf");
    let mut files = Vec::new();
    walk(&cache, &mut files);
    let before: u64 = files.iter().map(|f| f.size).sum();
    let mut total = before;
    let mut r = Report { before, after: before, files: 0, temp_dirs: 0, freed: 0 };

    let mut doomed: Vec<File> = files.into_iter().filter(|f| !f.path.starts_with(&keep)).collect();
    doomed.sort_by_key(|f| f.used); // least recently used first
    for f in doomed {
        let stale = now.duration_since(f.used).map_or(false, |d| d > MAX_AGE);
        if !stale && total <= CAP {
            break;
        }
        // a file another program has open fails to delete; it stays for the next run
        if std::fs::remove_file(&f.path).is_ok() {
            total -= f.size;
            r.files += 1;
            r.freed += f.size;
        }
    }
    r.after = total;

    if let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) {
        for e in rd.flatten() {
            let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| now.duration_since(t).ok()).map_or(false, |d| d > TEMP_AGE);
            if old && e.file_name().to_string_lossy().starts_with("scribe-") && e.path().is_dir() {
                let mut v = Vec::new();
                walk(&e.path(), &mut v);
                if std::fs::remove_dir_all(e.path()).is_ok() {
                    r.temp_dirs += 1;
                    r.freed += v.iter().map(|f| f.size).sum::<u64>();
                }
            }
        }
    }
    r
}

/// Starts `scribe clean` as a detached process, so a run returns at once.
pub fn spawn_background(models: &Path) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    let Ok(exe) = std::env::current_exe() else { return };
    crate::seal_std_handles();
    let _ = Command::new(exe)
        .arg("clean")
        .arg("--models")
        .arg(models)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS)
        .spawn();
}

fn walk(dir: &Path, out: &mut Vec<File>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let Ok(m) = e.metadata() else { continue };
        if m.is_dir() {
            walk(&e.path(), out);
        } else {
            let t = |x: std::io::Result<SystemTime>| x.unwrap_or(SystemTime::UNIX_EPOCH);
            out.push(File { path: e.path(), size: m.len(), used: t(m.accessed()).max(t(m.modified())) });
        }
    }
}

pub fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / (1u64 << 30) as f64)
}
