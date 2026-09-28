"""Optional PyTorch MLP trainer; importing this module does not import torch."""

from __future__ import annotations

import numpy as np

from .mix_restore_contract import (
    CONTRACT,
    FEATURE_DIM,
    FEATURE_NAMES,
    MODEL_INPUT_NAME,
    MODEL_OUTPUT_NAME,
    TARGET_DIM,
    TARGET_NAMES,
)


def _torch():
    try:
        import torch
    except ImportError as exc:
        raise RuntimeError(
            "MLP training requires torch; install training/requirements-ml.txt"
        ) from exc
    return torch


def _network(mean, scale, target_scale):
    torch = _torch()

    class Net(torch.nn.Module):
        def __init__(self):
            super().__init__()
            self.register_buffer("input_mean", torch.as_tensor(mean, dtype=torch.float32))
            self.register_buffer("input_scale", torch.as_tensor(scale, dtype=torch.float32))
            self.register_buffer("target_scale", torch.as_tensor(target_scale, dtype=torch.float32))
            self.layers = torch.nn.Sequential(
                torch.nn.Linear(FEATURE_DIM, 64),
                torch.nn.ReLU(),
                torch.nn.Linear(64, 64),
                torch.nn.ReLU(),
                torch.nn.Linear(64, TARGET_DIM),
            )

        def forward(self, x):
            return self.layers((x - self.input_mean) / self.input_scale) * self.target_scale

    return Net()


def train_mlp(
    features, targets, groups, *, seed=0, device=None, max_epochs=300, patience=20, batch_size=256
):
    torch = _torch()
    from .mix_restore_eval import grouped_split

    x, y, groups = (
        np.asarray(features, dtype=np.float32),
        np.asarray(targets, dtype=np.float32),
        np.asarray(groups),
    )
    if (
        x.ndim != 2
        or x.shape[1] != FEATURE_DIM
        or y.shape != (len(x), TARGET_DIM)
        or len(groups) != len(x)
    ):
        raise ValueError("expected features [N,14], targets [N,4], aligned groups")
    torch.manual_seed(seed)
    if torch.cuda.is_available():
        torch.cuda.manual_seed_all(seed)
    device = device or (
        "mps"
        if getattr(torch.backends, "mps", None) and torch.backends.mps.is_available()
        else "cpu"
    )
    tr, va = grouped_split(groups, 0.1, seed)
    mean = x[tr].mean(0)
    scale = x[tr].std(0)
    scale[scale < 1e-6] = 1
    target_scale = y[tr].std(0)
    target_scale[target_scale < 1e-6] = 1
    model = _network(mean, scale, target_scale).to(device)
    xt = torch.as_tensor(x, device=device)
    yt = torch.as_tensor(y, device=device)
    optimizer = torch.optim.Adam(model.parameters(), lr=1e-3, weight_decay=1e-4)
    train_idx, valid_idx = np.flatnonzero(tr), np.flatnonzero(va)
    rng = np.random.default_rng(seed)
    best, best_loss, stale = None, float("inf"), 0
    for _ in range(max_epochs):
        model.train()
        order = rng.permutation(train_idx)
        for start in range(0, len(order), batch_size):
            idx = torch.as_tensor(order[start : start + batch_size], device=device)
            optimizer.zero_grad(set_to_none=True)
            loss = (((model(xt[idx]) - yt[idx]) / model.target_scale) ** 2).mean()
            loss.backward()
            optimizer.step()
        model.eval()
        with torch.no_grad():
            v = (((model(xt[valid_idx]) - yt[valid_idx]) / model.target_scale) ** 2).mean().item()
        if v < best_loss - 1e-9:
            best_loss, stale = v, 0
            best = {k: val.detach().cpu().clone() for k, val in model.state_dict().items()}
        else:
            stale += 1
            if stale >= patience:
                break
    if best is not None:
        model.load_state_dict(best)
    # Callers predict with CPU tensors and export from CPU; returning the
    # model on the training device (e.g. MPS) would break both.
    return model.cpu().eval()


def export_onnx(model, path):
    torch = _torch()
    from pathlib import Path

    import onnx

    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    model = model.cpu().eval()
    torch.onnx.export(
        model,
        torch.zeros((2, FEATURE_DIM), dtype=torch.float32),
        str(path),
        input_names=[MODEL_INPUT_NAME],
        output_names=[MODEL_OUTPUT_NAME],
        dynamic_axes={MODEL_INPUT_NAME: {0: "batch"}, MODEL_OUTPUT_NAME: {0: "batch"}},
        opset_version=17,
        dynamo=True,
    )
    m = onnx.load(path)
    m.ir_version = 10
    del m.metadata_props[:]
    m.metadata_props.extend(
        [
            onnx.StringStringEntryProto(key="feature_names", value=",".join(FEATURE_NAMES)),
            onnx.StringStringEntryProto(key="target_names", value=",".join(TARGET_NAMES)),
            onnx.StringStringEntryProto(key="contract", value=CONTRACT),
        ]
    )
    onnx.checker.check_model(m)
    onnx.save(m, path)
