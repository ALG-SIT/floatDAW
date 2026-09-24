"""JSONL loading and feature/target extraction for TrainingExample (refine model)."""

from __future__ import annotations

import json
import math
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Iterable

import numpy as np

from .refine_contract import FEATURE_NAMES, TARGET_NAMES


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
    return examples_to_dataset(rows)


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


def examples_to_dataset(rows: Iterable[dict[str, Any]]) -> Dataset:
    feature_rows: list[list[float]] = []
    target_rows: list[list[float]] = []
    seeds: list[int] = []
    group_ids: dict[tuple[str, str], int] = {}
    for index, example in enumerate(rows):
        feature_rows.append(extract_features(example))
        target_rows.append(extract_targets(example))
        key = holdout_group_key(example, index)
        seeds.append(group_ids.setdefault(key, len(group_ids)))
    features = np.asarray(feature_rows, dtype=np.float32)
    targets = np.asarray(target_rows, dtype=np.float32)
    if features.ndim != 2 or features.shape[1] != len(FEATURE_NAMES):
        raise ValueError(f"internal feature shape mismatch: expected {len(FEATURE_NAMES)}, got {features.shape[1] if features.ndim == 2 else 'ndim != 2'}")
    if targets.ndim != 2 or targets.shape[1] != len(TARGET_NAMES):
        raise ValueError(f"internal target shape mismatch: expected {len(TARGET_NAMES)}, got {targets.shape[1] if targets.ndim == 2 else 'ndim != 2'}")
    if not np.isfinite(features).all():
        raise ValueError("features contain non-finite values")
    if not np.isfinite(targets).all():
        raise ValueError("targets contain non-finite values")
    return Dataset(features=features, targets=targets, seeds=seeds)


def holdout_group_key(example: dict[str, Any], index: int) -> tuple[str, str]:
    """Return the independence group used by `grouped_holdout`.

    Real refinement trajectories are chains: every draft refined under one creative
    intent (or, without one, one AI session) shares the same audio and user. Giving each
    row its own group let one chain land on both sides of the split and leak into the
    holdout. Synthetic and real keys live in separate namespaces so a synthetic seed can
    never merge with an unrelated real row.
    """
    provenance = _object(example.get("provenance"))
    if provenance.get("source") == "synthetic_a" and provenance.get("seed") is not None:
        return ("synthetic_a", str(provenance["seed"]))
    for field in ("intent_ref", "session_id", "draft_id"):
        value = provenance.get(field)
        if value not in (None, ""):
            return (f"real:{field}", str(value))
    return ("row", str(index))


def extract_features(example: dict[str, Any]) -> list[float]:
    # Extract audio features (18 dimensions)
    # SyntheticA has input_signal_info, RealTrajectoryB does not; both fall back to it
    # only when the measured analysis lacks a value.
    provenance = _object(example.get("provenance"))
    signal = _object(provenance.get("input_signal_info"))

    analysis = _object(example.get("input_features"))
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
    audio_feats = [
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

    # Extract routing features (3 dimensions)
    # replace, extend, adjust
    routing = provenance.get("routing")
    routing_replace = 0.0
    routing_extend = 0.0
    routing_adjust = 0.0
    if routing == "replace":
        routing_replace = 1.0
    elif routing == "extend":
        routing_extend = 1.0
    elif routing == "adjust":
        routing_adjust = 1.0

    # Extract preference direction (1 dimension)
    preference = example.get("preference_label")
    # preference is preference_label in TrainingExample (Option<PreferenceAction>)
    # PreferenceAction: adopted, rejected, refined, abandoned
    # refined can be Refined(routing) or refined object
    pref_val = 0.0
    if preference is not None:
        if isinstance(preference, str):
            pref_kind = preference
        elif isinstance(preference, dict):
            pref_kind = next(iter(preference.keys())) if preference else ""
        else:
            pref_kind = ""

        if pref_kind == "adopted":
            pref_val = 1.0
        elif pref_kind == "rejected":
            pref_val = -1.0
        elif pref_kind == "refined":
            pref_val = 0.5
        elif pref_kind == "abandoned":
            pref_val = -0.5

    return audio_feats + [routing_replace, routing_extend, routing_adjust, pref_val]


def extract_targets(example: dict[str, Any]) -> list[float]:
    values = {name: 0.0 for name in TARGET_NAMES}
    batch = _object(example.get("command_batch"))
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
