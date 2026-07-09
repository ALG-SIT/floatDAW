# タスク0036: Phase 5 audio-to-parameter 訓練パイプライン → ONNX

担当: **Codex**。設計書 §9.3 退路b(系統A合成データで audio-to-parameter モデルを訓練、LLM2Fx-Tools 型。データ工場が既にあるため着手障壁は低い)。前提: 系統A データセット = `crates/float-datafactory`(`SynthesisPair` JSONL, `persistence.rs`)。ml-worker 推論側 = 0027 の ort(`apps/ml-worker`)。

## 0. スコープと境界(厳守)

系統A(必要なら 0035 の統一 JSONL も)を入力に、**audio-to-parameter モデル(入力実測特徴 → Fx パラメータ)を訓練し、ml-worker が読める ONNX を出力する Python 訓練ハーネス**を新規 `training/` ディレクトリに作る。**既存 Rust crate を一切改変しない**(新規ファイルのみ)。別エージェントが float-datafactory を並行で触るので、そこも触らない(データセット JSONL は既存 `SynthesisPair` スキーマを読み取るだけ。テスト用データは自前で合成 or datafactory 産物を使う)。

**核:**
1. `training/`(Python)に、系統A JSONL(`SynthesisPair`: 入力 SignalInfo/実測、適用 batch=パラメータ、出力実測)を読み、**入力実測特徴 → パラメータ**の回帰モデルを訓練するハーネス。
2. 訓練済みモデルを **ONNX にエクスポート**し、ml-worker(ort)が読める入出力仕様(固定次元テンソル)にする。0027 の fixture ONNX と同様に ort でロード可能なこと。
3. **smoke train**: 合成/少量データで end-to-end(データ読み込み → 訓練 → ONNX 出力 → onnxruntime で推論して有限値)を1コマンドで通す。品質は本タスク対象外(将来、実データ量で改善)。

## 1. 現実的な割り切り・技術選定

- 軽量に保つ: 重い依存を避け、`scikit-learn` + `skl2onnx`、または最小 PyTorch MLP + `torch.onnx.export`、または numpy 線形回帰を `onnx` で直接構築、のいずれか(agy/Codex 判断、web 調査可)。`pip install --break-system-packages` 可。
- 依存・実行手順を `training/README.md` に明記。再現用に requirements を固定。決定的(seed 固定)。
- モデル入出力の次元・特徴の順序を**仕様として文書化**(0039 が ml-worker で消費する契約)。
- `apps/ml-worker` は 0027 の Ep/session 経路で任意 ONNX をロードできる設計。**本タスクでは ml-worker コードを変更しない**(0039 で接続)。ONNX が ort で読めることの確認は training 側の onnxruntime smoke で行う。

## 2. 不変制約

- 変更範囲: 新規 `training/` のみ。既存 Rust crate・ml-worker・Cargo は変更しない(`git status` が training/ + 報告書のみ)。
- 決定性(seed 固定)。smoke が CI 的に短時間で通ること(数百サンプル・小モデル)。
- 生成物(ONNX/中間データ)は巨大コミットを避ける。小さな fixture のみ。大きな成果物は .gitignore 追記可(training/ 配下)。

## 3. 成果物

- `training/`(データローダ / 訓練 / ONNX エクスポート / smoke スクリプト / README / requirements）。
- テスト/smoke: `python training/smoke.py`(または pytest)で 読み込み→訓練→ONNX→onnxruntime 推論 が通る。合成データ生成も含む。
- 報告書 `docs/reports/0036_phase5_training_pipeline.md`(ステータス・手順・モデル入出力仕様(0039 契約)・検証結果・未達正直列挙(品質・実データ)・引き継ぎ)。

## 4. 受け入れ条件

1. 系統A(または合成)データfrom JSONL を読み込める。
2. 訓練が走り ONNX を出力する。
3. 出力 ONNX を onnxruntime でロードし推論して有限値(ml-worker 互換の入出力仕様)。
4. seed 固定で決定的、smoke が短時間で PASS。
5. 既存 Rust crate/ml-worker/Cargo 非改変(`git status`)。
6. `cargo build/test/clippy/fmt --workspace` が引き続き PASS(training/ は Rust ビルドに影響しないこと)。

## 5. 報告書書式

冒頭ステータス。手順(セットアップ/実行)。モデル入出力仕様(0039 が読む契約)。検証結果。未達(品質・実データ量)。引き継ぎ(0039 で ml-worker へ接続)。作業完了後コミットしないこと。報告書必須。web 調査可。
