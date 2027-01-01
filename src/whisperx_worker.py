"""Embedded by Scribe. Faster-Whisper decoding plus WhisperX forced alignment."""
import gc
import json
import os
from pathlib import Path
import sys


def timed(text, start, end, limit):
    start = min(limit, max(0, float(start)))
    end = min(limit, max(start, float(end)))
    return dict(text=text.strip(), start=round(start, 3), end=round(end, 3))


def compact(items):
    return "".join("".join(item["text"].split()) for item in items)


def run(root, audio_file, result_file, requested):
    # CTranslate2 loads cuBLAS by name. Use the DLLs from this venv's torch.
    import torch
    os.environ["PATH"] = str(Path(torch.__file__).parent / "lib") + os.pathsep + os.environ["PATH"]
    import whisperx
    from faster_whisper import WhisperModel
    from whisperx.alignment import DEFAULT_ALIGN_MODELS_HF, DEFAULT_ALIGN_MODELS_TORCH

    weights = root / "large-v3"
    if not (weights / "model.bin").is_file():
        raise FileNotFoundError(f"Install Large V3 under {weights} as described in README.md")
    device = "cuda" if torch.cuda.is_available() else "cpu"
    audio = whisperx.load_audio(audio_file)
    duration = len(audio) / 16000
    model = WhisperModel(str(weights), device=device, local_files_only=True,
                         compute_type="float16" if device == "cuda" else "int8")
    stream, info = model.transcribe(audio, language=None if requested == "auto" else requested,
                                    word_timestamps=True, vad_filter=True)
    lang = info.language
    segments, words = [], []
    for s in stream:
        if s.text.strip():
            segments.append(timed(s.text, s.start, s.end, duration))
            words.extend(timed(w.word, w.start, w.end, duration)
                         for w in s.words or [] if w.word.strip())
    del model, stream
    gc.collect()

    timing = "no speech"
    if segments:
        timing = "Whisper word times (no default aligner)"
        if lang in DEFAULT_ALIGN_MODELS_TORCH or lang in DEFAULT_ALIGN_MODELS_HF:
            aligner, metadata = whisperx.load_align_model(lang, device, model_dir=str(root))
            aligned = whisperx.align(segments, aligner, metadata, audio, device)
            candidates = [timed(w["word"], w["start"], w["end"], duration)
                          for w in aligned["word_segments"]
                          if "start" in w and "end" in w and w["word"].strip()]
            # Never drop words (e.g. digits) to make the alignment look complete.
            if compact(candidates) == compact(segments):
                words = candidates
                timing = "WhisperX aligned"
            else:
                timing = "Whisper word times (incomplete alignment)"
    result = dict(model=f"WhisperX large-v3 [{requested}] {device} / {timing}",
                  lang=lang, segments=segments, words=words)
    result_file.write_text(json.dumps(result, allow_nan=False), encoding="utf-8")


if __name__ == "__main__":
    run(Path(sys.argv[1]), sys.argv[2], Path(sys.argv[3]), sys.argv[4])
