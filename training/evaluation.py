"""Deterministic grouped holdout and baseline evaluation for training CLIs."""

from __future__ import annotations

import numpy as np


def grouped_holdout(seeds: list[int]) -> tuple[np.ndarray, np.ndarray]:
    """Split whole seed groups, never individual rows, into train and holdout sets."""
    groups = sorted(set(seeds))
    if len(groups) < 2:
        raise ValueError("training requires at least two independent seed/project groups")
    holdout_count = max(1, len(groups) // 5)
    holdout_groups = set(groups[:: max(1, len(groups) // holdout_count)][:holdout_count])
    holdout = np.asarray([seed in holdout_groups for seed in seeds], dtype=bool)
    train = ~holdout
    if not train.any() or not holdout.any():
        raise ValueError("grouped split produced an empty train or holdout partition")
    return train, holdout


def require_nonzero_targets(targets: np.ndarray) -> None:
    """Reject the broken-contract signature where every extracted teacher value is zero."""
    if not np.any(np.abs(targets) > 1.0e-8):
        raise ValueError("all teacher targets are zero; verify the Rust command JSON contract")


def mae_and_baseline(
    model: object,
    train_targets: np.ndarray,
    holdout_features: np.ndarray,
    holdout_targets: np.ndarray,
) -> tuple[np.ndarray, np.ndarray]:
    """Return holdout MAE and a train-mean baseline MAE."""
    predictions = model.predict(holdout_features)  # type: ignore[attr-defined]
    mae = np.mean(np.abs(predictions - holdout_targets), axis=0)
    baseline = np.mean(train_targets, axis=0, keepdims=True)
    baseline_mae = np.mean(np.abs(baseline - holdout_targets), axis=0)
    return mae, baseline_mae
