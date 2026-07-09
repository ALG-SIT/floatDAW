# タスク0036 Phase 5 audio-to-parameter 訓練パイプライン

ステータス: 実装完了。`training/` 新規追加のみで、既存 Rust crate / `apps/ml-worker` / Cargo 設定は未変更。

## 手順

セットアップ:

```bash
python3 -m venv /tmp/float-training-venv
/tmp/float-training-venv/bin/pip install -r training/requirements.txt
```

smoke:

```bash
python training/smoke.py
```

実データ JSONL での訓練:

```bash
python -m training.train \
  --input-jsonl path/to/synthesis_pairs.jsonl \
  --output-onnx training/out/audio_to_parameters.onnx
```

## モデル入出力仕様(0039 契約)

入力 tensor:

- name: `audio_features`
- type: `float32`
- shape: `[1, 18]`
- feature order: `input_sample_rate_hz`, `input_length_samples`, `generator_frequency_hz`, `analysis_before_sample_rate_hz`, `analysis_before_channels`, `analysis_before_frames`, `integrated_lufs`, `max_short_term_lufs`, `true_peak_dbtp`, `band_low_db`, `band_low_mid_db`, `band_mid_db`, `band_high_mid_db`, `band_high_db`, `spectral_centroid_hz`, `crest_factor_db`, `silence_region_count`, `clipping_region_count`

出力 tensor:

- name: `fx_parameters`
- type: `float32`
- shape: `[1, 5]`
- target order: `clip_gain_db`, `track_volume_db`, `track_pan`, `eq_low_gain_db`, `eq_mid_gain_db`

ターゲットは `command_batch.commands` の `SetClipGain`, `SetTrackParam(Volume/Pan)`, `SetEffectParam(low_gain_db/mid_gain_db)` から抽出する。該当コマンドがない成分は中立値 `0.0`。

## 検証結果

- `python training/smoke.py`: synthetic `SynthesisPair` JSONL 生成 → JSONL 読み込み → deterministic ridge linear regression → ONNX export → `onnxruntime` CPU inference → finite output を検証。
- `pytest training/test_smoke.py`: 同じ end-to-end を pytest fixture として検証。
- ONNX は opset 13、IR version 10、入力/出力は固定次元。0027 の fixture と同じく `onnxruntime.InferenceSession` でファイルロードできる。

## 未達

- 品質評価は対象外。現状は小型の線形回帰で、実データ量・分布に対する精度保証はしていない。
- 系統Aの全コマンドをモデル化していない。0036 の契約対象は数値的な主要 FX/ミキサーパラメータ 5 成分に限定。
- `apps/ml-worker` への接続は未実装。タスク境界に従い本タスクでは ml-worker コードを変更していない。

## 引き継ぎ

0039 では `audio_features` の 18 次元を ml-worker 側で同じ順序に組み立て、`fx_parameters` 5 次元を受け取ってコマンド生成に接続する。契約定義は `training/contract.py` と `training/README.md` を正とする。

