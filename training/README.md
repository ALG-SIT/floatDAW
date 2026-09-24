# Phase 5 audio-to-parameter training

This directory contains the task 0036 Python training harness. It reads datafactory `SynthesisPair` JSONL, trains a deterministic regression model from measured input audio features to FX parameters, exports ONNX, and verifies the ONNX with `onnxruntime`.

## Setup

macOS / Linux:

```bash
python3 -m venv training_venv
training_venv/bin/pip install -r training/requirements.txt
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

Features 1–6 are filled exactly as the Rust serving path (`float-tools` `extract_model_features`) fills them: 1/4 are the measured analysis sample rate, 2/6 the measured frame count, and 3 (`generator_frequency_hz`) is always `0.0` because a real project has no synthetic generator. Training reads the same values (falling back to `input_signal_info` only when the analysis lacks them); a model that learned from the parsed generator frequency would be shifted on every served request. `training/test_serving_contract.py` guards this.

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

