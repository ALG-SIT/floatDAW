"""JSONL loading and feature/target extraction for datafactory SynthesisPair."""

from __future__ import annotations

import json
import math
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Iterable

import numpy as np

from .contract import FEATURE_NAMES, TARGET_NAMES


@dataclass(frozen=True)
class Dataset:
    features: np.ndarray
    targets: np.ndarray
    seeds: list[int]


# The Rust inference path (`float-tools` `extract_model_features`) has no synthetic
# generator and always sends 0.0 for `generator_frequency_hz`. Training on the
# generator frequency parsed from synthetic rows made the model lean on a feature
# that is constant at serving time, shifting every served prediction.
SERVING_GENERATOR_FREQUENCY_HZ = 0.0


def load_jsonl(path: Path) -> Dataset:
    rows = list(iter_jsonl(path))
    if not rows:
        raise ValueError(f"{path} does not contain any JSONL rows")
    return pairs_to_dataset(rows)


def iter_jsonl(path: Path) -> Iterable[dict[str, Any]]:
    with path.open("r", encoding="utf-8") as handle:
        for line_number, line in enumerate(handle, start=1):
            stripped = line.strip()
            if not stripped:
                continue
            try:
                row = json.loads(stripped)
            except json.JSONDecodeError as error:
                raise ValueError(f"{path}:{line_number}: invalid JSON") from error
            if not isinstance(row, dict):
                raise ValueError(f"{path}:{line_number}: expected object row")
            yield row


def pairs_to_dataset(rows: Iterable[dict[str, Any]]) -> Dataset:
    feature_rows: list[list[float]] = []
    target_rows: list[list[float]] = []
    seeds: list[int] = []
    for index, pair in enumerate(rows):
        feature_rows.append(extract_features(pair))
        target_rows.append(extract_targets(pair))
        seeds.append(int(pair.get("seed", index)))
    features = np.asarray(feature_rows, dtype=np.float32)
    targets = np.asarray(target_rows, dtype=np.float32)
    if features.ndim != 2 or features.shape[1] != len(FEATURE_NAMES):
        raise ValueError("internal feature shape mismatch")
    if targets.ndim != 2 or targets.shape[1] != len(TARGET_NAMES):
        raise ValueError("internal target shape mismatch")
    if not np.isfinite(features).all():
        raise ValueError("features contain non-finite values")
    if not np.isfinite(targets).all():
        raise ValueError("targets contain non-finite values")
    return Dataset(features=features, targets=targets, seeds=seeds)


def extract_features(pair: dict[str, Any]) -> list[float]:
    signal = _object(pair.get("input_signal_info"))
    analysis = _object(pair.get("analysis_before"))
    loudness = _object(analysis.get("loudness"))
    spectrum = _object(analysis.get("spectrum"))
    bands = _object(spectrum.get("bands"))
    diagnostics = _object(analysis.get("diagnostics"))

    integrated_lufs = _finite_or_default(loudness.get("integrated_lufs"), -120.0)
    max_short_term_lufs = _finite_or_default(loudness.get("max_short_term_lufs"), integrated_lufs)

    # Mirror float-tools `extract_model_features`: serving only has the measured
    # analysis, so the "input" rate/length come from it and there is no generator.
    sample_rate = _finite_or_default(analysis.get("sample_rate"), signal.get("sample_rate", 0.0))
    frames = _finite_or_default(analysis.get("frames"), signal.get("length_samples", 0.0))
    return [
        sample_rate,
        frames,
        SERVING_GENERATOR_FREQUENCY_HZ,
        sample_rate,
        _finite_or_default(analysis.get("channels"), 0.0),
        frames,
        integrated_lufs,
        max_short_term_lufs,
        _finite_or_default(loudness.get("true_peak_dbtp"), -120.0),
        _finite_or_default(bands.get("low_db"), -120.0),
        _finite_or_default(bands.get("low_mid_db"), -120.0),
        _finite_or_default(bands.get("mid_db"), -120.0),
        _finite_or_default(bands.get("high_mid_db"), -120.0),
        _finite_or_default(bands.get("high_db"), -120.0),
        _finite_or_default(spectrum.get("centroid_hz"), 0.0),
        _finite_or_default(spectrum.get("crest_factor_db"), 0.0),
        float(len(diagnostics.get("silence", []) or [])),
        float(len(diagnostics.get("clipping", []) or [])),
    ]


def extract_targets(pair: dict[str, Any]) -> list[float]:
    values = {name: 0.0 for name in TARGET_NAMES}
    batch = _object(pair.get("command_batch"))
    for command in batch.get("commands", []) or []:
        variant, payload = _command_variant(command)
        if variant == "SetClipGain":
            values["clip_gain_db"] = _finite_or_default(_object(payload).get("gain"), 0.0)
        elif variant == "SetTrackParam":
            track_param, param_payload = _track_param_variant(_object(payload).get("value"))
            if track_param == "Volume":
                values["track_volume_db"] = _finite_or_default(param_payload, 0.0)
            elif track_param == "Pan":
                values["track_pan"] = _finite_or_default(param_payload, 0.0)
        elif variant == "SetEffectParam":
            payload_obj = _object(payload)
            param_id = str(payload_obj.get("param_id", ""))
            if param_id == "low_gain_db":
                values["eq_low_gain_db"] = _finite_or_default(payload_obj.get("value"), 0.0)
            elif param_id == "mid_gain_db":
                values["eq_mid_gain_db"] = _finite_or_default(payload_obj.get("value"), 0.0)
    return [values[name] for name in TARGET_NAMES]


def _command_variant(command: Any) -> tuple[str, Any]:
    if isinstance(command, dict):
        if len(command) == 1:
            key = next(iter(command))
            if isinstance(key, str) and key[:1].isupper():
                return key, command[key]
        tag = command.get("type") or command.get("kind")
        if isinstance(tag, str):
            return _pascal_case(tag), command.get("payload", command)
    raise ValueError("command must use the Rust kind/payload or supported external-tag schema")


def _track_param_variant(value: Any) -> tuple[str, Any]:
    if isinstance(value, dict):
        if len(value) == 1:
            key = next(iter(value))
            return str(key), value[key]
        tag = value.get("type") or value.get("kind")
        if isinstance(tag, str):
            return _pascal_case(tag), value.get("value")
    return "", value


def _object(value: Any) -> dict[str, Any]:
    return value if isinstance(value, dict) else {}


def _finite_or_default(value: Any, default: Any) -> float:
    try:
        number = float(value)
    except (TypeError, ValueError):
        try:
            number = float(default)
        except (TypeError, ValueError):
            number = 0.0
    return number if math.isfinite(number) else float(default)


def _pascal_case(value: str) -> str:
    return "".join(part.capitalize() for part in value.replace("-", "_").split("_"))
