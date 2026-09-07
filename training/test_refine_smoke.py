from __future__ import annotations

from pathlib import Path

import numpy as np
import onnxruntime as ort

from training.refine_contract import MODEL_INPUT_NAME, MODEL_OUTPUT_NAME
from training.refine_data import extract_targets, load_jsonl
from training.refine_model import export_onnx, train_linear_regression
from training.refine_synthetic import write_refine_synthetic_jsonl


def test_refine_synthetic_train_export_and_onnxruntime(tmp_path: Path) -> None:
    jsonl_path = tmp_path / "refine_pairs.jsonl"
    onnx_path = tmp_path / "refine_model.onnx"
    write_refine_synthetic_jsonl(jsonl_path, rows=32, seed=36)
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


def test_refine_loader_reads_rust_kind_payload_command() -> None:
    example = {
        "command_batch": {
            "label": "Rust output",
            "commands": [
                {
                    "kind": "set_clip_gain",
                    "payload": {
                        "clip": "00000000-0000-0000-0000-000000000001",
                        "gain": -6.0,
                    },
                }
            ],
        }
    }
    assert extract_targets(example)[0] == -6.0
