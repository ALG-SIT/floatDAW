# ADR-0093: Mix Predictor v2 learns to restore a perturbed track

- Status: Accepted
- Date: 2026-09-28
- Owners: Float DAW maintainers

## Context

The Mix Predictor behind `propose_fx_chain(use_model: true)` (task 0039) maps
18 analysis features to five absolute values: clip gain, track volume, pan, EQ
low and EQ mid. Task 0093 measured it and found that it cannot learn anything:

- Each training label is the value of a Command that the data factory chose at
  random, independently of the audio. The features describe the audio *before*
  that Command, so the label is not a function of the input. On 2000 pairs the
  holdout MAE was 1.00–1.10× the train-mean baseline on every output.
- Nine of the 18 features are constant or duplicated. The source is a 43 ms sine
  wave, shorter than the 400 ms LUFS gate, so both LUFS features are always
  -120. `generator_frequency_hz` exists only at training time; the runtime
  always sends 0.
- Analysis downmixes to mono, so no feature can observe pan.
- At runtime the features come from the whole mix, but the outputs are applied
  to one track as absolute values. The input and the output describe different
  things.
- Clip gain and track volume scale the signal identically, so audio cannot tell
  them apart.

## Decision

Mix Predictor v2 replaces v1 on the `propose_fx_chain` model path. The contract
changes in four ways.

**Task.** The input is the target track rendered alone (solo, via a dry-run
render; nothing is committed). The output is the correction that brings the
track back to a reference setting, expressed as deltas to apply on top of the
current values:

| index | name | unit |
| --- | --- | --- |
| 0 | `track_volume_db_delta` | dB |
| 1 | `track_pan_delta` | pan units, [-1, 1] scale |
| 2 | `eq_low_gain_db_delta` | dB, `float.eq` `low_gain_db` |
| 3 | `eq_mid_gain_db_delta` | dB, `float.eq` `mid_gain_db` |

Clip gain is not an output. A clip-gain offset shows up in the audio as a
level change, and the model corrects it through track volume.

The runtime applies only the volume and pan deltas, relative to the track's
current values, and drops corrections smaller than 0.5 dB or 0.05 pan. The EQ
outputs stay in the contract so every training run reports how learnable they
are, but they are not turned into commands (see *EQ is not identifiable* below).

**Features.** `float_dsp::mix_features` extracts 14 features from interleaved
stereo. The data factory and the runtime both call this function, so the
features cannot diverge between training and inference.

| index | name | meaning |
| --- | --- | --- |
| 0 | `loudness_lufs` | gated integrated loudness, channel powers summed (BS.1770) |
| 1 | `true_peak_dbtp` | max over channels |
| 2 | `crest_factor_db` | peak / RMS over both channels |
| 3–9 | `band_*_rel_db` | energy of 7 bands relative to total energy |
| 10 | `spectral_center_log2_khz` | energy-weighted log2 band center, 0 = 1 kHz |
| 11 | `lr_balance_db` | 10·log10(P_L / P_R), clamped to ±30 |
| 12 | `lr_correlation` | normalized L·R correlation |
| 13 | `side_to_mid_db` | 10·log10(P_S / P_M), clamped to [-40, 20] |

The 7 bands come from a cascade of one-pole low-pass splits at 90, 180, 450,
1000, 2500 and 6000 Hz; the 180 Hz and 1 kHz splits sit at the `float.eq`
crossovers. When the loudness is below -60 LUFS there is
nothing to restore, so the extractor returns `None` and the runtime degrades to
the caller's batch.

**Data.** The data factory synthesizes 4-second mono sources in seven classes
(bass, kick, snare, hats, pad, lead, pluck). Each source is normalized to a
reference loudness for its class, with ±1.5 dB of jitter. The reference setting
is unity volume, centered pan and flat EQ. A perturbation (volume ±6 dB, pan
±0.7, EQ low/mid ±4 dB each; about 10% of rows are unperturbed) is applied as a
Command batch and rendered through `EngineService::render_draft`. The label is
the negated perturbation. One source yields several perturbed rows, so training
splits by source seed. Records are the JSONL type `MixRestorePair`, schema
version 1.

