# タスク0035: Phase 5 系統B（refine journal）→ 統一訓練データセット化 報告書

## ステータス

- **進捗状態**: 完了

## 受け入れマトリクス

| # | 受け入れ条件 | 実証テスト名 / 手順 | ステータス | 備考 |
|---|---|---|---|---|
| 1 | 系統Bの journal から TrainingExample への変換（選好ラベル、intent_ref、batch、実測の delta を保持） | `test_b_journal_to_training_example_preserves_label_intent_batch_and_delta` | 合格 | `JournalRecord` の `PreferenceAction::Refined`、`intent_ref`、`Batch`、LUFS / centroid / silence の delta を検証。 |
| 2 | 系統Aの SynthesisPair から TrainingExample への変換 | `test_a_synthesis_pair_to_training_example` | 合格 | SyntheticA の provenance、seed、signal info、preference がないこと、delta を検証。 |
| 3 | 統一 JSONL（バージョン付き）の往復 | `test_unified_training_jsonl_roundtrip_and_preference_labels` | 合格 | `schema_version = 1` のコンパクトな JSONL の書き込みと読み込み、preference label の保持を検証。 |
| 4 | 決定的である | `test_unified_dataset_export_is_deterministic_and_respects_journal_truncation` | 合格 | 同一の synthetic pair と journal レコードから、同一の JSONL のバイト列を生成。journal の破損した末尾は、`read_journal_log` の有効な接頭部（valid prefix）の挙動に従う。 |
| 5 | 既存 crate を変更しない | `git status --short` | 合格 | 変更は `crates/float-datafactory`、`apps/data-factory`、本報告書だけ。 |
| 6 | `cargo build/test/clippy/fmt --workspace` が合格する | 下記「検証結果」 | 合格 | `TMPDIR=/private/tmp` を併用して確認。 |

## 追加・変更ファイル

- `crates/float-datafactory/src/dataset.rs`
  - `TrainingExample` の統一スキーマ、系統A / Bの変換、JSONL の読み書き、journal の読み込みヘルパーを追加。
- `crates/float-datafactory/src/lib.rs`
  - `dataset` モジュールを公開。
- `crates/float-datafactory/tests/datafactory_tests.rs`
  - 受け入れ条件用のテストを追加。
- `apps/data-factory/src/main.rs`
  - 既存の synthesis pair の生成 CLI を維持したまま、`export-training` サブコマンドを追加。
- `docs/reports/0035_phase5_journal_to_dataset.md`
  - 本報告書。

## 統一スキーマの定義（0036 の消費仕様）

JSONL の1行は `TrainingExample` 1件に対応する。コンパクトな JSON として、決定的に書き出す。

- `schema_version: u32`
  - 現在の値: `1`（`TRAINING_EXAMPLE_SCHEMA_VERSION`）。
- `input_features: AnalysisSummary`
  - command batch 適用前の実測特徴。LUFS、スペクトル重心（spectrum centroid）、diagnostics など、既存の DSP のサマリーをそのまま保持する。
- `command_batch: Batch`
  - 適用された command batch。学習時の目標値（target）となるパラメータと操作。
- `output_features.analysis_after: AnalysisSummary`
  - command batch 適用後の実測特徴。
- `output_features.delta: AnalysisDelta`
  - `after - before` の派生特徴。現在は、`integrated_lufs`、`max_short_term_lufs`、`true_peak_dbtp`、`spectral_centroid_hz`、`crest_factor_db`、5帯域のエネルギー、無音とクリッピングの区間数を含む。
- `provenance`
  - `{"source":"synthetic_a", "seed": ..., "input_signal_info": ...}`
  - `{"source":"real_trajectory_b", "draft_id": ..., "parent_draft_id": ..., "routing": ..., "intent_ref": ..., "session_id": ..., "timestamp_ms": ...}`
- `preference_label: Option<PreferenceAction>`
  - 系統Aでは `null` または省略する。系統Bでは `Adopted` / `Rejected` / `Refined(...)` / `Abandoned` を保持する。

系統Bの変換では、`analysis_before` と `analysis_after` の両方がある `JournalRecord` だけを `TrainingExample` にする。片方が欠けたレコードは `skipped_missing_analysis` として数え、journal の有効な接頭部の順序は変更しない。破損行以降の切り捨ては、`float_persist::read_journal_log` の既存の挙動をそのまま使う。

## CLI

- 既存の挙動:
  - `cargo run -p data-factory -- -c 10 -s 42 -o pairs.jsonl`
- 統一データセットの export:
  - `cargo run -p data-factory -- export-training --synthetic-jsonl pairs.jsonl --project-dir /path/to/project -o training.jsonl`

`--synthetic-jsonl` と `--project-dir` は、片方だけでも指定できる。出力順序は、系統Aの examples を入力の順、続いて系統Bの examples を journal への追記の順とする。

## 検証結果

- `TMPDIR=/private/tmp cargo test -p float-datafactory`
  - 合格: 8 tests
- `cargo fmt --all`
  - 合格
- `cargo fmt --all -- --check`
  - 合格
- `TMPDIR=/private/tmp cargo build --workspace`
  - 合格
- `TMPDIR=/private/tmp cargo test --workspace`
  - 合格
- `TMPDIR=/private/tmp cargo clippy --workspace --all-targets -- -D warnings`
  - 合格

## 未達と引き継ぎ

- 未達: なし。
- 0036 への引き継ぎ:
  - 消費側は `schema_version == 1` を検証し、`provenance.source` で synthetic と real を区別する。
  - 教師あり学習の target は `command_batch`、入力は `input_features`、評価と回帰の target は `output_features.delta` または `output_features.analysis_after` を使う。
  - 系統Bの preference を使うランキング / preference 学習では、`preference_label` が `Some(...)` の行だけを対象にする。
  - 実際の journal には analysis が欠けたレコードがありうるため、export 時の `skipped_missing_analysis` をデータ品質の指標として記録する。
