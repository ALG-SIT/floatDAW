"""Regression tests: training features must match what the Rust serving path sends."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import numpy as np

from training import data, refine_data
from training.evaluation import grouped_holdout
from training.model import train_linear_regression
from training.synthetic import write_synthetic_jsonl


def rust_serving_audio_features(analysis: dict[str, Any]) -> list[float]:
    """Python transcription of float-tools `extract_model_features` for full analyses."""
    loudness = analysis["loudness"]
    spectrum = analysis["spectrum"]
    bands = spectrum["bands"]
    diagnostics = analysis["diagnostics"]
    return [
        float(analysis["sample_rate"]),
        float(analysis["frames"]),
        0.0,  # generator_frequency: the serving path has no synthetic generator
        float(analysis["sample_rate"]),
        float(analysis["channels"]),
        float(analysis["frames"]),
        float(loudness["integrated_lufs"]),
        float(loudness["max_short_term_lufs"]),
        float(loudness["true_peak_dbtp"]),
        float(bands["low_db"]),
        float(bands["low_mid_db"]),
        float(bands["mid_db"]),
        float(bands["high_mid_db"]),
        float(bands["high_db"]),
        float(spectrum["centroid_hz"]),
        float(spectrum["crest_factor_db"]),
        float(len(diagnostics["silence"])),
        float(len(diagnostics["clipping"])),
    ]


def _analysis(sample_rate: int = 44_100, frames: int = 4_096) -> dict[str, Any]:
    return {
        "kind": "Full",
        "sample_rate": sample_rate,
        "channels": 2,
        "frames": frames,
        "loudness": {"integrated_lufs": -18.0, "max_short_term_lufs": -16.0, "true_peak_dbtp": -3.0},
        "spectrum": {
            "bands": {"low_db": -30.0, "low_mid_db": -25.0, "mid_db": -20.0, "high_mid_db": -35.0, "high_db": -40.0},
            "centroid_hz": 950.0,
            "crest_factor_db": 9.0,
        },
        "diagnostics": {"silence": [], "clipping": [{"start": 0, "end": 1}]},
    }


def test_synthesis_pair_features_match_rust_serving_vector() -> None:
    analysis = _analysis()
    pair = {
        "input_signal_info": {"sample_rate": 44_100, "length_samples": 4_096, "generator_type": "sine_440.0hz"},
        "analysis_before": analysis,
    }
    assert data.extract_features(pair) == rust_serving_audio_features(analysis)


def test_real_trajectory_features_use_measured_rate_and_length() -> None:
    analysis = _analysis(sample_rate=48_000, frames=96_000)
    example = {
        "input_features": analysis,
        "provenance": {"source": "real_trajectory_b", "routing": "adjust", "session_id": "s"},
        "preference_label": {"refined": "adjust"},
    }
    features = refine_data.extract_features(example)
    assert features[:18] == rust_serving_audio_features(analysis)
    assert features[18:] == [0.0, 0.0, 1.0, 0.5]


def test_model_trained_on_synthetic_rows_is_accurate_on_serving_features(tmp_path: Path) -> None:
    jsonl_path = tmp_path / "pairs.jsonl"
    write_synthetic_jsonl(jsonl_path, rows=128, seed=36)
    rows = list(data.iter_jsonl(jsonl_path))
    dataset = data.pairs_to_dataset(rows)
    model = train_linear_regression(dataset.features, dataset.targets)
    serving = np.asarray(
        [rust_serving_audio_features(row["analysis_before"]) for row in rows], dtype=np.float32
    )
    served_error = np.abs(model.predict(serving) - dataset.targets).mean(axis=0)
    # Clip gain is a deterministic function of the measured centroid in this fixture;
    # it must not depend on a generator frequency the Rust side never sends.
    assert served_error[0] < 0.01, served_error


def _real_example(intent: str, session: str) -> dict[str, Any]:
    return {
        "input_features": _analysis(),
        "command_batch": {"commands": [{"kind": "set_clip_gain", "payload": {"clip": "c", "gain": -1.0}}]},
        "provenance": {"source": "real_trajectory_b", "intent_ref": intent, "session_id": session, "draft_id": intent + session},
    }


def test_refine_holdout_keeps_each_refinement_chain_on_one_side() -> None:
    rows = []
    for chain in range(6):
        rows.extend(_real_example(f"intent-{chain}", f"session-{chain}") for _ in range(3))
    dataset = refine_data.examples_to_dataset(rows)
    train, holdout = grouped_holdout(dataset.seeds)
    for chain in range(6):
        members = slice(chain * 3, chain * 3 + 3)
        assert train[members].all() or holdout[members].all(), f"chain {chain} split across partitions"


def test_refine_synthetic_seed_does_not_merge_with_real_row_index() -> None:
    synthetic = {
        "input_features": _analysis(),
        "command_batch": {"commands": []},
        "provenance": {"source": "synthetic_a", "seed": 1, "input_signal_info": {}},
    }
    real = {"input_features": _analysis(), "command_batch": {"commands": []}, "provenance": {"source": "real_trajectory_b"}}
    # Old grouping used the row index (1) for the real row: identical to the synthetic seed.
    dataset = refine_data.examples_to_dataset([synthetic, real])
    assert dataset.seeds[0] != dataset.seeds[1]
