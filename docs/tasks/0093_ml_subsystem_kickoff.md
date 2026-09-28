# 0093 ML サブシステム着手準備（キックオフ）

## 目的

外部設計書（Personal Knowledge Base の `ml-training-plan` / `ml-system-design`）が定める 3 部品（Planner、Mix Predictor、MIDI Generator）の実装に着手する前に、設計書が「未照合」として留保した前提を実コードと照合する。照合結果から着手順序を補正し、ローカルの学習環境を用意する。

このタスクではモデルを学習しない。照合、ベースライン実測、環境構築、データ生成器の不具合修正までを行う。

## 1. 実コードとの照合結果

根拠の詳細は `docs/ai/handoffs/0093/`（ローカルのみ）にある調査報告を参照する。以下はコーディネーターが主要箇所を再確認した事実である。

### 1.1 Mix Predictor（`training/`、`crates/float-datafactory`、`crates/float-tools`）

| 設計書の前提 | 実コード |
| --- | --- |
| 18 特徴は音響特徴である | 9 次元は定数か重複である。`input_sample_rate_hz` と `analysis_before_sample_rate_hz` は同値で、`input_length_samples` と `analysis_before_frames` も同値である。`generator_frequency_hz` は学習時にしか値を持たず、runtime（`crates/float-tools/src/api.rs` `extract_model_features`）では常に 0 である。音源が 2048 sample（約 43 ms）しかなく LUFS のゲート窓（400 ms）に満たないため、LUFS 2 次元は常に -120 になる。 |
| パンは左右差の特徴から推定できる | 解析（`float_dsp::analyze_interleaved`）は mono に downmix してから行う。左右差を表す特徴は存在しない。 |
| 教師ラベルは「基準 − 摂動」の補正量である | 教師ラベルは、変更前の音に対してランダムに適用した Command の値そのものである。Command は入力音と独立にサンプリングされるため、入力から教師ラベルを推定することは原理的にできない。 |
| 学習素材は音楽 stem である | 音源は単音の sin 波で、1 track・1 clip・`float.eq` の構成である。実素材で学習した実績はない。 |
| クリップゲインは凍結できる | runtime はクリップゲインとトラック音量の両方を Command 化する（`api.rs` の propose 経路）。 |

**ベースライン実測（seed 1000〜2999 の 2000 pairs、学習 1600 行・holdout 400 行）。** 現行の線形回帰の holdout MAE は、5 出力すべてで train 平均の予測と同等か、それより悪い（MAE / baseline MAE = 1.00〜1.10）。教師ラベルが非ゼロの行に限っても比率は 0.99〜1.00 である。比較のため変更後の特徴を入力にすると、track volume の比率は 0.46、clip gain は 0.63 まで下がる。したがって入力に摂動後の音を与えれば、音量系の補正は学習可能である。一方、パンは変更後の特徴を与えても比率 1.00 のままである。これは downmix のため観測できないことと整合する。

**結論。** 設計書の「18 特徴のまま MLP に置き換えて非線形化の効果を測る」という手順は成立しない。比較対象の線形回帰が何も学習していないためである。先にデータ生成を逆問題の形（基準設定と摂動設定で同一素材をレンダーし、摂動後の音の特徴から基準との差分を予測する）へ作り直す必要がある。

### 1.2 Planner（`apps/desktop/src-tauri/src/ai_planning.rs`、`ai_provider.rs`、`commands.rs`）

| 設計書の前提 | 実コード |
| --- | --- |
| 局所参照名（ref）を新たに導入する | 導入済みである。snapshot は `track_1` 形式の ref を渡し、`handles.tracks` で `TrackId` へ解決する。未知の ref は compiler がエラーにする。新規トラックの ID はサーバーが `Uuid::new_v4()` で払い出す。 |
| 短縮スキーマを新たに作る | route 別スキーマ（Mix、MidiTrack、Effect、AudioClip、SongStructure、SongPart）が既にある。Mix は `track_ref` に対する gain_db、pan、mute、solo と、`clip_ref` に対する gain_db に限られる。EQ は Effect route で扱う。 |
| 明示的な操作は Planner から直接 Command にする | 9a3d049 で、数値を含む相対 gain 変更は LLM を経由しない決定的 planner が扱う。出力は plan → compile → `propose_ai_batch`（Draft）の順で処理される。pan と EQ には同等の経路がない。 |
| prefill、推論、parse、検証の時間を工程別に計測する | provider の総所要時間と token 数（`AiGenerationTelemetry`）、context と schema のバイト数だけを取得している。prefill と生成の分離、compile と `propose_ai_batch` の時間は計測していない。 |
| 構造化出力 | LM Studio の Responses API を使う。function tool `propose_commands` に JSON Schema を与え、`tool_choice: required` で呼び出す。`reasoning.effort: none` を指定する。 |

**結論。** 設計書の第 1 段階の中心だった ref と短縮スキーマは実装済みである。残っている作業は二つある。一つは工程別の計測、もう一つは比較可能な評価セット（`scripts/ai_partner_accept.py` の 10 シナリオを拡張したもの）である。

### 1.3 MIDI Generator（`crates/float-core`）

