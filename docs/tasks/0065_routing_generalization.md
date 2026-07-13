# 0065 ルーティング一般化 (Bus→Bus 多段センド + pre/post fader)

## 目的
現状センドは Track→Bus の1段のみで、Bus から別 Bus へのセンドができない。
また全センドがポストフェーダー固定である。これを一般化する。

## 背景 (Claude調査済みの現状)
- 0061 で「センド合算→Bus processors→mix」の正順化と Master チェーン適用が実装済み
  (コミット da8068 付近、docs/reports/0061_engine_audit_fixes_report.md 参照)。
- センド定義は `crates/float-core/src/project.rs`、コマンドは `UpsertSend` /
  `RemoveSend`。エンジン側コンパイルは `crates/float-engine/src/graph.rs`。
- pre_fader フィールドは存在しない (grep 済み)。

## 実装対象
1. **Bus→Bus センド対応**: トラック/バスの依存関係をトポロジカルソートして処理順を
   決定。循環 (A→B→A) は `CommandError::RoutingViolation` で拒否 (コマンド適用時点で
   検出。エンジンに到達させない)。
2. **pre/post fader 選択**: Send に `pre_fader: bool` (default false = 従来挙動) を追加。
   - スキーマバージョンを上げ、旧プロジェクトのマイグレーション (pre_fader=false) を
     実装。既存プロジェクトの読み込みがビット一致で不変であることの回帰テストを追加
   - UpsertSend コマンドの serde 互換: 省略時 false
   - エンジン: pre_fader センドはフェーダー/ミュート前の信号をタップ
     (0061のポストフェーダースクラッチ再利用と同様、二重レンダリング禁止)
3. facade のスナップショット (`apps/desktop/src-tauri/src/facade.rs`) に pre_fader を
   露出 (UIは本タスクでは変更しない)
4. MCP command schema のバージョン更新 (既存の schema 管理規約に従う)

## 変更可能範囲
- `crates/float-core/`, `crates/float-engine/`, `crates/float-tools/` (schema),
  `apps/desktop/src-tauri/src/facade.rs` (露出のみ)
- **変更禁止**: `apps/desktop/src/` 全域 (並行タスク0062が編集中)。UI変更は後続タスク。

## 受け入れ条件 (全て必須)
1. Track→BusA→BusB→Master の多段構成で音声が正しく流れる音声パステスト
2. 循環センドがコマンド適用時に RoutingViolation で拒否されるテスト
3. pre/post それぞれのタップ位置が正しいことの数値テスト (ゲイン変更がpreセンドに
   影響しないこと)
4. 旧スキーマプロジェクトの読み込み回帰テスト (ビット一致 or 等価性検証)
5. RTコールバック内 alloc 0 の維持 (既存の検証手法に従う)
6. `cargo build && cargo clippy --workspace -- -D warnings && cargo fmt --check &&
   cargo test` 全緑

## 禁止事項
- 勝手な commit / push / reset / clean
- `apps/desktop/src/` への変更 (絶対禁止、並行エージェントが作業中)
- 既存の未コミット変更 (docs/ 配下の新規ファイル等) の削除・変更

## 終了時
`docs/reports/0065_routing_generalization_report.md` に、使用モデル、実装内容、
設計判断 (トポロジカルソートの実装位置、スキーマ移行方針)、変更ファイル一覧、
テスト結果、残課題、`git status --short` と `git diff --stat` の要約を記載すること。
