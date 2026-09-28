"""Group-aware splitting and per-output restoration metrics."""

from __future__ import annotations

import numpy as np


def grouped_split(groups, holdout_fraction: float = 0.2, seed: int = 0):
    groups = np.asarray(groups)
    unique = np.unique(groups)
    if len(unique) < 2 or not 0 < holdout_fraction < 1:
        raise ValueError("need at least two groups and holdout_fraction in (0, 1)")
    count = min(len(unique) - 1, max(1, int(round(len(unique) * holdout_fraction))))
    rng = np.random.default_rng(seed)
    held = set(rng.permutation(unique).tolist()[:count])
    holdout = np.asarray([g in held for g in groups], dtype=bool)
    train = ~holdout
    if not train.any() or not holdout.any():
        raise ValueError("grouped split produced empty partition")
    return train, holdout


def evaluate(pred, y, train_y, classes=None):
    pred, y, train_y = map(lambda a: np.asarray(a, dtype=np.float64), (pred, y, train_y))
    baseline = np.mean(train_y, axis=0)

    def metrics(mask, per_output=False):
        mae, base = [], []
        for column in range(y.shape[1]):
            selected = mask[:, column] if per_output else mask
            if not np.any(selected):
                mae.append(None)
                base.append(None)
                continue
            mae.append(float(np.mean(np.abs(pred[selected, column] - y[selected, column]))))
            base.append(float(np.mean(np.abs(baseline[column] - y[selected, column]))))
        ratio = [
            m / b if m is not None and b is not None and b > 0 else None for m, b in zip(mae, base)
        ]
        return {"mae": mae, "baseline_mae": base, "ratio": ratio}

    result = {
        "outputs": metrics(np.ones(len(y), dtype=bool)),
        "nonzero_targets": metrics(np.abs(y) > 1e-12, per_output=True),
    }
    if classes is not None:
        classes = np.asarray(classes)
        result["by_class"] = {str(c): metrics(classes == c) for c in np.unique(classes)}
    return result
