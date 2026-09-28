"""Strict reader for Rust data-factory MixRestorePair JSONL."""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path

import numpy as np

from .mix_restore_contract import CONTRACT, FEATURE_DIM, SCHEMA_VERSION, TARGET_DIM


@dataclass(frozen=True)
class MixRestoreDataset:
    features: np.ndarray
    targets: np.ndarray
    groups: np.ndarray
    classes: np.ndarray


def load_jsonl(path: str | Path) -> MixRestoreDataset:
    path = Path(path)
    xs: list[list[float]] = []
    ys: list[list[float]] = []
    groups: list[int] = []
    classes: list[str] = []
    with path.open("r", encoding="utf-8") as handle:
        for line_no, line in enumerate(handle, 1):
            if not line.strip():
                continue
            try:
                row = json.loads(line)
                if not isinstance(row, dict):
                    raise ValueError("expected object")
                if row.get("schema_version") != SCHEMA_VERSION:
                    raise ValueError("schema_version mismatch")
                if row.get("contract") != CONTRACT:
                    raise ValueError("contract mismatch")
                x, y = row.get("features"), row.get("target")
                if not isinstance(x, list) or len(x) != FEATURE_DIM:
                    raise ValueError(f"features must contain {FEATURE_DIM} values")
                if not isinstance(y, list) or len(y) != TARGET_DIM:
                    raise ValueError(f"target must contain {TARGET_DIM} values")
                x, y = [float(v) for v in x], [float(v) for v in y]
                if not np.isfinite(x).all() or not np.isfinite(y).all():
                    raise ValueError("features/target contain non-finite values")
                source = row.get("source")
                if not isinstance(source, dict) or not isinstance(row.get("source_seed"), int):
                    raise ValueError("missing source_seed/source object")
                if not isinstance(source.get("class"), str):
                    raise ValueError("missing source.class")
                xs.append(x)
                ys.append(y)
                groups.append(row["source_seed"])
                classes.append(source["class"])
            except (json.JSONDecodeError, TypeError, ValueError, OverflowError) as exc:
                raise ValueError(f"{path}:{line_no}: {exc}") from exc
    if not xs:
        raise ValueError(f"{path}: empty JSONL")
    return MixRestoreDataset(
        np.asarray(xs, dtype=np.float64),
        np.asarray(ys, dtype=np.float64),
        np.asarray(groups, dtype=np.int64),
        np.asarray(classes, dtype=str),
    )
