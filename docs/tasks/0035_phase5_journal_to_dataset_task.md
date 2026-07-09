# タスク0035: Phase 5 系統B(refine journal)→ 統一訓練データセット化

担当: **Codex**。設計書 `float_daw_ai_partner_interaction_design.md` §8(データエンジン / 二系統のデータ)。前提: 系統A = `crates/float-datafactory`(`SynthesisPair`, `persistence.rs`, SCHEMA_VERSION 1)、系統B = `crates/float-persist/src/journal.rs`(`JournalRecord`, `REFINE_JOURNAL_SCHEMA_VERSION 1`, `read_journal_log`)。

## 0. スコープと境界(厳守)

系統B(実軌跡 = refine journal)を機械学習向けデータセットへ変換し、**系統A と統一したスキーマ**でエクスポートする。変更してよい crate: `crates/float-datafactory`(統一スキーマ + 系統B ローダ/変換)。`crates/float-persist` の journal 型は**読み取り利用のみ・変更しない**(別エージェントが並行で他 crate を触る)。float-persist を dependency に追加するのは可、既存コード改変は不可。**float-ml / apps/ml-worker / float-tools / float-engine / desktop に触れない**。

## 1. 実装

1. **統一訓練スキーマ** `TrainingExample`(versioned): 系統A `SynthesisPair` と 系統B `JournalRecord` の両方が写像できる共通形。最低限: 入力特徴(実測 = LUFS/spectral centroid 等の AnalysisSummary 相当)、適用 Command batch(= パラメータ)、出力特徴(実測 delta)、由来(`Provenance::SyntheticA` / `RealTrajectoryB`)、選好ラベル(系統B は Adopted/Rejected/Refined/Abandoned、系統A は該当なし)。local-first。
2. **系統B ローダ/変換**: プロジェクトの `refine_journal.jsonl` を `read_journal_log` で読み、各 `JournalRecord`(intent_ref / batch / 実測 before-after / preference)を `TrainingExample` に変換。破損行以降切り捨ての既存挙動を尊重。
3. **系統A ブリッジ**: 既存 `SynthesisPair` → `TrainingExample` 変換も提供し、両系統を1つの JSONL データセットに束ねられるようにする。
4. **エクスポート**: 統一 JSONL の書き出し/読み込み(versioned schema、roundtrip)。決定的。CLI(`apps/data-factory` に subcommand 追加 or datafactory 関数)から系統A/B を束ねて出力できると尚可(apps/data-factory は既存の datafactory 産物なので変更可)。

## 2. 不変制約

- 変更範囲: `crates/float-datafactory`(+ 必要なら `apps/data-factory`)。float-persist 等既存 crate 非改変(読み取り依存のみ)。`unsafe` なし。workspace lint 尊重。
- 決定性: 同一入力で同一データセット。合成 journal(テスト内で `JournalRecord` を構築)+ 合成 `SynthesisPair` で検証。
- RT 経路に触れない(完全オフライン)。

## 3. 成果物

- `TrainingExample` 統一スキーマ + 系統A/B 変換 + JSONL export。
- テスト: 系統B(合成 journal)→ TrainingExample 変換 / 系統A → TrainingExample / 統一 JSONL roundtrip / 選好ラベル保持 / 決定性。
- 報告書 `docs/reports/0035_phase5_journal_to_dataset.md`(ステータス・受け入れマトリクス・テスト名・検証結果・未達正直列挙・0036 引き継ぎ = データセット JSONL の消費仕様)。

## 4. 受け入れ条件(テスト名付き)

1. 系統B journal → TrainingExample 変換(選好ラベル・intent_ref・batch・実測 delta 保持)。
2. 系統A SynthesisPair → TrainingExample 変換。
3. 統一 JSONL(versioned)roundtrip。
4. 決定的。
5. 既存 crate 非改変(`git status`)。
6. `cargo build/test/clippy/fmt --workspace` PASS(必要なら `TMPDIR=/private/tmp`)。

## 5. 報告書書式

冒頭ステータス。受け入れマトリクス。追加/変更ファイル。統一スキーマの定義(0036 が読む仕様)。未達・引き継ぎ。作業完了後コミットしないこと。報告書必須。
