# タスク0028: Phase 4 系統A データ工場 — オフライン合成ペア生成ジョブ基盤 報告書

## 1. ステータス
- **進捗状態**: 完了
- **実装完了日**: 2026-07-09
- **担当**: Antigravity (agy)

---

## 2. 受け入れ条件マトリクス (Acceptance Matrix)

| # | 受け入れ条件 | 実証テスト名 / 手順 | ステータス | 備考 |
|---|---|---|---|---|
| 1 | Command batch サンプラーが妥当な batch を生成する | `test_batch_sampling_validity` | PASS | `SetClipGain`, `SetFade`, `TrimClip`, `SetTrackParam`, `SetEffectParam` などの妥当なコマンドを含むバッチが生成されます。 |
| 2 | offline でペア(入力/batch/出力)が生成される(合成信号) | `test_offline_pair_generation_e2e` | PASS | シードごとにサイン波テスト信号を合成し、エンジンによる非RTレンダリングとDSP解析を経てペアを生成。 |
| 3 | 出力スキーマ(バージョン付き)が roundtrip する | `test_schema_roundtrip` | PASS | `SynthesisPair` (バージョン `1`) の JSON シリアライズ / デシリアライズが機能。 |
| 4 | シード固定で決定的 | `test_seed_determinism` | PASS | 同一シードから生成される UUID、シグナル周波数、バッチ、レンダリングおよび解析結果が完全一致します。 |
| 5 | 既存 crate 非改変 | `git status` コマンドで確認 | PASS | `crates/float-datafactory` および `apps/data-factory` の新規追加、`Cargo.toml` / `Cargo.lock` の workspace メンバー追加のみ。既存 crate は無変更。 |
| 6 | ワークスペーステスト、clippy、fmt のパス | `cargo test --workspace` <br> `cargo clippy` <br> `cargo fmt` | PASS | 全ての検証用ワークスペースコマンドが正常に PASS します。 |

---

## 3. 追加・修正ファイル一覧

### 新規追加
- **[`crates/float-datafactory/Cargo.toml`](file:///Volumes/FastSSD02/dev/floatAIDAW-wt-datafactory/crates/float-datafactory/Cargo.toml)**: 新規ライブラリの Cargo 定義。
- **[`crates/float-datafactory/src/lib.rs`](file:///Volumes/FastSSD02/dev/floatAIDAW-wt-datafactory/crates/float-datafactory/src/lib.rs)**: ライブラリのエントリーポイント。
- **[`crates/float-datafactory/src/persistence.rs`](file:///Volumes/FastSSD02/dev/floatAIDAW-wt-datafactory/crates/float-datafactory/src/persistence.rs)**: JSONL の読み書きヘルパーおよび `SynthesisPair` スキーマの定義。
- **[`crates/float-datafactory/src/sampler.rs`](file:///Volumes/FastSSD02/dev/floatAIDAW-wt-datafactory/crates/float-datafactory/src/sampler.rs)**: シード値に基づいた決定的なコマンドバッチ・サンプラー。
- **[`crates/float-datafactory/src/pipeline.rs`](file:///Volumes/FastSSD02/dev/floatAIDAW-wt-datafactory/crates/float-datafactory/src/pipeline.rs)**: テスト信号合成、非RT レンダリング、DSP 解析を含む end-to-end パイプライン。
- **[`crates/float-datafactory/tests/datafactory_tests.rs`](file:///Volumes/FastSSD02/dev/floatAIDAW-wt-datafactory/crates/float-datafactory/tests/datafactory_tests.rs)**: 結合テスト（決定性・スキーマ・サンプラー妥当性・E2E）。
- **[`apps/data-factory/Cargo.toml`](file:///Volumes/FastSSD02/dev/floatAIDAW-wt-datafactory/apps/data-factory/Cargo.toml)**: CLI ツール用の Cargo 定義。
- **[`apps/data-factory/src/main.rs`](file:///Volumes/FastSSD02/dev/floatAIDAW-wt-datafactory/apps/data-factory/src/main.rs)**: コマンドライン引数をパースし、指定された件数とシードでジョブを量産する CLI エントリーポイント。

### 既存ファイルの変更
- **[`Cargo.toml`](file:///Volumes/FastSSD02/dev/floatAIDAW-wt-datafactory/Cargo.toml)**: `workspace.members` への `crates/float-datafactory` および `apps/data-factory` の追加。
- **`Cargo.lock`**: 上記追加に伴う自動更新。

---

## 4. 検証コマンド結果

### A. 結合テストの実行結果 (`cargo test -p float-datafactory`)
```text
running 4 tests
test test_batch_sampling_validity ... ok
test test_offline_pair_generation_e2e ... ok
test test_schema_roundtrip ... ok
test test_seed_determinism ... ok

test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.25s
```

### B. CLI 実行によるペア量産実証 (`cargo run -p data-factory -- -c 5 -s 42 -o output.jsonl`)
```text
Generating 5 synthesis pairs starting with seed 42...
Saving pairs to "output.jsonl"
Successfully generated and saved 5 pairs.
```

---

## 5. 既知の限界 (Limitations)
- **実コーパス未投入**: 権利クリア音源など実素材のロード・利用は将来の統合タスクに委ねられており、現在はシードに基づいた決定的なサイン波（合成信号）によるシミュレーションのみを行っています。
- **非RTレンダリング経路**: 既存 of `EngineService` / `EngineServiceThread` API を用いて `render_current` と `render_draft` を使用して信号を取得していますが、バックエンドプラグインによっては `render_draft` 適用時に追加の遅延やリセットが必要な場合があり、今回のビルトイン EQ (`float.eq`) 以外への拡張時には挙動の確認が必要です。

---

## 6. 未達項目
- 特になし。要求された全ての機能（サンプラー、非RTレンダリング、スキーマ、永続化、CLI、決定性テスト、 workspace lint 追従）が実装され、検証をパスしています。

---

## 7. 将来の引き継ぎ (Future Work)
- **実素材の投入**: 将来フェーズで権利クリア音源をデータセットのソースに組み込む際、 `pipeline::generate_pair` 内で `MediaBuffer` を静的サイン波ではなく WAV 等の実ファイルからロードする仕組みに拡張する必要があります。
- **系統B 実軌跡 refine journal 連携**: ユーザーの操作ログからリファイン履歴（系統B）を抽出し、本系統Aのサンプラーを補強する、あるいは同一スキーマを用いて実データと合成データをマージ可能にするためのパーサー連携が必要です。
