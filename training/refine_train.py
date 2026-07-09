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
else:
    from .refine_data import load_jsonl
    from .refine_model import export_onnx, train_linear_regression


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input-jsonl", required=True, type=Path)
    parser.add_argument("--output-onnx", required=True, type=Path)
    parser.add_argument("--seed", default=36, type=int)
    parser.add_argument("--ridge", default=1.0e-4, type=float)
    args = parser.parse_args()

    np.random.seed(args.seed)
    dataset = load_jsonl(args.input_jsonl)
    model = train_linear_regression(dataset.features, dataset.targets, ridge=args.ridge)
    export_onnx(model, args.output_onnx)
    predictions = model.predict(dataset.features)
    mae = np.mean(np.abs(predictions - dataset.targets), axis=0)
    print(f"rows={dataset.features.shape[0]}")
    print(f"features={dataset.features.shape[1]} targets={dataset.targets.shape[1]}")
    print("mae=" + ",".join(f"{value:.6f}" for value in mae.tolist()))
    print(f"onnx={args.output_onnx}")


if __name__ == "__main__":
    main()
