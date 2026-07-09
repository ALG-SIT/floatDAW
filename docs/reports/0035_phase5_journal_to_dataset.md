# タスク0035: Phase 5 系統B(refine journal)→ 統一訓練データセット化 報告書

## ステータス

- **進捗状態**: 実装完了
- **実装日**: 2026-07-09
- **担当**: Codex
- **コミット**: 未実施

## 受け入れマトリクス

| # | 受け入れ条件 | 実証テスト名 / 手順 | ステータス | 備考 |
|---|---|---|---|---|
| 1 | 系統B journal → TrainingExample 変換(選好ラベル・intent_ref・batch・実測 delta 保持) | `test_b_journal_to_training_example_preserves_label_intent_batch_and_delta` | PASS | `JournalRecord` の `PreferenceAction::Refined`、`intent_ref`、`Batch`、LUFS/centroid/silence delta を検証。 |
| 2 | 系統A SynthesisPair → TrainingExample 変換 | `test_a_synthesis_pair_to_training_example` | PASS | SyntheticA provenance、seed、signal info、preference なし、delta を検証。 |
| 3 | 統一 JSONL(versioned) roundtrip | `test_unified_training_jsonl_roundtrip_and_preference_labels` | PASS | `schema_version = 1` の compact JSONL write/read と preference label 保持を検証。 |
| 4 | 決定的 | `test_unified_dataset_export_is_deterministic_and_respects_journal_truncation` | PASS | 同一 synthetic pair + journal record から同一 JSONL bytes を生成。journal 破損 suffix は `read_journal_log` の valid prefix 挙動を尊重。 |
| 5 | 既存 crate 非改変 | `git status --short` | PASS | 変更は `crates/float-datafactory`、`apps/data-factory`、本報告書のみ。既存未追跡 task docs は作業前から存在。 |
| 6 | `cargo build/test/clippy/fmt --workspace` PASS | 下記「検証結果」 | PASS | `TMPDIR=/private/tmp` を併用して確認。 |

## 追加/変更ファイル

- `crates/float-datafactory/src/dataset.rs`
  - `TrainingExample` 統一スキーマ、系統A/B変換、JSONL read/write、journal load helper を追加。
- `crates/float-datafactory/src/lib.rs`
  - `dataset` module を公開。
- `crates/float-datafactory/tests/datafactory_tests.rs`
  - 受け入れ条件用テストを追加。
- `apps/data-factory/src/main.rs`
  - 既存 synthesis pair 生成 CLI を維持しつつ、`export-training` subcommand を追加。
- `docs/reports/0035_phase5_journal_to_dataset.md`
  - 本報告書。

## 統一スキーマ定義(0036 消費仕様)

JSONL 1 行 = `TrainingExample` 1 件。compact JSON として決定的に書き出す。

- `schema_version: u32`
  - 現在値: `1` (`TRAINING_EXAMPLE_SCHEMA_VERSION`)。
- `input_features: AnalysisSummary`
  - command batch 適用前の実測特徴。LUFS、spectrum centroid、diagnostics など既存 DSP summary をそのまま保持。
- `command_batch: Batch`
  - 適用された command batch。学習時のパラメータ/操作 target。
- `output_features.analysis_after: AnalysisSummary`
  - command batch 適用後の実測特徴。
- `output_features.delta: AnalysisDelta`
  - `after - before` の派生特徴。現在は `integrated_lufs`、`max_short_term_lufs`、`true_peak_dbtp`、`spectral_centroid_hz`、`crest_factor_db`、5 band energy、silence/clipping interval count を含む。
- `provenance`
  - `{"source":"synthetic_a", "seed": ..., "input_signal_info": ...}`
  - `{"source":"real_trajectory_b", "draft_id": ..., "parent_draft_id": ..., "routing": ..., "intent_ref": ..., "session_id": ..., "timestamp_ms": ...}`
- `preference_label: Option<PreferenceAction>`
  - 系統Aは `null`/省略。系統Bは `Adopted` / `Rejected` / `Refined(...)` / `Abandoned` を保持。

系統B変換では `analysis_before` と `analysis_after` の両方が存在する `JournalRecord` のみ `TrainingExample` 化する。片方が欠ける record は `skipped_missing_analysis` として数え、journal の valid prefix 順序は変更しない。破損行以降切り捨ては `float_persist::read_journal_log` の既存挙動をそのまま利用する。

## CLI

- 既存挙動:
  - `cargo run -p data-factory -- -c 10 -s 42 -o pairs.jsonl`
- 統一 dataset export:
  - `cargo run -p data-factory -- export-training --synthetic-jsonl pairs.jsonl --project-dir /path/to/project -o training.jsonl`

`--synthetic-jsonl` と `--project-dir` は片方だけでも指定可能。出力順序は synthetic A examples の入力順、続いて journal B examples の append 順。

## 検証結果

- `TMPDIR=/private/tmp cargo test -p float-datafactory`
  - PASS: 8 tests
- `cargo fmt --all`
  - PASS
- `cargo fmt --all -- --check`
  - PASS
- `TMPDIR=/private/tmp cargo build --workspace`
  - PASS
- `TMPDIR=/private/tmp cargo test --workspace`
  - PASS
- `TMPDIR=/private/tmp cargo clippy --workspace --all-targets -- -D warnings`
  - PASS

## 未達・引き継ぎ

- 未達: なし。
- 0036 引き継ぎ:
  - 消費側は `schema_version == 1` を検証し、`provenance.source` で synthetic/real を区別する。
  - supervised target は `command_batch`、入力は `input_features`、評価/回帰 target は `output_features.delta` または `output_features.analysis_after` を使う。
  - 系統B preference を使う ranking/preference 学習では `preference_label` が `Some(...)` の行だけを対象にする。
  - 実 journal には analysis が欠ける record があり得るため、export 時の `skipped_missing_analysis` をデータ品質メトリクスとして記録する。
