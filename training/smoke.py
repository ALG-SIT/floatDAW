"""End-to-end smoke: synth JSONL, train, export ONNX, run onnxruntime."""

from __future__ import annotations

import sys
from pathlib import Path

import numpy as np
import onnxruntime as ort

if __package__ in (None, ""):
    sys.path.append(str(Path(__file__).resolve().parents[1]))
    from training.contract import MODEL_INPUT_NAME, MODEL_OUTPUT_NAME
    from training.data import load_jsonl
    from training.model import export_onnx, train_linear_regression
    from training.synthetic import write_synthetic_jsonl
else:
    from .contract import MODEL_INPUT_NAME, MODEL_OUTPUT_NAME
    from .data import load_jsonl
    from .model import export_onnx, train_linear_regression
    from .synthetic import write_synthetic_jsonl


def main() -> None:
    root = Path(__file__).resolve().parent
    out_dir = root / "out" / "smoke"
    jsonl_path = out_dir / "synthetic_pairs.jsonl"
    onnx_path = out_dir / "audio_to_parameters.onnx"
    write_synthetic_jsonl(jsonl_path, rows=128, seed=36)
    dataset = load_jsonl(jsonl_path)
    model = train_linear_regression(dataset.features, dataset.targets)
    export_onnx(model, onnx_path)

    session = ort.InferenceSession(str(onnx_path), providers=["CPUExecutionProvider"])
    sample = dataset.features[:1].astype(np.float32)
    outputs = session.run([MODEL_OUTPUT_NAME], {MODEL_INPUT_NAME: sample})
    prediction = outputs[0]
    if prediction.shape != (1, dataset.targets.shape[1]):
        raise RuntimeError(f"unexpected ONNX output shape {prediction.shape}")
    if not np.isfinite(prediction).all():
        raise RuntimeError("ONNX output contains non-finite values")
    print(f"PASS rows={dataset.features.shape[0]} onnx={onnx_path}")
    print("prediction=" + ",".join(f"{value:.6f}" for value in prediction[0].tolist()))


if __name__ == "__main__":
    main()
