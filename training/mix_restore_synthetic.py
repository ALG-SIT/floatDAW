"""Deterministic contract-shaped synthetic MixRestorePair JSONL generator."""

from __future__ import annotations

import json
from pathlib import Path

import numpy as np

from .mix_restore_contract import CONTRACT, SCHEMA_VERSION

CLASSES = ("bass", "kick", "snare", "hats", "pad", "lead", "pluck")


def write_synthetic_jsonl(path: str | Path, sources: int = 100, seed: int = 0):
    rng = np.random.default_rng(seed)
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as f:
        for source_seed in range(sources):
            cls = CLASSES[source_seed % len(CLASSES)]
            base = rng.normal(0, 4, 14)
            base[0] = -18 + rng.normal(0, 2)
            base[1] = -3 + rng.normal(0, 1)
            for variant in range(4):
                vol, pan, low, mid = (
                    rng.uniform(-6, 6),
                    rng.uniform(-0.7, 0.7),
                    rng.uniform(-4, 4),
                    rng.uniform(-4, 4),
                )
                if variant == 0 and rng.random() < 0.1:
                    vol = pan = low = mid = 0.0
                x = base.copy()
                x[0] += vol
                x[4] += low
                x[3] += low * 0.8
                x[6] += mid * 0.8
                x[7] += mid * 0.5
                x[8] += mid * 0.25
                x[11] += pan * 12
                x[13] += abs(pan) * 8
                x += rng.normal(0, 0.015, 14)
                row = {
                    "schema_version": SCHEMA_VERSION,
                    "contract": CONTRACT,
                    "source_seed": source_seed,
                    "variant": variant,
                    "source": {
                        "class": cls,
                        "reference_lufs": -18.0,
                        "sample_rate": 48000,
                        "length_samples": 192000,
                    },
                    "perturbation": {
                        "track_volume_db": vol,
                        "track_pan": pan,
                        "eq_low_gain_db": low,
                        "eq_mid_gain_db": mid,
                    },
                    "features": x.tolist(),
                    "target": [-vol, -pan, -low, -mid],
                }
                f.write(json.dumps(row, allow_nan=False, separators=(",", ":")) + "\n")
    return path
