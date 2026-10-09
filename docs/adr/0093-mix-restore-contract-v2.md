# ADR-0093: Mix Predictor v2は攪乱されたトラックを基準状態へ戻す

- 状態: 採用
- 日付: 2026-09-28
- 担当: Float DAWの保守担当者

## 背景

Task 0039で`propose_fx_chain(use_model: true)`に接続したMix Predictorは、18個のanalysis featureからクリップ gain、トラック volume、pan、EQ low、EQ midの絶対値を出力していた。Task 0093で測定したところ、学習できていないことが分かった。

- 学習labelはdata factoryがaudioと独立にランダム選択したCommand値であり、featureはCommand適用前のaudioを表す。したがってlabelは入力から決まらない。2,000 pairの検証用データ MAEは全出力でtrain mean ベースラインの1.00〜1.10倍だった。
- 18 feature中9つが定数または重複である。音源はLUFS gateの400 msより短い43 msのsine waveで、LUFS featureは両方とも常に-120だった。`generator_frequency_hz`はtraining時にだけあり、ランタイムは常に0を送っていた。
- Analysisはmonoへdownmixするため、panを観測するfeatureがない。
- ランタイムはmix全体のfeatureから一つのトラックに絶対値を適用していた。入力と出力が別の対象を表している。
- クリップ gainとトラック volumeはsignalを同じようにscaleするため、audioから両者を区別できない。

## 決定

`propose_fx_chain`のmodel経路でv1をMix Predictor v2に置き換える。契約を次のように変更する。

### 対象と出力

入力には対象トラックだけをsoloにしたdry-run レンダリングを使う。プロジェクトへコミットしない。出力はトラックを基準設定へ戻す補正値であり、現在値へのdeltaとして表す。

| index | name | 単位 |
| --- | --- | --- |
| 0 | `track_volume_db_delta` | dB |
| 1 | `track_pan_delta` | pan 単位（[-1, 1] scale） |
| 2 | `eq_low_gain_db_delta` | dB、`float.eq`の`low_gain_db` |
| 3 | `eq_mid_gain_db_delta` | dB、`float.eq`の`mid_gain_db` |

クリップ gainは出力に含めない。クリップ gainのoffsetはlevel変化としてaudioに現れ、modelはトラック volume補正で扱う。

ランタイムはトラックの現在値にvolume/pan deltaだけを加える。0.5 dB未満のvolume補正と0.05未満のpan補正は捨てる。EQ 出力は学習可能性を各training runで報告するため契約に残すが、Commandには変換しない（「EQは一つのトラックから識別できない」を参照）。

### Feature

`float_dsp::mix_features`はinterleaved stereoから14 featureを抽出する。Data factoryとランタイムは同じ関数を使うため、trainingとinferenceのfeature計算は一致する。

| index | name | 意味 |
| --- | --- | --- |
| 0 | `loudness_lufs` | channel powerを合算したgated integrated loudness（BS.1770） |
| 1 | `true_peak_dbtp` | channel間の最大値 |
| 2 | `crest_factor_db` | 両channelのpeak/RMS |
| 3–9 | `band_*_rel_db` | 7 bandそれぞれのtotal energyに対するenergy |
| 10 | `spectral_center_log2_khz` | energy-weighted log2 band center。0は1 kHz |
| 11 | `lr_balance_db` | `10·log10(P_L / P_R)`、±30でclamp |
| 12 | `lr_correlation` | normalized L·R correlation |
| 13 | `side_to_mid_db` | `10·log10(P_S / P_M)`、[-40, 20]でclamp |

7 bandは90、180、450、1000、2500、6000 Hzのone-pole low-pass splitをcascadeして作る。180 Hzと1 kHzのsplitは`float.eq` crossoverに一致する。Loudnessが-60 LUFS未満なら補正対象となる音がないため、extractorは`None`を返し、ランタイムは呼び出し側のBatchへ縮退する。

### Data

データ生成器はベース、キック、スネア、ハイハット、パッド、リード、プラックの7種類について、4秒のモノラル音源を合成する。種類ごとの基準音量に正規化し、±1.5 dBの揺らぎを加える。基準設定は音量0 dB、パン中央、EQフラットとする。

音量に±6 dB、パンに±0.7、低域と中域のEQにそれぞれ±4 dBの変化を加える。約10%の行には変化を加えない。変更はCommand Batchとして`EngineService::render_draft`でレンダリングする。ラベルには加えた変化の符号を反転した値を使う。同じ音源から複数の行を作るため、音源の乱数種ごとに訓練用と保留用のデータを分ける。記録形式はスキーマversion 1のJSONL `MixRestorePair`とする。

