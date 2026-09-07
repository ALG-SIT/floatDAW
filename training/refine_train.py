"""Command-line entrypoint for refine model training and ONNX export."""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

import numpy as np

if __package__ in (None, ""):
    sys.path.append(str(Path(__file__).resolve().parents[1]))
    from training.refine_data import load_jsonl
    from training.refine_model import export_onnx, train_linear_regression
    from training.evaluation import grouped_holdout, mae_and_baseline, require_nonzero_targets
else:
    from .refine_data import load_jsonl
    from .refine_model import export_onnx, train_linear_regression
    from .evaluation import grouped_holdout, mae_and_baseline, require_nonzero_targets


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input-jsonl", required=True, type=Path)
    parser.add_argument("--output-onnx", required=True, type=Path)
    parser.add_argument("--seed", default=36, type=int)
    parser.add_argument("--ridge", default=1.0e-4, type=float)
    args = parser.parse_args()

    np.random.seed(args.seed)
    dataset = load_jsonl(args.input_jsonl)
    require_nonzero_targets(dataset.targets)
    train_rows, holdout_rows = grouped_holdout(dataset.seeds)
    model = train_linear_regression(
        dataset.features[train_rows], dataset.targets[train_rows], ridge=args.ridge
    )
    export_onnx(model, args.output_onnx)
    mae, baseline_mae = mae_and_baseline(
        model,
        dataset.targets[train_rows],
        dataset.features[holdout_rows],
        dataset.targets[holdout_rows],
    )
    print(f"rows={dataset.features.shape[0]}")
    print(f"features={dataset.features.shape[1]} targets={dataset.targets.shape[1]}")
    print(f"train_rows={int(train_rows.sum())} holdout_rows={int(holdout_rows.sum())}")
    print("holdout_mae=" + ",".join(f"{value:.6f}" for value in mae.tolist()))
    print("baseline_mae=" + ",".join(f"{value:.6f}" for value in baseline_mae.tolist()))
    print(f"onnx={args.output_onnx}")


if __name__ == "__main__":
    main()
