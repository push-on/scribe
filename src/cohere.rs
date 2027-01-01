//! Cohere Transcribe 2 and Transcribe 2 Nano, offline: on the graphics card through Vulkan, on the CPU when that fails.
//! The engine is transcribe.cpp, loaded at run time from bin\transcribe-cpp\. It has its own folder because
//! scribe-local.exe needs older ggml DLLs with the same names beside it.
use crate::engines::Output;
use crate::out::{r2, segments_from_words, Seg};
use anyhow::{anyhow, bail, Result};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32};

pub const FULL: &str = "cohere-transcribe-2.0";
pub const NANO: &str = "cohere-transcribe-2.0-nano";
const LANGS: &[&str] = &["en", "fr", "de", "it", "es", "pt", "el", "nl", "pl", "zh", "ja", "ko", "vi", "ar"];

pub fn model_file(models: &Path, id: &str) -> PathBuf {
    models.join(id).join(format!("{id}-Q8_0.gguf"))
}

pub fn dll() -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("transcribe-cpp").join("transcribe.dll")
}

/// Whether the default engine can run: its DLL and the full model are there.
pub fn installed(models: &Path) -> bool {
    dll().exists() && model_file(models, FULL).exists()
}

/// The language code without its region, or None for auto.
fn code(lang: Option<&str>) -> Option<&str> {
    lang.filter(|l| *l != "auto").map(|l| l.split(['-', '_']).next().unwrap_or(l))
}

pub fn knows(lang: Option<&str>) -> bool {
    code(lang).map_or(true, |c| LANGS.contains(&c))
}

// ---------------- the C API (include/transcribe.h) ----------------

/// The structs below match this version of the DLL; another version may lay them out differently.
const VERSION: &str = "0.6.0";

const OK: c_int = 0;
const ERR_OOM: c_int = 7;
const ERR_BACKEND: c_int = 8;
const ERR_TRUNCATED: c_int = 18;
const ERR_REPETITION: c_int = 19;
const BACKEND_AUTO: c_int = 0;
const BACKEND_CPU: c_int = 1;
const TIMESTAMPS_WORD: c_int = 3;

#[repr(C)]
struct LoadParams {
    struct_size: u64,
    backend: c_int,
    device: *const c_void,
    no_mmap: bool,
    metadata_only: bool,
}

#[repr(C)]
struct RunParams {
    struct_size: u64,
    task: c_int,
    timestamps: c_int,
    pnc: c_int,
    itn: c_int,
    diarize: c_int,
    language: *const c_char,
    target_language: *const c_char,
    keep_special_tags: bool,
    family: *const c_void,
    spec_k_drafts: i32,
    vocabulary: *const *const c_char,
    n_vocabulary: i32,
    prompt: *const c_char,
    prefix: *const c_char,
    transcript_style: c_int,
}

#[repr(C)]
struct Segment {
    struct_size: u64,
    t0_ms: i64,
    t1_ms: i64,
    first_word: c_int,
    n_words: c_int,
    first_token: c_int,
    n_tokens: c_int,
    text: *const c_char,
    speaker_id: i32,
}

#[repr(C)]
struct Word {
    struct_size: u64,
    t0_ms: i64,
    t1_ms: i64,
    seg_index: c_int,
    first_token: c_int,
    n_tokens: c_int,
    text: *const c_char,
}

macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct Api { $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)* }
        impl Api {
            fn load(dll: &Path) -> Result<Api> {
                let wide: Vec<u16> = dll.as_os_str().encode_wide().chain([0]).collect();
                // look for its other DLLs in its own folder, not beside scribe.exe (older ones live there)
                let lib = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32) };
                if lib.is_null() {
                    bail!("could not load {}: {}", dll.display(), std::io::Error::last_os_error());
                }
                Ok(Api { $($name: {
                    let symbol = concat!("transcribe_", stringify!($name), "\0");
                    let f = unsafe { GetProcAddress(lib, symbol.as_ptr()) }.ok_or_else(|| anyhow!("{} has no {}", dll.display(), symbol.trim_end_matches('\0')))?;
                    unsafe { std::mem::transmute(f) }
                },)* })
            }
        }
    };
}

api! {
    version: fn() -> *const c_char;
    status_string: fn(c_int) -> *const c_char;
    log_set: fn(*const c_void, *mut c_void);
    init_backends_default: fn() -> c_int;
    model_load_params_init: fn(*mut LoadParams);
    run_params_init: fn(*mut RunParams);
    segment_init: fn(*mut Segment);
    word_init: fn(*mut Word);
    open: fn(*const c_char, *const LoadParams, *const c_void, *mut *mut c_void) -> c_int;
    session_free: fn(*mut c_void);
    get_model: fn(*const c_void) -> *const c_void;
    model_backend: fn(*const c_void) -> *const c_char;
    run: fn(*mut c_void, *const f32, c_int, *const RunParams) -> c_int;
    n_segments: fn(*const c_void) -> c_int;
    get_segment: fn(*const c_void, c_int, *mut Segment) -> c_int;
    get_word: fn(*const c_void, c_int, *mut Word) -> c_int;
}

fn text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().trim().to_string()
}

// ---------------- the engine ----------------

struct Engine {
    api: Api,
    session: *mut c_void,
}

// only ever used by the thread that holds LOADED
unsafe impl Send for Engine {}

/// The model stays loaded for the whole run, so only the first file waits for it.
static LOADED: Mutex<Option<Engine>> = Mutex::new(None);

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe { (self.api.session_free)(self.session) };
    }
}