### Model ファイル

ONNX 入力は`mix_features` `[N, 14]` float32、出力は`mix_correction` `[N, 4]` float32である。入力標準化はグラフ内で行う。`FLOAT_PARAM_MODEL`はv2 modelを指す。ワーカーは18の固定値ではなく、読み込みしたsessionの入力 shapeとfeature lengthを照合する。

## 計測結果

5,000音源から各4行、計20,000行を生成し、音源の乱数種単位で4,000行を検証用データにした。値は`MAE / train-mean baseline MAE`であり、小さいほどよい。V1は全出力で1.00〜1.10だった。

| model | volume | pan | EQ low | EQ mid |
| --- | --- | --- | --- | --- |
| ridge（numpy） | 0.51 | 0.12 | 0.98 | 0.98 |
| MLP 14→64→64→4 | 0.40（1.08 dB） | 0.03（0.008） | 0.94 | 0.93 |

PyTorchとONNX ランタイムの出力差は2.4e-6以内だった。Rust ワーカーはsmoke modelのPython予測を再現する（`mix_restore_model_matches_python_and_rejects_wrong_width`）。

## EQは一つのトラックから識別できない

`float.eq`は一次フィルターで帯域を分けるため、帯域ゲインは広いシェルフとして作用する。パッド音源では低域を+6 dBにしても、180 Hz未満のレンダリングエネルギーは約1.2 dBしか変化しなかった。同じ音源種の自然な音色差（倍音の減衰や音高）は、EQを±4 dB変えた差より大きい。そのため、一つのトラックの音声だけでは、元から暗い音とEQで暗くした音を区別できない。

次の案を試したが採用しなかった。

- **種類ごとの中央値の音色を基準EQにする:** 緩やかなEQでは音源を十分に変えられず、約60%の音源でEQが±9 dBの上限に達した。EQ比は0.89で、音量の比は0.60に悪化した。
- **EQ perturbationを±12 dBへ広げる:** EQ ratioは約0.69へ改善したが、MAEは3.6 dBだった。大きなEQ変更がloudnessも変えるためvolumeは0.61へ悪化した。

EQ補正には、mix内の他トラックやengineerがbalanceしたstemなど、一つのトラック レンダリングに含まれない情報が必要である。それまではEQ perturbationを±4 dBに保ち、volume/pan推定がその差に過剰反応しないようにする。

## 理由

基準設定から意図的に攪乱した対象トラックを入力し、元の値との差分を教師labelとすれば、入力と出力が同じ対象を記述する。Mix全体と単一トラックの違い、絶対値と相対補正の混同をなくす。

## 影響

- V1の`audio_to_parameters.onnx`は`propose_fx_chain`に使えない。ワーカーは次元エラーで拒否し、Toolは呼び出し元のBatchを使う。V1の`training/train.py`と関連ファイルは、ワーカーIPCテスト用のfixtureとしてのみ残し、旧版扱いとする。
- Refine（22 入力、ADR-0039）は影響を受けず、V1の18-feature extractionを引き続き使う。
- プレビュー範囲が400 ms loudness gateより短いとfeatureを得られず、model経路は呼び出し側Batchへ縮退する。
- 基準は一つの標準設定である。モデルは特定の音に対する「期待される」補正を推定し、唯一の正解となるミックスを決めるものではない。音源はモノラルなのでパンを観測できる。固有のステレオ幅を持つ音源では、パン推定の信頼性が下がる。
- 手続き型の音源は代替素材である。ライセンス済みのステムへ変更するとデータは変わるが、この契約は変えない。

## Stereo analyzer修正後の数値互換性（2026-10-01）

公開audio analyzerは現在、channelごとのenergy、BS.1770 K-weighting transfer function、完全なloudness window、4-phase FIR true-peak estimateを使う。この修正済み計測は、固定済み`mix-restore-v2` feature extractorとは独立している。既存v2 datasetとONNX modelは旧RBJ filterとlinear peak estimateで作られた。契約IDを変えずinference 入力だけ更新すると、modelの入力 distributionが黙って変わる。

そのためv2はprivate compatibility helper内に元の数値filterとpeak estimateを残す。Feature名`true_peak_dbtp`はlegacy peak featureであり、修正後のpublic analyzerが測るtrue peakではない。Mastering判断にはpublic analyzerを使う。修正済み計測をMix Predictorで使うには、新しい契約 ID、data再生成、新model学習、独立したtraining/inference契約検証が必要である。今回の変更では既存modelをupgradeもretrainもしない。
