# 0051b: 編集言語コマンドの回帰テスト

[タスク0051](0051_command_vocabulary_expansion.md)で追加するCommand群について、適用・Undo・Redo、決定性、音声反映、旧project互換、公開schemaを検証する。

## 検証対象

- 12種のCommandそれぞれでapply → Undo（完全復元）→ Redoを確認する。`crates/float-core/tests/`の既存CommandBus testに従う。
- `HumanizeNotes`は同じseedで同じ結果、異なるseedで異なる結果になる。
- `SetClipMuted`と`SetClipReversed`の音声反映をoffline renderとworker pool有効のRT経路で確認する。
- marker、clip muted/color/reversed fieldを持たない旧project JSONを読み込める。
- `PublishedCommandSchema`由来のJSON Schemaに12種のCommandが含まれる。

実装の不具合が見つかった場合は必要最小限を修正し、回帰testを追加する。修正前後の状態を曖昧にせず、testで再現可能にする。

## 受け入れ条件

- 上記すべての回帰testが存在し、通過する。
- `cargo build`、`cargo clippy --workspace -- -D warnings`、`cargo fmt --check`、`cargo test`が通る。
- desktopを変更した場合は`npx tsc -b`、`npm run build`、`npx vitest run`も通る。

検証記録は`docs/reports/0051b_closeout_report.md`に保存する。
