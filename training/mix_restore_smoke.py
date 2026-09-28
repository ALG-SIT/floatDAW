"""Small end-to-end linear/ONNX smoke for the v2 contract."""

from __future__ import annotations

import json
import sys
from pathlib import Path

import numpy as np
import onnxruntime as ort

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from training.mix_restore_contract import MODEL_INPUT_NAME, MODEL_OUTPUT_NAME
    from training.mix_restore_data import load_jsonl
    from training.mix_restore_linear import export_onnx, train_linear
    from training.mix_restore_synthetic import write_synthetic_jsonl
else:
    from .mix_restore_contract import MODEL_INPUT_NAME, MODEL_OUTPUT_NAME
    from .mix_restore_data import load_jsonl
    from .mix_restore_linear import export_onnx, train_linear
    from .mix_restore_synthetic import write_synthetic_jsonl


def main():
    root = Path(__file__).resolve().parent
    out = root / "out" / "smoke"
    data_path = write_synthetic_jsonl(out / "mix_restore_pairs.jsonl", 32, 93)
    data = load_jsonl(data_path)
    model = train_linear(data.features, data.targets)
    path = out / "mix_restore.onnx"
    export_onnx(model, path)
    session = ort.InferenceSession(str(path), providers=["CPUExecutionProvider"])
    for n in (1, 8):
        y = session.run(
            [MODEL_OUTPUT_NAME], {MODEL_INPUT_NAME: data.features[:n].astype(np.float32)}
        )[0]
        if y.shape != (n, 4) or not np.isfinite(y).all():
            raise RuntimeError(f"invalid output {y.shape}")
    # Reference input/output for the Rust worker's numeric-agreement test
    # (apps/ml-worker/tests/supervisor.rs), computed by the Python model.
    probe = data.features[:1].astype(np.float32)
    expected = {
        "features": probe[0].tolist(),
        "correction": model.predict(probe)[0].astype(float).tolist(),
    }
    (out / "mix_restore_expected.json").write_text(json.dumps(expected) + "\n")
    print(f"PASS rows={len(data.features)} onnx={path} dynamic_batches=1,8")


if __name__ == "__main__":
    main()
