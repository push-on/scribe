# scribe 2

One command for every transcription engine on this PC: local Parakeet/Canary (through `scribe-local.exe`), Deepgram and Gemini. The user guide is `SCRIBE.md` in the models folder (`D:\Code\Voice Models`).

| File | What |
|---|---|
| `src/main.rs` | command line, the transcription loop (cloud files 4 at a time), `scribe keys` / `scribe clean` commands |
| `src/engines.rs` | Deepgram (for Bangla: Bangla and English passes at once) and Gemini |
| `src/mix.rs` | merges the Bangla and English passes: English words in English letters, Bangla endings kept |
| `src/out.rs` | transcript JSON, captions (`cues`: 2-line breaks chosen over the whole transcript), srt/vtt/caps writers |
| `src/media.rs` | finding media, ffmpeg to 16 kHz mono FLAC |
| `src/keys.rs` | DPAPI key store |
| `src/web.rs` | the key window's local server (127.0.0.1, per-session token) |
| `src/clean.rs` | keeps `<models>\cache` under 2 GB, removes leftover temp folders |
| `ui/` | the key window: React + shadcn/ui, built to one file, `ui/dist/index.html`, which the exe embeds |

## Build

```powershell
# only after changing ui/: rebuild the page (ui/dist/index.html is committed, so plain cargo builds work without Node)
cd ui; npm ci; npm run build; cd ..

cargo +stable-x86_64-pc-windows-gnu test      # merge rules and caption breaks (the Workshop Ad reference)
cargo +stable-x86_64-pc-windows-gnu build --release
Copy-Item target\release\scribe.exe ..\bin\scribe.exe
```

The release build is tuned for size (`opt-level = "z"`): scribe spends its time waiting on ffmpeg, the network and scribe-local, never on its own code.

`target\` and `ui\node_modules\` are only needed while building; delete them afterwards to save space (about 0.5 GB).
