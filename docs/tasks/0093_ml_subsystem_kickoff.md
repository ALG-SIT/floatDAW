# 0093 MLサブシステムの着手順と受け入れ条件

Plannerの工程別計測と評価セットを整え、その結果を基に小型モデルとMIDI生成器を比較する。Mix Predictor v2の学習契約と評価は[ADR-0093](../adr/0093-mix-restore-contract-v2.md)に定める。実コードとの前提照合とベースラインの結果は[監査レポート](../reports/0093_ml_subsystem_baseline.md)を参照する。

## 実装要求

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
