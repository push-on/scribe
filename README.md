# scribe 2

One command for every transcription engine: WhisperX, local Parakeet/Canary (through `scribe-local.exe`), Cohere Transcribe 2 (offline, through transcribe.cpp), Deepgram and Gemini. Built for video editing, and for Bangla mixed with English in particular: English words come out in English letters (`workshopটা`, `online-এ`), and captions come out ready to use (2 short lines, no punctuation, or a `.caps.json` for HyperFrames).

```powershell
scribe -e whisperx -l bn clip.mp4     # local Bengali with decoder word times
scribe -l bn -s srt,caps clip.mp4     # uploads audio to Deepgram for mixed Bengali and English
scribe clip.mp4                       # offline, Cohere Transcribe 2, 14 languages, word timestamps (-e cohere-nano: smaller, faster)
scribe --accurate -w clip.mp4         # offline, Parakeet (--fast: Canary)
scribe keys                           # paste API keys in a local window (stored encrypted for your Windows account)
```

**Status:** Windows only for now, and Parakeet and Canary need `scribe-local.exe` next to `scribe.exe` (not in this repo yet). Next: running the local models inside scribe, a Mac build, and a one-line install.

| File | What |
|---|---|
| `src/main.rs` | command line, the transcription loop (cloud files 4 at a time), `scribe keys` / `scribe clean` commands |
| `src/engines.rs` | Deepgram (for Bangla: Bangla and English passes at once) and Gemini |
| `src/cohere.rs` | Cohere Transcribe 2 and Nano: loads transcribe.cpp's DLL, graphics card first, CPU when that fails |
| `src/mix.rs` | merges the Bangla and English passes: English words in English letters, Bangla endings kept |
| `src/out.rs` | transcript JSON, captions (`cues`: 2-line breaks chosen over the whole transcript), srt/vtt/caps writers |
| `src/media.rs` | finding media, ffmpeg to 16 kHz mono FLAC |
| `src/keys.rs` | DPAPI key store |
| `src/web.rs` | the key window's local server (127.0.0.1, per-session token) |
| `src/clean.rs` | keeps `<models>\cache` under 2 GB, removes leftover temp folders |
| `ui/` | the key window: React + shadcn/ui, built to one file, `ui/dist/index.html`, which the exe embeds |

## WhisperX on Windows

Use `scribe -e whisperx -l en -s srt,vtt,caps clip.mp4` for English or
`scribe -e whisperx -l bn -s srt,caps clip.mp4` for local Bengali.
Omit `-l` to detect the language. **Bare `-l bn` still selects cloud Deepgram.**
WhisperX runs without scribe-local.exe or cloud credentials. Scribe processes
one file at a time to limit GPU memory and keeps the usual range, cache and
export options. Use `--force` after changing model files.

### One-time setup

Build Scribe as described below. Install FFmpeg and uv, then run this from
the models directory (the parent of the folder containing scribe.exe, or
the directory passed to `--models`). Use `cpu` instead of `cu128` for CPU-only installations.

```powershell
uv venv --python 3.12 whisperx-venv
$python = ".\whisperx-venv\Scripts\python.exe"
uv pip install --python $python --torch-backend cu128 whisperx==3.7.9
& $python -c "from huggingface_hub import snapshot_download; snapshot_download('Systran/faster-whisper-large-v3', local_dir='whisperx-models/large-v3', allow_patterns=['*.json','model.bin'])"
& $python -m nltk.downloader punkt_tab
& $python -c "import whisperx; whisperx.load_align_model('en','cpu',model_dir='whisperx-models')"
scribe --models . --doctor
```

The embedded Python worker uses Faster-Whisper Large V3 with voice activity
detection, then WhisperX forced alignment. Audio stays local. First use of
another supported language may download its alignment weights. After setup,
English and Bengali work offline. A missing required model fails locally.
The JSON `model` field reports the device and timing method. Bengali has no
default WhisperX aligner in this version, so Scribe keeps the decoder's word
times. It does the same if alignment loses words. Check cuts against speech.
This engine does not label speakers or run Deepgram's bilingual merge.

## Build

```powershell
# only after changing ui/: rebuild the page (ui/dist/index.html is committed, so plain cargo builds work without Node)
cd ui; npm ci; npm run build; cd ..

cargo +stable-x86_64-pc-windows-gnu test      # merge rules and caption breaks (the Workshop Ad reference)
cargo +stable-x86_64-pc-windows-gnu build --release
Copy-Item target\release\scribe.exe ..\bin\scribe.exe
```

The Cohere engines need two things that are not in this repo. Without them, plain `scribe` uses Parakeet/Canary:
- `transcribe-cpp\` next to `scribe.exe`: the contents of `transcribe-native-0.6.0-windows-x86_64-cpu-vulkan.tar.gz` from the [transcribe.cpp 0.6.0 release](https://github.com/handy-computer/transcribe.cpp/releases/tag/v0.6.0). `src/cohere.rs` is written for that exact version.
- the models, in the models folder: `cohere-transcribe-2.0\cohere-transcribe-2.0-Q8_0.gguf` ([download](https://huggingface.co/handy-computer/cohere-transcribe-2.0-gguf)) and `cohere-transcribe-2.0-nano\cohere-transcribe-2.0-nano-Q8_0.gguf` ([download](https://huggingface.co/handy-computer/cohere-transcribe-2.0-nano-gguf)).

The release build is tuned for size (`opt-level = "z"`): scribe spends its time waiting on ffmpeg, the network and scribe-local, never on its own code.

`target\` and `ui\node_modules\` are only needed while building; delete them afterwards to save space (about 0.5 GB).

## License

MIT, see `LICENSE`. Models are not part of this repo and keep their own licenses: NVIDIA Parakeet and Canary (CC BY 4.0), Orukeet (CC BY-SA 4.0), Cohere Transcribe 2 (Apache 2.0). transcribe.cpp is MIT. Deepgram and Gemini are used through your own API keys.
