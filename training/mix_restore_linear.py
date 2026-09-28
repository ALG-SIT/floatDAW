"""Standardized numpy ridge model and direct ONNX exporter."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import numpy as np
import onnx
from onnx import TensorProto, helper

from .mix_restore_contract import (
    CONTRACT,
    FEATURE_DIM,
    FEATURE_NAMES,
    MODEL_INPUT_NAME,
    MODEL_OUTPUT_NAME,
    TARGET_DIM,
    TARGET_NAMES,
)


@dataclass(frozen=True)
class LinearModel:
    mean: np.ndarray
    scale: np.ndarray
    weights: np.ndarray
    bias: np.ndarray

    def predict(self, features):
        return (
            (np.asarray(features, dtype=np.float32) - self.mean) / self.scale
        ) @ self.weights + self.bias


def train_linear(features, targets, ridge=1e-4):
    x, y = np.asarray(features, dtype=np.float64), np.asarray(targets, dtype=np.float64)
    if x.ndim != 2 or x.shape[1] != FEATURE_DIM or y.shape != (len(x), TARGET_DIM) or len(x) < 2:
        raise ValueError("expected features [N,14], targets [N,4], N >= 2")
    mean, scale = x.mean(0), x.std(0)
    scale[scale < 1e-8] = 1
    xn = (x - mean) / scale
    design = np.c_[xn, np.ones(len(x))]
    penalty = np.eye(design.shape[1]) * ridge
    penalty[-1, -1] = 0
    coef = np.linalg.solve(design.T @ design + penalty, design.T @ y)
    return LinearModel(
        mean.astype(np.float32),
        scale.astype(np.float32),
        coef[:-1].astype(np.float32),
        coef[-1].astype(np.float32),
    )


def export_onnx(model: LinearModel, path: str | Path):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    inp = helper.make_tensor_value_info(MODEL_INPUT_NAME, TensorProto.FLOAT, ["batch", FEATURE_DIM])
    out = helper.make_tensor_value_info(MODEL_OUTPUT_NAME, TensorProto.FLOAT, ["batch", TARGET_DIM])
    init = [
        helper.make_tensor("mean", TensorProto.FLOAT, [FEATURE_DIM], model.mean.tolist()),
        helper.make_tensor("scale", TensorProto.FLOAT, [FEATURE_DIM], model.scale.tolist()),
        helper.make_tensor(
            "weights",
            TensorProto.FLOAT,
            [FEATURE_DIM, TARGET_DIM],
            model.weights.reshape(-1).tolist(),
        ),
        helper.make_tensor("bias", TensorProto.FLOAT, [TARGET_DIM], model.bias.tolist()),
    ]
    graph = helper.make_graph(
        [
            helper.make_node("Sub", [MODEL_INPUT_NAME, "mean"], ["centered"]),
            helper.make_node("Div", ["centered", "scale"], ["normalized"]),
            helper.make_node("MatMul", ["normalized", "weights"], ["projected"]),
            helper.make_node("Add", ["projected", "bias"], [MODEL_OUTPUT_NAME]),
        ],
        "mix_restore_linear",
        [inp],
        [out],
        init,
    )
    m = helper.make_model(
        graph,
        producer_name="float-mix-restore-v2",
        opset_imports=[helper.make_operatorsetid("", 17)],
    )
    m.ir_version = 10
    m.metadata_props.extend(
        [
            onnx.StringStringEntryProto(key="feature_names", value=",".join(FEATURE_NAMES)),
            onnx.StringStringEntryProto(key="target_names", value=",".join(TARGET_NAMES)),
            onnx.StringStringEntryProto(key="contract", value=CONTRACT),
        ]
    )
    onnx.checker.check_model(m)
    onnx.save(m, path)
