# モデルの訓練とONNX出力

このディレクトリは、データ工場のJSONLからモデルを訓練し、ONNXへ出力して`onnxruntime`で検査するPythonパイプラインである。

## Mix Predictor v2

v2は`MixRestorePair`を読み、変化させたsoloトラックを元へ戻す補正量を推定する。特徴量の順序、教師ラベル、metadata、データの契約は[ADR-0093](../docs/adr/0093-mix-restore-contract-v2.md)に定める。ONNXの入力は`mix_features` `[N,14]`、出力は`mix_correction` `[N,4]`である。標準化をグラフ内に含め、batch次元を可変にする。

リポジトリルートで訓練データを生成する。

```sh
cargo run --release -p data-factory -- mix-restore \
  --sources 5000 --variants 4 -o training/out/mix_restore_pairs.jsonl
```

線形モデルは`training/requirements.txt`の依存を使う。

```sh
python -m training.mix_restore_train \
  --input-jsonl path/to/mix_restore_pairs.jsonl \
  --output-onnx training/out/mix_restore.onnx \
  --model linear --report-json training/out/mix_restore_report.json
```

PyTorchのMLPを使う場合は専用環境へ依存を入れる。

```sh
uv venv ml_venv --python 3.12
uv pip install --python ml_venv/bin/python -r training/requirements-ml.txt
ml_venv/bin/python -m training.ml_env_check
ml_venv/bin/python -m training.mix_restore_train \
  --input-jsonl path/to/mix_restore_pairs.jsonl \
  --output-onnx training/out/mix_restore_mlp.onnx --model mlp
```

出力したONNXを`FLOAT_PARAM_MODEL`に設定し、`propose_fx_chain(use_model: true)`から使う。workerには`FLOAT_ML_WORKER`と`FLOAT_EMBEDDING_MODEL`も必要である。runtimeは音量とpanの補正を適用し、EQ出力は結果として報告する（ADR-0093）。

契約だけを確認する場合は`python training/mix_restore_smoke.py`を使う。`training.mix_restore_synthetic`の`write_synthetic_jsonl(path, sources=100, seed=0)`でもfixtureを作れる。

## セットアップと検証

macOSとLinuxでは、リポジトリルートから実行する。

```sh
python3 -m venv training_venv
training_venv/bin/pip install -r training/requirements.txt
training_venv/bin/python -m pytest training
```

WindowsではPowerShellから実行する。

```powershell
py -3.12 -m venv training_venv
.\training_venv\Scripts\python.exe -m pip install -r training\requirements.txt
.\training_venv\Scripts\python.exe -m pytest training
```

## 旧v1の訓練とfixture

v1は`SynthesisPair`を読み、入力音声の測定特徴からFXパラメータを推定する。`audio_to_parameters.onnx`は旧手順とfixture用に保持する。Mix Predictor v2とは入出力の契約が異なる。

```sh
python training/smoke.py
python -m training.train \
  --input-jsonl path/to/synthesis_pairs.jsonl \
  --output-onnx training/out/audio_to_parameters.onnx
```

smokeは合成データを`training/out/smoke/synthetic_pairs.jsonl`へ生成し、小さなモデルを訓練する。ONNXを出力して読み込み、推論値が有限であることを確認する。訓練は`numpy`のridge回帰で行う。`--seed`を受け付け、入力順と数値計算の依存が同じなら訓練結果は決定的である。

## v1のONNX契約

入力:

- 名前: `audio_features`
- 型: `float32`
- shape: `[1, 18]`
- 順序:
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

出力:

- 名前: `fx_parameters`
- 型: `float32`
- shape: `[1, 5]`
- 順序:
  1. `clip_gain_db`
  2. `track_volume_db`
  3. `track_pan`
  4. `eq_low_gain_db`
  5. `eq_mid_gain_db`

対象Commandのない教師ラベルは中立値`0.0`を使う。任意の解析値がない場合は`training/data.py`の既定値を使う。datafactoryの`AnalysisKind::Full`は、記載した解析特徴を出力する。
