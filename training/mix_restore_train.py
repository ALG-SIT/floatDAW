"""Train, evaluate and export a mix-restore v2 model."""

from __future__ import annotations

import argparse
import json
from pathlib import Path

import numpy as np
import onnxruntime as ort

from .mix_restore_contract import MODEL_INPUT_NAME, MODEL_OUTPUT_NAME
from .mix_restore_data import load_jsonl
from .mix_restore_eval import evaluate, grouped_split
from .mix_restore_linear import export_onnx as export_linear
from .mix_restore_linear import train_linear


def main(argv=None):
    p = argparse.ArgumentParser()
    p.add_argument("--input-jsonl", required=True)
    p.add_argument("--output-onnx", required=True)
    p.add_argument("--model", choices=("linear", "mlp"), required=True)
    p.add_argument("--report-json")
    p.add_argument("--seed", type=int, default=0)
    p.add_argument("--device")
    args = p.parse_args(argv)
    data = load_jsonl(args.input_jsonl)
    tr, ho = grouped_split(data.groups, seed=args.seed)
    if args.model == "linear":
        model = train_linear(data.features[tr], data.targets[tr])
        pred = model.predict(data.features[ho])
        export_linear(model, args.output_onnx)
    else:
        from .mix_restore_mlp import export_onnx, train_mlp

        model = train_mlp(
            data.features[tr], data.targets[tr], data.groups[tr], seed=args.seed, device=args.device
        )
        import torch

        with torch.no_grad():
            pred = model(torch.as_tensor(data.features[ho], dtype=torch.float32)).cpu().numpy()
        export_onnx(model, args.output_onnx)
    session = ort.InferenceSession(str(args.output_onnx), providers=["CPUExecutionProvider"])
    ort_pred = session.run(
        [MODEL_OUTPUT_NAME], {MODEL_INPUT_NAME: data.features[ho].astype(np.float32)}
    )[0]
    report = {
        "model": args.model,
        "rows": len(data.features),
        "train_rows": int(tr.sum()),
        "holdout_rows": int(ho.sum()),
        "metrics": evaluate(pred, data.targets[ho], data.targets[tr], data.classes[ho]),
        "onnx_max_abs_error": float(np.max(np.abs(ort_pred - pred))),
        "output_onnx": str(args.output_onnx),
    }
    rendered = json.dumps(report, indent=2, allow_nan=False)
    print(rendered)
    if args.report_json:
        Path(args.report_json).parent.mkdir(parents=True, exist_ok=True)
        Path(args.report_json).write_text(rendered + "\n")


if __name__ == "__main__":
    main()
