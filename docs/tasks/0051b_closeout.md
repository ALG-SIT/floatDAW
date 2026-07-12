# 0051b: 0051 クローズアウト — lint修正と受け入れテストの完全化

担当: Codex。0051(編集言語拡充、Antigravity実装)のクローズアウト。
**実装本体は完成している。壊さないこと。ゲートは「0051 の受け入れ条件のテストが全て存在し全て通ること」。**

## 現状(Claude検証済み)

- `cargo build` / `cargo test` / `npx tsc -b` / `npx vitest run` / `npm run build`: 全て緑。
- `cargo clippy --workspace -- -D warnings`: **失敗2件**(command.rs:1791 と 1949 の collapsible if)。
- `cargo fmt --check`: **差分あり**(command.rs ほか)。
- 実装レポート: docs/reports/0051_command_vocabulary_expansion_report.md(参照)。
- タスク仕様: docs/tasks/0051_command_vocabulary_expansion.md(参照)。

## やること

1. clippy 2件と fmt を修正(挙動変更禁止)。
2. 0051 受け入れ条件のうちテストが欠けているものを追加する。確認した不足:
   - 12種の新Command それぞれの apply → undo(完全復元)→ redo テスト
     (既存 command_bus のテスト流儀 crates/float-core/tests/ に従う)。
   - HumanizeNotes 決定性: 同一 seed → 同一結果、異なる seed → 異なる結果。
   - SetClipMuted / SetClipReversed がオフラインレンダーと **ワーカープール有効の RT 経路**の両方で
     音に反映される統合テスト(crates/float-engine/tests/engine_service_flow.rs の流儀。
     0050 で確立したワーカープール有効テストを参照)。
   - 旧形式プロジェクト(markers 無し・クリップに muted/color/reversed 無しの JSON)の
     読込後方互換テスト(float-persist)。
   - MCP 公開スキーマ(PublishedCommandSchema 由来の JSON Schema)に新Command 12種が
     全て含まれることを検証するテスト(float-core または float-tools)。
3. テスト追加で実装バグが見つかった場合のみ最小修正し、red→green をレポートに記録。

## 検証(全部実行し、結果をレポートに記載)

- `cargo build` / `cargo clippy --workspace -- -D warnings` / `cargo fmt --check` / `cargo test`
- `apps/desktop`: `npx tsc -b` / `npm run build` / `npx vitest run`

## レポート

`docs/reports/0051b_closeout_report.md` に追加テスト一覧・発見バグと修正・検証結果をまとめること。
