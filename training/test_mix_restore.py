from __future__ import annotations

import json

import numpy as np
import onnxruntime as ort
import pytest

from training.mix_restore_contract import MODEL_INPUT_NAME, MODEL_OUTPUT_NAME
from training.mix_restore_data import load_jsonl
from training.mix_restore_eval import grouped_split
from training.mix_restore_linear import export_onnx, train_linear
from training.mix_restore_synthetic import write_synthetic_jsonl


def test_smoke_and_dynamic_batches(tmp_path):
    jsonl = write_synthetic_jsonl(tmp_path / "pairs.jsonl", 30, 12)
    ds = load_jsonl(jsonl)
    model = train_linear(ds.features, ds.targets)
    path = tmp_path / "linear.onnx"
    export_onnx(model, path)
    session = ort.InferenceSession(str(path), providers=["CPUExecutionProvider"])
    for n in (1, 8):
        got = session.run(
            [MODEL_OUTPUT_NAME], {MODEL_INPUT_NAME: ds.features[:n].astype(np.float32)}
        )[0]
        assert got.shape == (n, 4) and np.isfinite(got).all()


@pytest.mark.parametrize(
    "mutate",
    [
        lambda r: r.update(contract="wrong"),
        lambda r: r.update(features=[1, 2]),
        lambda r: r["features"].__setitem__(0, float("nan")),
    ],
)
def test_loader_rejects_bad_rows(tmp_path, mutate):
    path = write_synthetic_jsonl(tmp_path / "good.jsonl", 2, 1)
    row = json.loads(path.read_text().splitlines()[0])
    mutate(row)
    bad = tmp_path / "bad.jsonl"
    bad.write_text(json.dumps(row) + "\n")
    with pytest.raises(ValueError, match=r":1:"):
        load_jsonl(bad)


def test_group_split_is_disjoint_and_deterministic():
    groups = np.repeat(np.arange(20), 4)
    tr, ho = grouped_split(groups, seed=9)
    tr2, ho2 = grouped_split(groups, seed=9)
    assert tr.any() and ho.any() and np.array_equal(tr, tr2) and np.array_equal(ho, ho2)
    assert not (set(groups[tr]) & set(groups[ho]))


def test_linear_learns_volume_and_onnx_matches(tmp_path):
    path = write_synthetic_jsonl(tmp_path / "pairs.jsonl", 350, 5)
    ds = load_jsonl(path)
    tr, ho = grouped_split(ds.groups, seed=3)
    model = train_linear(ds.features[tr], ds.targets[tr])
    pred = model.predict(ds.features[ho])
    baseline = np.mean(np.abs(ds.targets[ho, 0] - ds.targets[tr, 0].mean()))
    ratio = np.mean(np.abs(pred[:, 0] - ds.targets[ho, 0])) / baseline
    assert ratio < 0.5
    onnx_path = tmp_path / "linear.onnx"
    export_onnx(model, onnx_path)
    session = ort.InferenceSession(str(onnx_path), providers=["CPUExecutionProvider"])
    actual = session.run(
        [MODEL_OUTPUT_NAME], {MODEL_INPUT_NAME: ds.features[ho].astype(np.float32)}
    )[0]
    assert np.max(np.abs(pred - actual)) < 1e-4


def test_mlp_trains_and_exports(tmp_path):
    pytest.importorskip("torch")
    from training.mix_restore_mlp import export_onnx as export_mlp
    from training.mix_restore_mlp import train_mlp

    path = write_synthetic_jsonl(tmp_path / "pairs.jsonl", 100, 33)
    ds = load_jsonl(path)
    tr, ho = grouped_split(ds.groups, seed=2)
    model = train_mlp(
        ds.features[tr],
        ds.targets[tr],
        ds.groups[tr],
        seed=2,
        max_epochs=20,
        patience=5,
    )
    import torch

    with torch.no_grad():
        # Default device (MPS when available): the returned model must still
        # accept CPU tensors.
        pred = model(torch.as_tensor(ds.features[ho], dtype=torch.float32)).numpy()
    out = tmp_path / "mlp.onnx"
    export_mlp(model, out)
    session = ort.InferenceSession(str(out), providers=["CPUExecutionProvider"])
    actual = session.run(
        [MODEL_OUTPUT_NAME], {MODEL_INPUT_NAME: ds.features[ho].astype(np.float32)}
    )[0]
    assert actual.shape == pred.shape and np.max(np.abs(pred - actual)) < 1e-4
