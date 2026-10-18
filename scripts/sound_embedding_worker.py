"""Offline, one-request worker for Google EmbeddingGemma 2 audio/text vectors.

This file is embedded into the desktop binary. Keep stdout reserved for one
JSON response; diagnostics are returned as structured errors.
"""

from __future__ import annotations

import json
import os
import re
import sys

MODEL_ID = "google/embeddinggemma-2"
DEFAULT_REVISION = "914f7f89142e33e77833254d9c9b90c3cef7303b"
DIMENSIONS = 768
SPACE_PROFILE = "float-sound-search-v1"
MAX_TEXT_CHARS = 4096
MAX_AUDIO_SECONDS = 60
MAX_SOURCE_SAMPLES = 8_000_000
TARGET_AUDIO_RMS = 0.1
MAX_AUDIO_GAIN = 10 ** (24 / 20)
MAX_AUDIO_PEAK = 0.98
MAX_AUDIO_BATCH = 4


class WorkerError(Exception):
    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code


def _offline_env() -> None:
    os.environ["HF_HUB_OFFLINE"] = "1"
    os.environ["TRANSFORMERS_OFFLINE"] = "1"
    os.environ["HF_HUB_DISABLE_TELEMETRY"] = "1"


def _load_model():
    _offline_env()
    try:
        import torch
        from sentence_transformers import SentenceTransformer
    except Exception as exc:
        raise WorkerError("not_available", f"embedding dependencies unavailable: {type(exc).__name__}") from exc

    model_id = os.environ.get("FLOAT_EMBEDDINGGEMMA_MODEL", MODEL_ID)
    revision = os.environ.get("FLOAT_EMBEDDINGGEMMA_REVISION", DEFAULT_REVISION)
    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        raise WorkerError("invalid_input", "model revision must be an immutable 40-character commit")
    try:
        model = SentenceTransformer(
            model_id,
            revision=revision,
            device="mps" if torch.backends.mps.is_available() else "cpu",
            config_kwargs={"vision_config": None, "local_files_only": True},
            model_kwargs={"dtype": torch.float32, "local_files_only": True},
            processor_kwargs={"local_files_only": True},
        )
    except Exception as exc:
        # Do not echo third-party exception strings: they can contain local paths
        # or credentials. Offline/local-cache failures are a capability degrade.
        raise WorkerError("not_available", f"local model unavailable: {type(exc).__name__}") from exc
    resolved = getattr(model, "_model_card_vars", {}).get("revision") or revision
    return model, model_id, str(resolved)


def _audio(path: str):
    try:
        import numpy as np
        import soundfile as sf
        import soxr
    except Exception as exc:
        raise WorkerError("not_available", f"audio dependencies unavailable: {type(exc).__name__}") from exc
    if not path:
        raise WorkerError("invalid_input", "audio path is empty")
    try:
        info = sf.info(path)
    except Exception as exc:
        raise WorkerError("invalid_input", f"audio file cannot be inspected: {type(exc).__name__}") from exc
    if info.frames <= 0 or info.samplerate <= 0 or info.channels <= 0:
        raise WorkerError("invalid_input", "audio file has no decodable samples")
    if (
        info.frames / info.samplerate > MAX_AUDIO_SECONDS
        or info.channels > 8
        or info.frames * info.channels > MAX_SOURCE_SAMPLES
    ):
        raise WorkerError("invalid_input", "audio exceeds supported duration or channel count")
    try:
        samples, rate = sf.read(path, dtype="float32", always_2d=True)
    except Exception as exc:
        raise WorkerError("invalid_input", f"audio file cannot be decoded: {type(exc).__name__}") from exc
    if not np.isfinite(samples).all():
        raise WorkerError("invalid_input", "audio contains non-finite samples")
    channels = samples.astype(np.float64, copy=False)
    channel_rms = np.sqrt(np.mean(np.square(channels), axis=0))
    loudest_channel = int(np.argmax(channel_rms))
    mono = samples.mean(axis=1, dtype=np.float32)
    mono_rms = float(np.sqrt(np.mean(np.square(mono.astype(np.float64)))))
    if mono_rms < float(channel_rms[loudest_channel]) * 0.1:
        # A polarity-inverted stereo pair can cancel to silence in a mono sum.
        mono = samples[:, loudest_channel].copy()
    if rate != 16000:
        mono = soxr.resample(mono, rate, 16000, quality="HQ").astype(np.float32, copy=False)
    if mono.size == 0 or not np.isfinite(mono).all():
        raise WorkerError("invalid_input", "audio preprocessing produced invalid samples")
    mono64 = mono.astype(np.float64, copy=False)
    rms = float(np.sqrt(np.mean(np.square(mono64))))
    peak = float(np.max(np.abs(mono64)))
    if not np.isfinite(rms) or rms <= 1e-10 or not np.isfinite(peak) or peak <= 0:
        raise WorkerError("invalid_input", "audio is silent after preprocessing")
    gain = min(TARGET_AUDIO_RMS / rms, MAX_AUDIO_GAIN, MAX_AUDIO_PEAK / peak)
    mono = (mono * np.float32(gain)).astype(np.float32, copy=False)
    return np.ascontiguousarray(mono, dtype=np.float32)


