# 0051b クローズアウト報告

## 結果

0051 の受け入れテストで不足していた部分を追加した。既存の clippy の警告2件と、rustfmt の差分を、挙動を変えずに解消した。指定された検証はすべて成功した。

## 修正内容

- `crates/float-core/src/command.rs`
  - `LegatoNotes` の入れ子の `if` を、同じ意味の単一の条件にまとめた。
  - `SetClipColor` の入れ子の `if let` と `if` を let-chain にまとめた。
  - `cargo fmt` で、0051 の実装の差分全体を整形した。
- `apps/desktop/src/Timeline.tsx`
  - 0051 の差分に含まれる行末の空白を除去した。

## 追加した受け入れテスト

### float-core

新規の `crates/float-core/tests/command_vocabulary_0051.rs` に、次のテストを加えた。

- 12種すべての新しい Command について、実際のプロジェクトの状態を使い、次を確認する。apply → 期待する状態の確認 → undo で直前の Project と完全に一致すること → redo で適用後の Project と完全に一致すること。
  - `DuplicateClip`
  - `SetClipMuted`
  - `SetClipColor`
  - `AddMarker`
  - `MoveMarker`
  - `RenameMarker`
  - `DeleteMarker`
  - `QuantizeNotes`
  - `TransposeNotes`
  - `HumanizeNotes`
  - `LegatoNotes`
  - `SetClipReversed`
- `HumanizeNotes` の決定性：
  - 同じ seed（`123`）なら、Project が完全に一致する。
  - 異なる seed（`123`、`456`）なら、結果は異なる。
- `schemars::schema_for!(Command)` で生成される公開の JSON Schema に、12種すべての snake_case の discriminator が含まれる。

### float-engine

`crates/float-engine/tests/engine_service_flow.rs` の、既存のワーカープールを有効にした統合テストを拡張した。

- `SetClipReversed` を適用すると、オフラインの出力は入力のランプの逆順になる。
- `SetClipMuted` を適用すると、オフラインの出力は全サンプルで無音になる。
- 各編集の後、`render_current` のオフライン出力と、`WorkerPoolConfig` で生成した RT processor を `NullBackend` の callback で処理した出力が完全に一致する。
- 後続の既存の編集の検証へ影響しないように、ミュートとリバースを解除した状態も、同じ経路で同期を確認する。

### float-persist

`crates/float-persist/tests/persistence.rs` に、旧形式を読み込むテストを加えた。

- 現行のスナップショットから、ルートの `markers` を取り除く。
- 全クリップから `muted`、`color`、`reversed` を取り除く。
- デシリアライズが成功し、markers は空、クリップの属性は `false`、`None`、`false` になる。

## 修正時の経緯と発見事項

- 追加したテストのうち、`SetClipReversed` の fixture に MIDI のクリップを指定していたため、`IncompatibleTrack` で失敗した。仕様に合わせ、オーディオのクリップの fixture へ修正した。原因はテストの fixture の誤りであり、実装のバグではない。
- 追加したテストでは、新しい実装のバグは見つからなかった。0051 の実装の挙動は修正していない。
- 既存の clippy の警告2件は、修正前に再現していた。上記の条件式のまとめの後、`-D warnings` で成功する。

## 検証の結果

実行日：2026-07-12（Asia/Tokyo）

| コマンド | 結果 |
|---|---|
| `cargo build` | 成功 |
| `cargo clippy --workspace -- -D warnings` | 成功（warning 0） |
| `cargo fmt --check` | 成功 |
| `cargo test` | 成功（通常の実行の対象は全件成功。明示的に ignore されている既存の負荷計測の3件は実行していない） |
| `apps/desktop`：`npx tsc -b` | 成功 |
| `apps/desktop`：`npm run build` | 成功 |
| `apps/desktop`：`npx vitest run` | 成功（10ファイル、37テスト） |

追加したテストは個別にも実行した。float-core の3件、float-persist の後方互換の1件、float-engine の統合の1件が、いずれも成功した。

## 結論

0051b で求められていた、lint の修正、受け入れテストの補完、全検証、結果の記録を完了した。未解決の事項はない。