- 時間分解能は `TICKS_PER_QUARTER = 960_000` である（UI の 960 は表示用）。`TempoMap` は区分定数で、Constant 以外のカーブは持てない。拍子は `MeterMap` で変更できる。
- ノート操作は `AddNotes`、`DeleteNotes`、`MoveNotes`、`ResizeNotes`、`SetNoteVelocity` で行う。`ReplaceNotes` はない。Core は key の値域（0〜127）を検証しない。velocity は 0 を拒否するが、上限 127 は検証しない。ノート数の上限は AI 経路（1 track あたり 1〜2048）にしかない。
- 現在の全曲生成（`generate_staged_song`）では、LLM がトラックごとに JSON のノート配列を直接出力し、各トラックのリクエストは直列に処理される。16 小節 4 トラックの生成は 300 秒でも 600 秒でも timeout した（`docs/reports/2026-09-22_ai_partner_audit_remediation.md`）。
- SMF の import/export はない。依存にあるのは `midir`（機器 I/O）だけである。
- 生成器を差し込む位置は、Core の `Note` / `MidiClipContent` へ変換する adapter で Batch を組み、`facade.propose_ai_batch` に渡す箇所である。

## 2. このタスクで行った下準備

1. **data-factory の不具合修正。** 1 つの batch に TrimClip が 2 回含まれ、後の方が長いと、`TrimOutOfBounds` で一括生成全体が停止していた（seed の約 1.1%）。サンプラーが現在の clip 長を追跡するように修正した。RNG の消費順は変えていないため、以前から有効だった seed は同一の batch を再現する。回帰テストとして `sampled_trims_never_lengthen_the_clip_within_a_batch` と `generate_pair_succeeds_for_seeds_with_consecutive_trims` を追加した。
2. **研究用 Python 環境。** `training/requirements-ml.txt`（torch、mlx、mlx-lm、transformers ほか。版を固定）と `/ml_venv/`（gitignore 対象）を用意した。CI は従来どおり `training/requirements.txt` だけを使う。
3. **環境チェック。** `ml_venv/bin/python -m training.ml_env_check` を追加した。MPS、MLX の GPU、ORT の provider、LM Studio のモデル一覧、空き容量を読み取り専用で確認する。PyTorch MLP（18→64→64→5）を ONNX（IR 10、opset 17）へ書き出して onnxruntime で実行し、最大誤差 2.2e-8 を確認した。

## 3. 補正後の着手順序と受け入れ条件

### 段階 1・2：Mix Predictor v2（完了、ADR-0093）

- 実施した内容：
  - データ生成を逆問題の形に作り直した（`data-factory mix-restore`）。7 クラスの手続き音源（4 秒）を使い、クラス別の基準ラウドネスに正規化する。摂動は Command として `render_draft` でレンダーし、教師ラベルには摂動の符号反転を使う。
  - 特徴量を 14 次元の v2 として定義し直した（`float_dsp::mix_features`）。学習時と runtime で同じ関数を使う。左右差の特徴を追加し、定数や重複の次元は除いた。
  - runtime（`propose_fx_chain`）は、対象トラックを solo にした dry-run のレンダーから特徴を取る。出力は現在値に対する相対補正として適用する。クリップゲインは出力しない。worker は入力幅を ONNX の宣言から検証する。
- 計測結果（20,000 行、holdout 4,000 行、音源単位で分割、MAE / baseline MAE）：MLP は volume 0.40、pan 0.03。線形回帰は volume 0.51、pan 0.12。受け入れ条件（volume 0.6 以下、pan 0.8 以下）を満たした。
- 当初の計画から変更した点：EQ の補正は runtime で適用しない。`float.eq` は one-pole のなだらかなシェルフで、+6 dB の変更で帯域エネルギーは約 1.2 dB しか動かない。一方、同じクラスでも音色の個体差は EQ の変化量を大きく上回る。そのため単一トラックの音からは EQ のずれを識別できない（ratio 0.93〜0.94）。検討した代替案と却下した理由は ADR-0093 に記録した。

### 段階 3：Planner の計測と評価セット（段階 1・2 と並行できる）

- `AiGenerationTelemetry` に compile と `propose_ai_batch` の時間を追加する。LM Studio の応答に TTFT などの内訳があれば、それも記録する。
- `scripts/ai_partner_accept.py` の fixture を拡張し、Mix の指示文（対象の選び方、方向、数値、曖昧さ）と期待する差分を組にした評価セットを作る。
- 受け入れ条件：現行モデルで評価セットを 1 周実行し、route 一致率、意味的成功率、p50 / p95 の所要時間を JSONL に記録する。

### 段階 4：Planner 用小型モデルの比較（段階 3 の後）

- 設計書の 4 条件で比較する。4B 級の候補（`Qwen3-4B-Instruct-2507` など）の重みはまだローカルにない。取得するかどうかはユーザーが判断する。
- LoRA の学習は、未学習の小型モデルで目標を満たせなかった場合に限って行う。

### 段階 5：MIDI Generator

- 生成器共通のノート IR と、Core の `Note` へ変換する adapter を作る。key 0〜127、velocity 1〜127、clip の範囲、ノート数の検証はこの境界で行う。まずルールベースの比較器（ベースとドラム）を Draft 経路に接続する。
- AMT（`stanford-crfm/music-small-800k`）の検証は、Python の別プロセスで行う。SMF を経由せず、ノート列を JSON で受け渡す。

## 4. ユーザーの判断が必要な事項

- 小型 LLM と AMT の重みのダウンロード（数 GB）。
- 学習素材（MUSDB18-HQ、MedleyDB、Lakh MIDI）の利用区分。研究用と配布用を分けて管理するかどうか。
- Colab の CU の実際の付与状況（設計書の未確認事項）。段階 1〜3 は Mac だけで実行できる。