def handle(request: dict) -> dict:
    try:
        import numpy as np
    except Exception as exc:
        raise WorkerError("not_available", f"NumPy unavailable: {type(exc).__name__}") from exc

    operation = request.get("operation")
    if operation not in ("embed_audio", "embed_audio_batch", "embed_text"):
        raise WorkerError("invalid_input", "unsupported operation")
    audio_input = operation in ("embed_audio", "embed_audio_batch")
    prompt = None
    if operation == "embed_audio_batch":
        paths = request.get("paths")
        if not isinstance(paths, list) or not paths or len(paths) > MAX_AUDIO_BATCH:
            raise WorkerError("invalid_input", "audio batch must contain 1 to 4 paths")
        payload = [{"audio": {"array": _audio(path), "sampling_rate": 16000}} for path in paths]
    elif audio_input:
        payload = {"audio": {"array": _audio(request.get("path", "")), "sampling_rate": 16000}}
        preprocessing = (
            "soundfile-f32; arithmetic-mean-mono-with-phase-cancel-fallback-to-max-energy-channel; "
            "soxr-HQ-16000Hz; rms=-20dBFS; max-gain=24dB; peak<=0.98; Gemma-audio"
        )
    else:
        text = request.get("text")
        if not isinstance(text, str) or not text.strip() or len(text) > MAX_TEXT_CHARS:
            raise WorkerError("invalid_input", "text must contain 1 to 4096 characters")
        payload = text.strip()
        prompt = "Retrieval-query"
        preprocessing = None

    model, model_id, revision = _load_model()
    try:
        kwargs = {"convert_to_numpy": True, "normalize_embeddings": False, "show_progress_bar": False}
        if prompt:
            kwargs["prompt_name"] = prompt
        if operation == "embed_audio_batch":
            # Bound MPS and CPU working memory when the indexer supplies long clips.
            kwargs["batch_size"] = min(2, len(payload))
            raw_vectors = np.asarray(model.encode(payload, **kwargs), dtype=np.float32)
            if raw_vectors.shape != (len(payload), DIMENSIONS):
                raise WorkerError("invalid_model_output", "model returned invalid batch vectors")
            vectors = []
            for raw_vector in raw_vectors:
                norm = float(np.linalg.norm(raw_vector))
                if not np.isfinite(raw_vector).all() or not np.isfinite(norm) or norm <= 1e-12:
                    raise WorkerError("invalid_model_output", "model returned an invalid embedding vector")
                vectors.append((raw_vector / norm).tolist())
            return {"ok": True, "embeddings": [
                {"space_profile": SPACE_PROFILE, "vector": vector, "model_id": model_id,
                 "revision": revision, "dimensions": DIMENSIONS, "normalization": "l2",
                 "prompt": None, "preprocessing": "soundfile-f32; arithmetic-mean-mono-with-phase-cancel-fallback-to-max-energy-channel; soxr-HQ-16000Hz; rms=-20dBFS; max-gain=24dB; peak<=0.98; Gemma-audio"}
                for vector in vectors
            ]}
        vector = np.asarray(model.encode(payload, **kwargs), dtype=np.float32).reshape(-1)
    except WorkerError:
        raise
    except Exception as exc:
        raise WorkerError("inference_failed", f"embedding inference failed: {type(exc).__name__}") from exc
    if vector.shape != (DIMENSIONS,) or not np.isfinite(vector).all():
        raise WorkerError("invalid_model_output", "model returned an invalid embedding vector")
    norm = float(np.linalg.norm(vector))
    if not np.isfinite(norm) or norm <= 1e-12:
        raise WorkerError("invalid_model_output", "model returned a zero or invalid embedding vector")
    vector = vector / norm
    return {
        "ok": True,
        "embedding": {
            "space_profile": SPACE_PROFILE,
            "vector": vector.tolist(),
            "model_id": model_id,
            "revision": revision,
            "dimensions": DIMENSIONS,
            "normalization": "l2",
            "prompt": prompt,
            "preprocessing": preprocessing,
        },
    }


def main() -> int:
    try:
        raw = sys.stdin.buffer.readline(64 * 1024 + 1)
        if len(raw) > 64 * 1024:
            raise WorkerError("invalid_input", "request exceeds size limit")
        request = json.loads(raw)
        if not isinstance(request, dict):
            raise WorkerError("invalid_input", "request must be a JSON object")
        response = handle(request)
    except WorkerError as exc:
        response = {"ok": False, "error": {"code": exc.code, "message": str(exc)}}
    except Exception as exc:
        response = {"ok": False, "error": {"code": "inference_failed", "message": f"worker failed: {type(exc).__name__}"}}
    sys.stdout.write(json.dumps(response, separators=(",", ":"), allow_nan=False) + "\n")
    sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