**Model file.** The ONNX input is `mix_features` `[N, 14]` float32 and the
output is `mix_correction` `[N, 4]` float32. Input standardization is inside
the graph. `FLOAT_PARAM_MODEL` now names a v2 model. The worker validates the
feature length against the input shape of the loaded session, not against a
hard-coded 18.

## Measured result

5000 sources × 4 rows (20 000 rows), holdout split by source seed (4000 rows).
MAE ÷ train-mean-baseline MAE, lower is better; v1 was 1.00–1.10 on every
output:

| model | volume | pan | EQ low | EQ mid |
| --- | --- | --- | --- | --- |
| ridge (numpy) | 0.51 | 0.12 | 0.98 | 0.98 |
| MLP 14→64→64→4 | 0.40 (1.08 dB) | 0.03 (0.008) | 0.94 | 0.93 |

PyTorch and ONNX Runtime agree within 2.4e-6. The Rust worker reproduces the
Python prediction of the smoke model (`mix_restore_model_matches_python_and_rejects_wrong_width`).

## EQ is not identifiable from one track

`float.eq` splits with one-pole filters, so a band gain acts as a broad shelf:
+6 dB on the low band moved the rendered energy below 180 Hz by only about
1.2 dB on a pad source. Within one source class, the natural timbre (harmonic
roll-off, pitch) varies far more than a ±4 dB EQ offset changes it, so the
audio alone cannot tell a dark sound from a darkened one. Two alternatives were
tried and rejected:

- **Reference EQ = the class's median timbre.** The EQ needed to reach it hit
  the ±9 dB bound for about 60% of sources, because the gentle EQ cannot move
  a source that far; EQ ratios stayed at 0.89 and volume worsened to 0.60.
- **Larger EQ perturbation (±12 dB).** EQ ratios improved to about 0.69, but
  with 3.6 dB MAE, and volume worsened to 0.61 because large EQ changes also
  change loudness.

EQ correction needs information a single-track render does not contain, such
as the other tracks of the mix or engineer-balanced stems as references. Until
then the EQ perturbation stays at ±4 dB as a nuisance the volume and pan
estimates must be robust to.

## Consequences

- A v1 `audio_to_parameters.onnx` no longer fits `propose_fx_chain`; the worker
  rejects it with a dimension error, and the tool degrades to the caller's
  batch. The v1 training harness (`training/train.py` and siblings) stays only
  as the fixture source for the worker IPC tests and is marked legacy.
- Refine (22 inputs, ADR-0039) is unaffected and still uses the v1 18-feature
  extraction.
- A preview range shorter than the 400 ms loudness gate yields no features, so
  the model path degrades to the caller's batch.
- The reference is a single canonical setting. The model therefore estimates
  the *expected* correction for a track of a given sound, not the unique right
  mix. Pan is observable only because the sources are mono; a stereo source
  with its own width makes the pan estimate less reliable.
- Procedural sources are a stand-in. Replacing them with licensed stems changes
  the data, but not this contract.

## Numerical compatibility after the stereo analyzer correction (2026-10-01)

The public audio analyzer now uses per-channel energy, the BS.1770 K-weighting
transfer functions, complete loudness windows, and a four-phase FIR true-peak
estimate. Those corrected measurements are independent of the frozen
`mix-restore-v2` feature extractor. Existing v2 datasets and ONNX models were
created using the previous RBJ filters and linear peak estimate; changing their
inference inputs while keeping the same contract ID would silently change the
model's input distribution.

Consequently, v2 retains its original numerical filters and peak estimate in
private compatibility helpers. Its feature named `true_peak_dbtp` is a legacy
peak feature, not the corrected analyzer's true-peak measurement. Use the public
analyzer for mastering decisions. Adopting the corrected measurements in Mix
Predictor requires a new contract ID, regenerated data, a newly trained model,
and a separately validated training/inference contract. This change does not
upgrade or retrain existing models.
