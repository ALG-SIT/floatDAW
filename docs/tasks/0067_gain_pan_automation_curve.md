# 0067 トラック gain/pan オートメーション + カーブ形状 (core/engine/persist/schema/MCP)

担当: Codex (gpt-5.x-sol, high) / 設計責任: Fable
設計書: `docs/design/0067_gain_pan_automation_curve.md` (本タスクの正典。忠実に実装せよ)

## 目的
オートメーションの対象を「プラグインパラメータのみ」から「トラックの Volume/Pan」へ
拡張し、点ごとのカーブ形状 (Linear/Hold/Bezier) をデータモデルとエンジンに実装する。
「人間とAIが同じ編集言語を共有する」理念の中核となる語彙拡張。

## 背景 (Fable 確認済みの現状)
- `AutomationTarget` (crates/float-core/src/project.rs:761) はプラグイン専用構造。
- `AutomationPoint` は `at/value` のみ。`SetAutomationCurve` は `point_count` の
  Phase 0 プレースホルダ (command.rs:806)。
- エンジン compile (crates/float-engine/src/graph.rs:376-417) は lane を processor param
  にのみバインド。`value_at` (graph.rs:2023) は線形補間固定。ミキサーのフェーダー/パン
  適用は graph.rs:1752 付近。`db_to_gain` は graph.rs:2369。
- MCP `COMMAND_SCHEMA_VERSION=8` (crates/float-tools/src/schema.rs:10)、
  persist `SCHEMA_VERSION` (crates/float-persist)。

## 実装対象 (設計書 §2-§5 を実装)
1. `AutomationTarget` を enum 化: `Plugin{..}` / `TrackFader{track}` / `TrackPan{track}`。
   旧データ(tag無し)を `Plugin` として読むカスタム後方互換 Deserialize + Default 維持。
2. `AutomationPoint.curve: CurveShape` (Linear/Hold/Bezier{tension})、`#[serde(default)]`。
3. `SetAutomationCurve` を `{ target, point_index, curve }` へ実体化 (undo=旧curve復元)。
   `AddAutomationPoint` に `curve: Option<CurveShape>` (default Linear) を追加。
4. target 文字列規約追加: `track:<uuid>:fader` / `track:<uuid>:pan` の解決
   (command.rs の resolve_* 群)。既存プラグイン target 規約は不変。
5. エンジン: `value_at` にカーブ補間 (RT安全な cubic_ease、alloc0/NaN不生成)。
   TrackFader/TrackPan 用の per-track automation バインドを追加し、ミキサーの
   gain/pan 適用点で rendered_value(sample) を用いる。既存パン則を再利用。
6. persist SCHEMA_VERSION +1、移行テスト。MCP COMMAND_SCHEMA_VERSION 8→9、schema更新。

## 対象外 / 変更禁止
- UI (apps/desktop) は本タスクでは変更しない (読み取りAPIの追加は可)。UI は別途。
- 0068-0072 の領域、センド(0065)・サイクル(0064) のロジック変更。
- write automation の UI トリガ整備 (read 再生が必須、write は機構配線のみ)。

## 守るべき内部契約
- 全操作は Command 経由。undo/redo/diff/capability を既存 automation と同一クラスで維持。
- RT スレッドで alloc 0。atomic 機構 (write_state/manual_value) を踏襲。
- 旧プロジェクトの後方互換ロード (curve無し→Linear、旧target→Plugin) を必ず保証。

## 受け入れ条件 (中核が閉じないと partial=失敗扱い)
1. トラック Volume/Pan にオートメーション点を追加→**再生で音量/定位が時間変化**
   (数値/レンダリングテスト)。
2. Linear/Hold/Bezier が value_at に反映 (単調性・端点・Hold ステップの数値テスト)。
3. 旧プロジェクト後方互換ロードの移行テストが緑。
4. `cargo build && cargo clippy --workspace -- -D warnings && cargo fmt --check &&
   cargo test` 全緑、RT alloc 0 維持。
5. MCP COMMAND_SCHEMA_VERSION=9、schema 回帰テスト更新。

## 実行すべき検証
- `cargo build` / `cargo clippy --workspace -- -D warnings` / `cargo fmt --check` /
  `cargo test` を実行しログを報告。
- 追加した数値テスト (カーブ補間・トラック automation 再生・移行) の結果を明示。

## 運用ルール
- 既存の未コミット変更を壊さない。無関係な変更をしない。
- 勝手に commit/push/reset/clean しない (コミットは Fable が実施)。
- 終了時に `docs/reports/0067_gain_pan_automation_curve_report.md` を作成
  (使用モデル/実施内容/設計判断/変更ファイル/実行コマンド/テスト結果/残課題/
  git status --short 要約/git diff --stat 要約)。
