from __future__ import annotations

import json
from pathlib import Path

import numpy as np
import onnxruntime as ort

from training.contract import MODEL_INPUT_NAME, MODEL_OUTPUT_NAME
from training.data import extract_targets, load_jsonl
from training.evaluation import grouped_holdout, require_nonzero_targets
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


def test_rust_internally_tagged_command_extracts_nonzero_teacher_value() -> None:
    fixture = json.loads(
        (Path(__file__).parent / "fixtures" / "rust_set_clip_gain.json").read_text()
    )
    pair = {
        "command_batch": {
            "label": "Rust output",
            "commands": [fixture],
        }
    }
    assert extract_targets(pair)[0] == -6.0


def test_training_contract_rejects_malformed_or_all_zero_teachers() -> None:
    malformed = {"command_batch": {"commands": [{"payload": {"gain": -6.0}}]}}
    try:
        extract_targets(malformed)
    except ValueError:
        pass
    else:
        raise AssertionError("malformed command schema must be rejected")
    try:
        require_nonzero_targets(np.zeros((2, 5), dtype=np.float32))
    except ValueError:
        pass
    else:
        raise AssertionError("all-zero teacher data must be rejected")
    train, holdout = grouped_holdout([1, 1, 2, 2, 3, 3])
    assert not np.any(train & holdout)
    assert train.any() and holdout.any()
