"""Small deterministic SynthesisPair-like JSONL generator for smoke tests."""

from __future__ import annotations

import json
import math
import random
from pathlib import Path
from typing import Any


def write_synthetic_jsonl(path: Path, *, rows: int = 128, seed: int = 36) -> None:
    rng = random.Random(seed)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as handle:
        for index in range(rows):
            pair = synthetic_pair(index, rng)
            handle.write(json.dumps(pair, sort_keys=True, separators=(",", ":")) + "\n")


def synthetic_pair(index: int, rng: random.Random) -> dict[str, Any]:
    sample_rate = 48_000
    length_samples = 2_048
    frequency = 220.0 + float(index % 20) * 20.0
    amp = 0.18 + 0.0025 * float(index % 50)
    rms_db = 20.0 * math.log10(max(amp / math.sqrt(2.0), 1.0e-8))
    peak_db = 20.0 * math.log10(max(amp, 1.0e-8))
    centroid = frequency
    clip_gain = (frequency - 410.0) / 25.0
    track_volume = (rms_db + 16.0) * 0.7
    pan = math.sin(index * 0.31) * 0.8
    low_gain = max(-12.0, min(12.0, (260.0 - frequency) / 30.0))
    mid_gain = max(-12.0, min(12.0, (frequency - 500.0) / 35.0))
    commands = [
        {"SetClipGain": {"clip": _uuid(3, index), "gain": clip_gain}},
        {"SetTrackParam": {"track": _uuid(2, index), "value": {"Volume": track_volume}}},
        {"SetTrackParam": {"track": _uuid(2, index), "value": {"Pan": pan}}},
        {
            "SetEffectParam": {
                "instance": _uuid(5, index),
                "param_id": "low_gain_db",
                "value": low_gain,
            }
        },
        {
            "SetEffectParam": {
                "instance": _uuid(5, index),
                "param_id": "mid_gain_db",
                "value": mid_gain,
            }
        },
    ]
    rng.shuffle(commands)
    return {
        "schema_version": 1,
        "seed": index,
        "input_signal_info": {
            "sample_rate": sample_rate,
            "length_samples": length_samples,
            "generator_type": f"sine_{frequency:.1f}hz",
        },
        "command_batch": {
            "label": f"synthetic-batch-{index}",
            "commands": commands,
        },
        "analysis_before": {
            "kind": "Full",
            "sample_rate": sample_rate,
            "channels": 2,
            "frames": length_samples,
            "loudness": {
                "integrated_lufs": rms_db - 3.0,
                "max_short_term_lufs": rms_db - 2.0,
                "true_peak_dbtp": peak_db,
            },
            "spectrum": {
                "bands": {
                    "low_db": rms_db if frequency < 120.0 else rms_db - 25.0,
                    "low_mid_db": rms_db if frequency < 500.0 else rms_db - 18.0,
                    "mid_db": rms_db if frequency < 2_000.0 else rms_db - 18.0,
                    "high_mid_db": rms_db - 28.0,
                    "high_db": rms_db - 36.0,
                },
                "centroid_hz": centroid,
                "crest_factor_db": 3.0103,
            },
            "diagnostics": {"silence": [], "clipping": []},
        },
        "analysis_after": {
            "kind": "Full",
            "sample_rate": sample_rate,
            "channels": 2,
            "frames": length_samples,
            "loudness": {
                "integrated_lufs": rms_db + track_volume + clip_gain - 3.0,
                "max_short_term_lufs": rms_db + track_volume + clip_gain - 2.0,
                "true_peak_dbtp": peak_db + track_volume + clip_gain,
            },
            "spectrum": {
                "bands": {
                    "low_db": rms_db + low_gain,
                    "low_mid_db": rms_db + low_gain * 0.5,
                    "mid_db": rms_db + mid_gain,
                    "high_mid_db": rms_db - 28.0,
                    "high_db": rms_db - 36.0,
                },
                "centroid_hz": centroid + mid_gain * 8.0 - low_gain * 5.0,
                "crest_factor_db": 3.0103,
            },
            "diagnostics": {"silence": [], "clipping": []},
        },
    }


def _uuid(prefix: int, seed: int) -> str:
    return f"00000000-0000-{prefix:04x}-0000-{seed:012x}"

