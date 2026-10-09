# タスク0028: Phase 4 系統A データ工場 — オフライン合成ペア生成ジョブ基盤 報告書

## 1. ステータス
- **進捗状態**: 完了
- **実装完了日**: 2026-07-09

---

## 2. 受け入れ条件マトリクス

| # | 受け入れ条件 | 実証テスト名 / 手順 | ステータス | 備考 |
|---|---|---|---|---|
| 1 | コマンドバッチのサンプラーが妥当なバッチを生成する | `test_batch_sampling_validity` | 合格 | `SetClipGain`、`SetFade`、`TrimClip`、`SetTrackParam`、`SetEffectParam` などの妥当なコマンドを含むバッチを生成する。 |
| 2 | オフラインでペア（入力 / バッチ / 出力）が生成される（合成信号） | `test_offline_pair_generation_e2e` | 合格 | シードごとにサイン波のテスト信号を合成し、エンジンによる非RTレンダリングとDSP解析を経てペアを生成する。 |
| 3 | バージョン付きの出力スキーマが往復（roundtrip）する | `test_schema_roundtrip` | 合格 | `SynthesisPair`（バージョン `1`）の JSON のシリアライズとデシリアライズが機能する。 |
| 4 | シードを固定すると決定的である | `test_seed_determinism` | 合格 | 同一シードから生成される UUID、信号の周波数、バッチ、レンダリングと解析の結果が完全に一致する。 |
| 5 | 既存 crate を変更しない | `git status` コマンドで確認 | 合格 | `crates/float-datafactory` と `apps/data-factory` を新規に追加し、`Cargo.toml` / `Cargo.lock` にワークスペースメンバーを追加した。既存 crate は変更していない。 |
| 6 | ワークスペースのテスト、clippy、fmt が合格する | `cargo test --workspace` <br> `cargo clippy` <br> `cargo fmt` | 合格 | 検証用のワークスペースコマンドはすべて合格する。 |

---

## 3. 追加・修正ファイル一覧

### 新規追加
- **[`crates/float-datafactory/Cargo.toml`](../../crates/float-datafactory/Cargo.toml)**: 新規ライブラリの Cargo 定義。
- **[`crates/float-datafactory/src/lib.rs`](../../crates/float-datafactory/src/lib.rs)**: ライブラリのエントリーポイント。
- **[`crates/float-datafactory/src/persistence.rs`](../../crates/float-datafactory/src/persistence.rs)**: JSONL の読み書きヘルパーと `SynthesisPair` スキーマの定義。
- **[`crates/float-datafactory/src/sampler.rs`](../../crates/float-datafactory/src/sampler.rs)**: シード値に基づいた決定的なコマンドバッチのサンプラー。
- **[`crates/float-datafactory/src/pipeline.rs`](../../crates/float-datafactory/src/pipeline.rs)**: テスト信号の合成、非RTレンダリング、DSP解析を含む end-to-end のパイプライン。
- **[`crates/float-datafactory/tests/datafactory_tests.rs`](../../crates/float-datafactory/tests/datafactory_tests.rs)**: 結合テスト（決定性、スキーマ、サンプラーの妥当性、E2E）。
- **[`apps/data-factory/Cargo.toml`](../../apps/data-factory/Cargo.toml)**: CLI ツールの Cargo 定義。
- **[`apps/data-factory/src/main.rs`](../../apps/data-factory/src/main.rs)**: コマンドライン引数をパースし、指定された件数とシードでジョブを量産する CLI のエントリーポイント。

### 既存ファイルの変更
- **[`Cargo.toml`](../../Cargo.toml)**: `workspace.members` に `crates/float-datafactory` と `apps/data-factory` を追加。
- **`Cargo.lock`**: 上記の追加に伴う自動更新。

---

## 4. 検証コマンドの結果

### A. 結合テストの実行結果（`cargo test -p float-datafactory`）
```text
running 4 tests
test test_batch_sampling_validity ... ok
test test_offline_pair_generation_e2e ... ok
test test_schema_roundtrip ... ok
test test_seed_determinism ... ok

test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.25s
```

### B. CLI 実行によるペア量産の確認（`cargo run -p data-factory -- -c 5 -s 42 -o output.jsonl`）
```text
Generating 5 synthesis pairs starting with seed 42...
Saving pairs to "output.jsonl"
Successfully generated and saved 5 pairs.
```

---

## 5. 既知の限界
- **実コーパス未投入**: 権利をクリアした実音源の読み込みと利用は、将来の統合タスクに委ねる。現在は、シードに基づいた決定的なサイン波（合成信号）によるシミュレーションだけを行う。
- **非RTレンダリングの経路**: 既存の `EngineService` / `EngineServiceThread` API で `render_current` と `render_draft` を使い、信号を取得する。ただし、バックエンドのプラグインによっては `render_draft` の適用時に追加の遅延やリセットが必要になりうる。そのため、今回のビルトイン EQ（`float.eq`）以外へ拡張するときは挙動を確認する必要がある。

---

## 6. 未達項目
- なし。要求された機能（サンプラー、非RTレンダリング、スキーマ、永続化、CLI、決定性テスト、ワークスペースの lint への追従）をすべて実装し、検証に合格している。

---

## 7. 将来の引き継ぎ
- **実素材の投入**: 将来のフェーズで権利をクリアした音源をデータセットの元にするには、`pipeline::generate_pair` で `MediaBuffer` を静的なサイン波ではなく、WAV などの実ファイルから読み込む仕組みへ拡張する必要がある。
- **系統B（実軌跡のリファインジャーナル）との連携**: ユーザーの操作ログからリファイン履歴（系統B）を抽出し、本系統Aのサンプラーを補強する。あるいは同じスキーマを使い、実データと合成データを統合できるようにするため、パーサーの連携が必要である。
