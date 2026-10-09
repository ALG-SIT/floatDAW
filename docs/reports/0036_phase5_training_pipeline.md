# Phase 5 audio-to-parameter 訓練パイプライン

ステータス: 実装完了。変更は `training/` の新規追加のみで、既存の Rust crate、`apps/ml-worker`、Cargo 設定には変更がない。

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

## モデル入出力仕様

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

ターゲットは `command_batch.commands` の `SetClipGain`、`SetTrackParam(Volume/Pan)`、`SetEffectParam(low_gain_db/mid_gain_db)` から抽出する。該当するコマンドがない成分は中立値 `0.0` とする。

## 検証結果

- `python training/smoke.py` は、synthetic `SynthesisPair` JSONL の生成、JSONL の読み込み、deterministic ridge linear regression による学習、ONNX へのexport、`onnxruntime` の CPU 推論までを実行し、出力が有限値であることを確認する。
- `pytest training/test_smoke.py` は、同じ end-to-end の流れを pytest fixture として検証する。
- ONNX は opset 13、IR version 10 で、入力と出力の次元は固定である。`onnxruntime.InferenceSession` でファイルを読み込める。

## 未達・対象外

- 品質評価は対象外である。現状は小型の線形回帰であり、実データの量や分布に対する精度は保証していない。
- 系統Aの全コマンドはモデル化していない。契約の対象は、数値的な主要 FX/ミキサーパラメータの 5 成分に限る。
- `apps/ml-worker` への接続は未実装で、ml-worker のコードは変更していない。

## 後続への引き継ぎ

後続の作業では、`audio_features` の 18 次元を ml-worker 側で同じ順序に組み立て、`fx_parameters` の 5 次元を受け取ってコマンドを生成する。契約の定義は `training/contract.py` と `training/README.md` を正とする。
