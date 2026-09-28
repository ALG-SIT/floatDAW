"""Report whether this machine is ready for local floatDAW ML work.

Run with the research venv (see ``training/requirements-ml.txt``)::

    ml_venv/bin/python -m training.ml_env_check [--json]

The check is read-only: it never downloads models or writes files. It imports
torch/mlx lazily so this module stays importable from the CI training venv.
"""

from __future__ import annotations

import argparse
import importlib
import json
import platform
import shutil
import subprocess
import sys
from typing import Any

PACKAGES = ("numpy", "onnx", "onnxruntime", "torch", "mlx", "mlx_lm", "transformers", "mido")


def _version(name: str) -> str | None:
    try:
        module = importlib.import_module(name)
    except Exception:  # noqa: BLE001 - any import failure means "not available"
        return None
    return str(getattr(module, "__version__", "installed"))


def _torch_mps() -> dict[str, Any]:
    try:
        import torch
    except Exception:  # noqa: BLE001
        return {"available": False, "reason": "torch not installed"}
    if not torch.backends.mps.is_available():
        return {"available": False, "reason": "MPS backend unavailable"}
    x = torch.ones((64, 18), device="mps")
    ok = float((x @ x.T).sum().item()) == 64 * 64 * 18
    return {"available": ok}


def _mlx_device() -> str | None:
    try:
        import mlx.core as mx
    except Exception:  # noqa: BLE001
        return None
    return str(mx.default_device())


def _ort_providers() -> list[str]:
    try:
        import onnxruntime as ort
    except Exception:  # noqa: BLE001
        return []
    return list(ort.get_available_providers())


def _lm_studio_models() -> list[str] | None:
    lms = shutil.which("lms")
    if lms is None:
        return None
    try:
        out = subprocess.run([lms, "ls"], capture_output=True, text=True, timeout=20, check=False)
    except (OSError, subprocess.TimeoutExpired):
        return None
    models = []
    for line in out.stdout.splitlines():
        head = line.strip().split(" ")[0] if line.strip() else ""
        if "/" in head or head.startswith("qwen"):
            models.append(head)
    return models


def collect() -> dict[str, Any]:
    disk = shutil.disk_usage(".")
    return {
        "python": sys.version.split()[0],
        "platform": platform.platform(),
        "machine": platform.machine(),
        "packages": {name: _version(name) for name in PACKAGES},
        "torch_mps": _torch_mps(),
        "mlx_device": _mlx_device(),
        "onnxruntime_providers": _ort_providers(),
        "lm_studio_models": _lm_studio_models(),
        "disk_free_gib": round(disk.free / 2**30, 1),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--json", action="store_true", help="print machine-readable JSON")
    args = parser.parse_args()
    report = collect()
    if args.json:
        print(json.dumps(report, indent=2, ensure_ascii=False))
    else:
        for key, value in report.items():
            print(f"{key}: {value}")
    required = ("numpy", "onnx", "onnxruntime", "torch", "mlx_lm")
    missing = [name for name in required if report["packages"][name] is None]
    if missing or not report["torch_mps"].get("available"):
        print(f"NOT READY: missing={missing} mps={report['torch_mps']}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
