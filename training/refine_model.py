"""Deterministic linear regression and ONNX export for refine model."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import numpy as np
import onnx
from onnx import TensorProto, helper

from .refine_contract import FEATURE_NAMES, MODEL_INPUT_NAME, MODEL_OUTPUT_NAME, TARGET_NAMES


@dataclass(frozen=True)
class LinearModel:
    mean: np.ndarray
    scale: np.ndarray
    weights: np.ndarray
    bias: np.ndarray

    def predict(self, features: np.ndarray) -> np.ndarray:
        normalized = (features.astype(np.float32) - self.mean) / self.scale
        return normalized @ self.weights + self.bias


def train_linear_regression(
    features: np.ndarray,
    targets: np.ndarray,
    *,
    ridge: float = 1.0e-4,
) -> LinearModel:
    if features.ndim != 2 or features.shape[1] != len(FEATURE_NAMES):
        raise ValueError(f"features must have shape [N, {len(FEATURE_NAMES)}]")
    if targets.ndim != 2 or targets.shape[1] != len(TARGET_NAMES):
        raise ValueError(f"targets must have shape [N, {len(TARGET_NAMES)}]")
    if features.shape[0] != targets.shape[0]:
        raise ValueError("features and targets must have the same row count")
    if features.shape[0] < 2:
        raise ValueError("at least two rows are required for training")

    x = features.astype(np.float64)
    y = targets.astype(np.float64)
    mean = x.mean(axis=0)
    scale = x.std(axis=0)
    scale[scale < 1.0e-6] = 1.0
    x_norm = (x - mean) / scale
    design = np.concatenate([x_norm, np.ones((x_norm.shape[0], 1), dtype=np.float64)], axis=1)
    penalty = np.eye(design.shape[1], dtype=np.float64) * ridge
    penalty[-1, -1] = 0.0
    coefficients = np.linalg.solve(design.T @ design + penalty, design.T @ y)
    weights = coefficients[:-1, :].astype(np.float32)
    bias = coefficients[-1, :].astype(np.float32)
    return LinearModel(
        mean=mean.astype(np.float32),
        scale=scale.astype(np.float32),
        weights=weights,
        bias=bias,
    )


def export_onnx(model: LinearModel, output_path: Path) -> None:
    output_path.parent.mkdir(parents=True, exist_ok=True)
    input_dim = len(FEATURE_NAMES)
    output_dim = len(TARGET_NAMES)

    input_tensor = helper.make_tensor_value_info(
        MODEL_INPUT_NAME,
        TensorProto.FLOAT,
        [1, input_dim],
    )
    output_tensor = helper.make_tensor_value_info(
        MODEL_OUTPUT_NAME,
        TensorProto.FLOAT,
        [1, output_dim],
    )
    initializers = [
        helper.make_tensor("mean", TensorProto.FLOAT, [input_dim], model.mean.tolist()),
        helper.make_tensor("scale", TensorProto.FLOAT, [input_dim], model.scale.tolist()),
        helper.make_tensor(
            "weights",
            TensorProto.FLOAT,
            [input_dim, output_dim],
            model.weights.reshape(-1).tolist(),
        ),
        helper.make_tensor("bias", TensorProto.FLOAT, [output_dim], model.bias.tolist()),
    ]
    graph = helper.make_graph(
        [
            helper.make_node("Sub", [MODEL_INPUT_NAME, "mean"], ["centered"]),
            helper.make_node("Div", ["centered", "scale"], ["normalized"]),
            helper.make_node("MatMul", ["normalized", "weights"], ["projected"]),
            helper.make_node("Add", ["projected", "bias"], [MODEL_OUTPUT_NAME]),
        ],
        "float_phase5_refine_adjustment",
        [input_tensor],
        [output_tensor],
        initializers,
    )
    onnx_model = helper.make_model(
        graph,
        producer_name="float-training-task-0041",
        opset_imports=[helper.make_operatorsetid("", 13)],
    )
    onnx_model.metadata_props.extend(
        [
            onnx.StringStringEntryProto(key="feature_names", value=",".join(FEATURE_NAMES)),
            onnx.StringStringEntryProto(key="target_names", value=",".join(TARGET_NAMES)),
        ]
    )
    onnx_model.ir_version = 10
    onnx.checker.check_model(onnx_model)
    onnx.save(onnx_model, output_path)
