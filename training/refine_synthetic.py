"""Deterministic TrainingExample-like JSONL generator for refine model smoke tests."""

from __future__ import annotations

import json
import math
import random
from pathlib import Path
from typing import Any


def write_refine_synthetic_jsonl(path: Path, *, rows: int = 128, seed: int = 36) -> None:
    rng = random.Random(seed)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as handle:
        for index in range(rows):
            example = refine_synthetic_example(index, rng)
            handle.write(json.dumps(example, sort_keys=True, separators=(",", ":")) + "\n")


def refine_synthetic_example(index: int, rng: random.Random) -> dict[str, Any]:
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

    # Assign routing and preference randomly
    routings = ["replace", "extend", "adjust"]
    routing = routings[index % 3]

    preferences = ["adopted", "rejected", "refined", "abandoned"]
    preference = preferences[index % 4]

    return {
        "schema_version": 1,
        "input_features": {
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
        "command_batch": {
            "label": f"refine-synthetic-batch-{index}",
            "commands": commands,
        },
        "output_features": {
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
            "delta": {
                "integrated_lufs": track_volume + clip_gain,
                "max_short_term_lufs": track_volume + clip_gain,
                "true_peak_dbtp": track_volume + clip_gain,
                "spectral_centroid_hz": mid_gain * 8.0 - low_gain * 5.0,
                "crest_factor_db": 0.0,
                "low_db": low_gain,
                "low_mid_db": low_gain * 0.5,
                "mid_db": mid_gain,
                "high_mid_db": 0.0,
                "high_db": 0.0,
                "silence_interval_count": 0,
                "clipping_interval_count": 0,
            }
        },
        "provenance": {
            "source": "real_trajectory_b",
            "draft_id": _uuid(1, index),
            "routing": routing,
            "intent_ref": _uuid(4, index),
            "session_id": f"session-{index}",
            "timestamp_ms": 1720000000000 + index * 1000,
        },
        "preference_label": preference
    }


def _uuid(prefix: int, seed: int) -> str:
    return f"00000000-0000-{prefix:04x}-0000-{seed:012x}"
