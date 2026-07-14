# 0070 拍子記号の変更 (メーターマップ) — core/engine (+最小UI)

担当: Codex (gpt-5.6-sol, high) / 設計責任: Fable
前提: 0068a マージ済 HEAD。計画: docs/float_daw_phase6_5_plan.md。

## 目的
プロジェクト単一値だった拍子記号を、タイムライン上で変更可能な**メーターマップ**へ拡張する。
既存のテンポマップ (0053: SetTempo + AddTempoChange/MoveTempoChange/SetTempoChangeBpm) の
設計を**忠実に鏡写し**して実装する。全DAW標準機能。

## 背景 (Fable 確認済み)
- `TimeSignature{numerator,denominator}` は project.rs:262、ProjectMeta 単一値 (project.rs:300)。
  編集コマンド無し。
- テンポは map 化済: `SetTempo`(origin) + `AddTempoChange/MoveTempoChange/SetTempoChangeBpm`
  (command.rs:692-732 付近)。TempoMap が project.rs にある。**これがメーターマップの雛形**。
- engine は time_signature を graph.rs:721/793・runtime.rs:439 で bar/grid 算出に使用。
- persist SCHEMA_VERSION=6、MCP COMMAND_SCHEMA_VERSION=11 (現行値を確認して +1)。

## 実装方針 (Fable 決定: テンポマップに揃える)
1. `MeterMap` (または TimeSignatureMap) を TempoMap と同型で導入 (origin 拍子 + 位置付き変更列)。
   ProjectMeta の単一 time_signature を map の origin へ移行 (後方互換)。
2. コマンド: `SetTimeSignature`(origin) + `AddMeterChange`/`MoveMeterChange`/`SetMeterChangeValue`
   をテンポ系の undo/diff/capability/検証規約に合わせて追加。denominator は 2 の冪のみ (既存検証流用)。
3. engine: bar/beat グリッド算出を map 参照へ変更 (runtime/graph の time_signature 利用箇所)。
   小節線・メトロノーム拍のカウントが変更点で切り替わること。
4. persist SCHEMA_VERSION +1 (単一 time_signature → origin のみの map への移行 + 回帰テスト)。
   MCP COMMAND_SCHEMA_VERSION +1 (新コマンド schema + 回帰)。
5. **UIは本タスク対象外** (フォローアップ)。apps/desktop は変更しない (0068b と並行のため)。
   読み取り用 facade/API の追加のみ可。

## 対象外 / 変更禁止
- **apps/desktop (UI) は一切変更しない** (0068b が並行で PianoRoll/locales を編集中)。
- 位置付きメーター変更のUI全般。0068/0071 の領域。テンポマップ自体のロジック変更。

## 受け入れ条件 (中核が閉じないと partial=失敗)
1. メーターマップに拍子変更を追加でき、**engine の小節/拍グリッドが変更点で切り替わる**
   (数値テスト: 例 4/4→3/4 で小節長サンプル数が変わる)。
2. 旧プロジェクト(単一 time_signature)の後方互換ロード移行テストが緑。
3. `cargo build && cargo clippy --workspace -- -D warnings && cargo fmt --check &&
   cargo test` 全緑、RT alloc 0。MCP schema +1、回帰更新。
4. 最小UIを追加した場合 `npx tsc -b && npm run build && npx vitest run` 全緑。

## 運用ルール
- cargo (と UI 変更時は tsc/vitest) を自分で実行しログ報告。
- 既存の未コミット変更を壊さない。無関係変更なし。commit/push/reset/clean しない。
- 終了時 docs/reports/0070_time_signature_meter_map_report.md を規約形式で作成。
