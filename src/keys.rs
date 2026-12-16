//! API key store: <models>\keys\keys.json (names, order, last 4 characters) and one DPAPI blob per key
//! (<id>.key), encrypted for the current Windows user. A key is only decrypted when a request needs it.
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// (id, display name, has a key check)
pub const PROVIDERS: &[(&str, &str)] = &[
    ("deepgram", "Deepgram"),
    ("gemini", "Gemini"),
    ("elevenlabs", "ElevenLabs"),
    ("openai", "OpenAI"),
    ("assemblyai", "AssemblyAI"),
    ("azure", "Azure Speech"),
];

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub provider: String,
    pub label: String,
    /// last 4 characters, for telling keys apart
    pub hint: String,
    pub added: u64,
}

pub struct Store {
    dir: PathBuf,
    pub entries: Vec<Entry>,
}

impl Store {
    pub fn open(models: &Path) -> Result<Store> {
        let dir = models.join("keys");
        let index = dir.join("keys.json");
        let entries = match std::fs::read_to_string(&index) {
            Ok(s) => serde_json::from_str(&s).context("keys\\keys.json is damaged")?,
            Err(_) => Vec::new(),
        };
        Ok(Store { dir, entries })
    }

    fn save_index(&self) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.dir.join("keys.json"), serde_json::to_string_pretty(&self.entries)?)?;
        Ok(())
    }

    pub fn add(&mut self, provider: &str, label: &str, secret: &str) -> Result<Entry> {
        let secret = secret.trim();
        if secret.len() < 8 {
            bail!("that key is too short");
        }
        if self.entries.iter().any(|e| e.provider == provider && self.secret(&e.id).ok().as_deref() == Some(secret)) {
            bail!("this key is already saved");
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        let id = format!("{provider}-{now}");
        let blob = protect(secret.as_bytes())?;
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.dir.join(format!("{id}.key")), blob)?;
        let n = self.of(provider).len() + 1;
        let label = if label.trim().is_empty() { format!("{} {n}", display(provider)) } else { label.trim().to_string() };
        let hint: String = secret.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        let e = Entry { id, provider: provider.into(), label, hint, added: now / 1000 };
        self.entries.push(e.clone());
        self.save_index()?;
        Ok(e)
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        let _ = std::fs::remove_file(self.dir.join(format!("{id}.key")));
        self.entries.retain(|e| e.id != id);
        self.save_index()
    }

    /// Moves a key one place earlier among its provider's keys (earlier keys are tried first).
    pub fn move_up(&mut self, id: &str) -> Result<()> {
        let Some(i) = self.entries.iter().position(|e| e.id == id) else { return Ok(()) };
        let p = self.entries[i].provider.clone();
        if let Some(j) = (0..i).rev().find(|&j| self.entries[j].provider == p) {
            self.entries.swap(i, j);
            self.save_index()?;
        }
        Ok(())
    }

    pub fn secret(&self, id: &str) -> Result<String> {
        let blob = std::fs::read(self.dir.join(format!("{id}.key"))).with_context(|| format!("key file for {id} is missing"))?;
        let raw = unprotect(&blob).context("this key can't be decrypted on this Windows account; remove it and add it again")?;
        Ok(String::from_utf8(raw)?.trim().to_string())
    }

    /// Keys for a provider, in the order they are tried.
    pub fn of(&self, provider: &str) -> Vec<&Entry> {
        self.entries.iter().filter(|e| e.provider == provider).collect()
    }
}

pub fn display(provider: &str) -> String {
    PROVIDERS.iter().find(|p| p.0 == provider).map(|p| p.1.to_string()).unwrap_or_else(|| provider.to_string())
}

/// Checks a key with a free request. Ok(None) = accepted, Ok(Some(note)) = could not check, Err = rejected.
pub fn check(provider: &str, key: &str) -> std::result::Result<Option<String>, String> {
    let agent = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(20)).build();
    let req = match provider {
        "deepgram" => agent.get("https://api.deepgram.com/v1/projects").set("Authorization", &format!("Token {key}")),
        "gemini" => agent.get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=1").set("x-goog-api-key", key),
        "elevenlabs" => agent.get("https://api.elevenlabs.io/v1/user").set("xi-api-key", key),
        "openai" => agent.get("https://api.openai.com/v1/models").set("Authorization", &format!("Bearer {key}")),
        "assemblyai" => agent.get("https://api.assemblyai.com/v2/transcript?limit=1").set("Authorization", key),
        _ => return Ok(Some("saved without a check".into())),
    };
    match req.call() {
        Ok(_) => Ok(None),
        Err(ureq::Error::Status(code, _)) if code == 401 || (provider == "gemini" && (code == 400 || code == 403)) => {
            Err(format!("{} did not accept this key ({code})", display(provider)))
        }
        Err(ureq::Error::Status(code, _)) => Ok(Some(format!("saved; check returned {code}"))),
        Err(_) => Ok(Some("saved; no network for the check".into())),
    }
}

/// Copies keys saved by Auto Transcript Pro (same DPAPI scheme, same Windows user). Returns how many were added.
pub fn import_autotranscript(store: &mut Store) -> Result<Vec<String>> {
    let base = PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default()).join("PushOn");
    let mut added = Vec::new();
    for dir in ["AutoTranscriptPro", "BanglaCaptions"] {
        for (file, provider) in [("deepgram.key", "deepgram"), ("gemini.key", "gemini"), ("azure.key", "azure")] {
            let p = base.join(dir).join(file);
            let Ok(blob) = std::fs::read(&p) else { continue };
            let Ok(raw) = unprotect(&blob) else { continue };
            let secret = String::from_utf8_lossy(&raw).trim().to_string();
            match store.add(provider, &format!("{} (Auto Transcript Pro)", display(provider)), &secret) {
                Ok(e) => added.push(format!("{} ...{}", e.label, e.hint)),
                Err(e) if e.to_string().contains("already saved") => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(added)
}

// ---- DPAPI ----
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

fn protect(data: &[u8]) -> Result<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        if CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) == 0 {
            bail!("Windows could not encrypt the key");
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Ok(v)
    }
}

fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        if CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) == 0 {
            bail!("Windows could not decrypt the key");
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Ok(v)
    }
}
