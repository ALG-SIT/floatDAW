# Phase 5 audio-to-parameter training (legacy v1)

This directory contains the task 0036 Python training harness. It reads datafactory `SynthesisPair` JSONL, trains a deterministic regression model from measured input audio features to FX parameters, exports ONNX, and verifies the ONNX with `onnxruntime`.

The v1 `audio_to_parameters.onnx` contract is retained for fixtures and legacy
workflows. It is not compatible with the current Mix Predictor model path.

## Mix Predictor v2 (mix-restore)

The v2 pipeline reads `MixRestorePair` JSONL and predicts corrective deltas
for the perturbed solo track. Its feature order, targets, metadata, and data
contract are defined by [ADR-0093](../docs/adr/0093-mix-restore-contract-v2.md).
The ONNX interface is `mix_features` `[N,14]` to `mix_correction` `[N,4]`,
with standardization inside the graph and a dynamic batch dimension.

Generate training data with the Rust data factory (5000 sources × 4 rows
takes about a minute on a Mac Studio):

```bash
cargo run --release -p data-factory -- mix-restore \
  --sources 5000 --variants 4 -o training/out/mix_restore_pairs.jsonl
```

Linear training needs the base `training/requirements.txt` dependencies:

```bash
python -m training.mix_restore_train \
  --input-jsonl path/to/mix_restore_pairs.jsonl \
  --output-onnx training/out/mix_restore.onnx \
  --model linear --report-json training/out/mix_restore_report.json
```

For the optional PyTorch MLP, install `training/requirements-ml.txt` into
`ml_venv` (git-ignored; check it with `ml_venv/bin/python -m training.ml_env_check`):

```bash
uv venv ml_venv --python 3.12
uv pip install --python ml_venv/bin/python -r training/requirements-ml.txt
ml_venv/bin/python -m training.mix_restore_train \
  --input-jsonl path/to/mix_restore_pairs.jsonl \
  --output-onnx training/out/mix_restore_mlp.onnx --model mlp
```

Point `FLOAT_PARAM_MODEL` at the exported ONNX to use it from
`propose_fx_chain(use_model: true)` (the worker also needs
`FLOAT_ML_WORKER` and `FLOAT_EMBEDDING_MODEL`). The runtime applies only the
volume and pan corrections; the EQ outputs are reported but not applied
(ADR-0093).

To exercise the contract without Rust-generated data, use
`python training/mix_restore_smoke.py` or create a fixture with
`write_synthetic_jsonl(path, sources=100, seed=0)` from
`training.mix_restore_synthetic`.

## Setup

macOS / Linux:

```bash
python3 -m venv /tmp/float-training-venv
/tmp/float-training-venv/bin/pip install -r training/requirements.txt
```

Windows (PowerShell, from the repository root):

```powershell
py -3.12 -m venv training_venv
.\training_venv\Scripts\python.exe -m pip install -r training\requirements.txt
```

If using the system Python instead of a venv:

```bash
python3 -m pip install --break-system-packages -r training/requirements.txt
```

## Smoke

```bash
python training/smoke.py
```

The smoke creates `training/out/smoke/synthetic_pairs.jsonl`, trains a small model, exports `training/out/smoke/audio_to_parameters.onnx`, loads it through `onnxruntime`, and checks that inference returns finite values.

## Train on datafactory JSONL

```bash
python -m training.train \
  --input-jsonl path/to/synthesis_pairs.jsonl \
  --output-onnx training/out/audio_to_parameters.onnx
```

The training algorithm is ridge-regularized linear regression implemented with `numpy`. There is no stochastic optimizer; `--seed` is accepted and applied for reproducibility, but current training is deterministic from the input file order and numeric dependencies.

## ONNX contract for task 0039

Input:

- name: `audio_features`
- type: `float32`
- shape: `[1, 18]`
- order:
  1. `input_sample_rate_hz`
  2. `input_length_samples`
  3. `generator_frequency_hz`
  4. `analysis_before_sample_rate_hz`
  5. `analysis_before_channels`
  6. `analysis_before_frames`
  7. `integrated_lufs`
  8. `max_short_term_lufs`
  9. `true_peak_dbtp`
  10. `band_low_db`
  11. `band_low_mid_db`
  12. `band_mid_db`
  13. `band_high_mid_db`
  14. `band_high_db`
  15. `spectral_centroid_hz`
  16. `crest_factor_db`
  17. `silence_region_count`
  18. `clipping_region_count`

Output:

- name: `fx_parameters`
- type: `float32`
- shape: `[1, 5]`
- order:
  1. `clip_gain_db`
  2. `track_volume_db`
  3. `track_pan`
  4. `eq_low_gain_db`
  5. `eq_mid_gain_db`

Absent target commands are encoded as neutral `0.0`. Optional missing analysis fields are encoded with stable defaults in `training/data.py`; real datafactory `AnalysisKind::Full` rows should provide all documented analysis features.
