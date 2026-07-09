from __future__ import annotations

from pathlib import Path

import numpy as np
import onnxruntime as ort

from training.contract import MODEL_INPUT_NAME, MODEL_OUTPUT_NAME
from training.data import load_jsonl
from training.model import export_onnx, train_linear_regression
from training.synthetic import write_synthetic_jsonl


def test_synthetic_train_export_and_onnxruntime(tmp_path: Path) -> None:
    jsonl_path = tmp_path / "pairs.jsonl"
    onnx_path = tmp_path / "model.onnx"
    write_synthetic_jsonl(jsonl_path, rows=32, seed=36)
    dataset = load_jsonl(jsonl_path)
    model = train_linear_regression(dataset.features, dataset.targets)
    export_onnx(model, onnx_path)

    session = ort.InferenceSession(str(onnx_path), providers=["CPUExecutionProvider"])
    prediction = session.run(
        [MODEL_OUTPUT_NAME],
        {MODEL_INPUT_NAME: dataset.features[:1].astype(np.float32)},
    )[0]
    assert prediction.shape == (1, dataset.targets.shape[1])
    assert np.isfinite(prediction).all()