impl Engine {
    fn start() -> Result<Engine> {
        let api = Api::load(&dll())?;
        let v = text(unsafe { (api.version)() });
        if v != VERSION {
            bail!("{} is version {v}, scribe needs {VERSION}", dll().display());
        }
        unsafe { (api.log_set)(null(), null_mut()) };
        let e = Engine { api, session: null_mut() };
        let st = unsafe { (e.api.init_backends_default)() };
        if st != OK {
            bail!("could not start transcribe.cpp: {}", e.status(st));
        }
        Ok(e)
    }

    fn status(&self, st: c_int) -> String {
        text(unsafe { (self.api.status_string)(st) })
    }

    /// Loads the model, replacing the one that is loaded.
    fn open(&mut self, file: &CStr, backend: c_int) -> c_int {
        unsafe {
            (self.api.session_free)(self.session);
            self.session = null_mut();
            let mut p: LoadParams = std::mem::zeroed();
            (self.api.model_load_params_init)(&mut p);
            p.backend = backend;
            (self.api.open)(file.as_ptr(), &p, null(), &mut self.session)
        }
    }

    fn run(&mut self, pcm: &[f32], lang: Option<&CStr>) -> c_int {
        unsafe {
            let mut p: RunParams = std::mem::zeroed();
            (self.api.run_params_init)(&mut p);
            p.timestamps = TIMESTAMPS_WORD;
            p.language = lang.map_or(null(), CStr::as_ptr);
            (self.api.run)(self.session, pcm.as_ptr(), pcm.len() as c_int, &p)
        }
    }

    fn backend(&self) -> String {
        text(unsafe { (self.api.model_backend)((self.api.get_model)(self.session)) })
    }

    fn segment(&self, i: c_int) -> Segment {
        unsafe {
            let mut s: Segment = std::mem::zeroed();
            (self.api.segment_init)(&mut s);
            (self.api.get_segment)(self.session, i, &mut s);
            s
        }
    }

    fn word(&self, i: c_int) -> Word {
        unsafe {
            let mut w: Word = std::mem::zeroed();
            (self.api.word_init)(&mut w);
            (self.api.get_word)(self.session, i, &mut w);
            w
        }
    }
}

fn seg(t0_ms: i64, t1_ms: i64, text: String) -> Seg {
    Seg { start: r2(t0_ms as f64 / 1000.0), end: r2(t1_ms as f64 / 1000.0), text, conf: 0.0 }
}

pub fn transcribe(models: &Path, id: &str, flac: &Path, lang: Option<&str>, log: &(dyn Fn(&str) + Sync)) -> Result<Output> {
    let code = code(lang);
    if !knows(lang) {
        bail!("Cohere Transcribe doesn't know \"{}\". It knows: {}", code.unwrap_or_default(), LANGS.join(", "));
    }
    let file = model_file(models, id);
    if !file.exists() {
        bail!("{} is missing", file.display());
    }
    let file = CString::new(file.to_string_lossy().as_bytes())?;
    let c_lang = code.map(CString::new).transpose()?;
    let pcm = crate::media::pcm(flac)?;

    let mut slot = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        *slot = Some(Engine::start()?);
    }
    let e = slot.as_mut().unwrap();
    let mut st = OK;
    if e.session.is_null() {
        st = e.open(&file, BACKEND_AUTO);
        if st == OK {
            log(&format!("{id} loaded on {}", e.backend()));
        }
    }
    if st == OK {
        st = e.run(&pcm, c_lang.as_deref());
    }
    if st == ERR_OOM || st == ERR_BACKEND {
        // usually another program (After Effects, Resolve) has filled the graphics card's memory
        log(&format!("the graphics card could not run {id} ({}); using the CPU, which is slower", e.status(st)));
        st = e.open(&file, BACKEND_CPU);
        if st == OK {
            st = e.run(&pcm, c_lang.as_deref());
        }
    }
    match st {
        OK => {}
        ERR_TRUNCATED | ERR_REPETITION => log(&format!("warning: part of the transcript is cut short ({})", e.status(st))),
        _ => bail!("{id}: {}", e.status(st)),
    }

    // One engine segment is a piece of up to 35 s. Its words are regrouped into sentences; the piece itself is kept
    // when it has no word times, and for Chinese and Japanese, where a "word" is a token and spaces would be wrong.
    let spaceless = matches!(code, Some("zh" | "ja"));
    let (mut words, mut segments, mut grouped) = (Vec::new(), Vec::new(), 0);
    for i in 0..unsafe { (e.api.n_segments)(e.session) } {
        let s = e.segment(i);
        let before = words.len();
        for w in (s.first_word..s.first_word + s.n_words).map(|i| e.word(i)) {
            words.push(seg(w.t0_ms, w.t1_ms, text(w.text)));
        }
        let piece = seg(s.t0_ms, s.t1_ms, text(s.text));
        if piece.text.is_empty() || (s.n_words > 0 && !spaceless) {
            continue;
        }
        if s.n_words == 0 {
            log(&format!("warning: no word times from {:.0} to {:.0} s; captions will miss that part", piece.start, piece.end));
        }
        segments.extend(segments_from_words(&words[grouped..before]));
        segments.push(piece);
        grouped = words.len();
    }
    segments.extend(segments_from_words(&words[grouped..]));
    Ok(Output { model: id.into(), lang: lang.map(String::from), segments, words })
}

/// Frees the model and the graphics card before the process ends.
pub fn close() {
    LOADED.lock().unwrap_or_else(|e| e.into_inner()).take();
}
