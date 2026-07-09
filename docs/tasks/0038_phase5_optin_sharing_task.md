# タスク0038: Phase 5 opt-in 共有(特徴量形式・粒度選択・local-first)

担当: **Codex**。設計書 §8.3(原則: local-first、共有は「寄付」)/ §8.2(二系統のデータ)。前提: refine journal(`crates/float-persist/src/journal.rs`)、系統A/B 統一データセット(0035, `crates/float-datafactory` の `TrainingExample`)。

## 0. スコープと境界(厳守)

自分の創作アーカイブ(refine journal / データセット)を、**本人が明示的に opt-in したときだけ**、**特徴量形式**で、**粒度を選んで**エクスポート/共有できる仕組みを作る。変更してよい crate: `crates/float-persist`(共有エクスポート)、`crates/float-datafactory`(特徴量形式・粒度選択)。**`crates/float-tools` / `crates/float-ml` / `apps/ml-worker` / `float-engine` / desktop には触れない**(0037 が並行で tools/ml を触る)。

**原則(§8.3、絶対):**
- **local-first**: 既定はローカル保存のみ。共有は明示 opt-in がある時だけ有効化される「寄付」。
- **粒度選択**: 何を共有するか(生の batch / 実測特徴のみ / 匿名化集約 等)をユーザーが選べる。既定は最小(特徴量のみ、生オーディオや生プロジェクトを含まない)。
- **特徴量形式**: 生オーディオ・生プロジェクトを含めず、実測特徴 + パラメータ + 選好ラベル等の機械可読特徴に限定できる。

## 1. 実装

1. **ExportPolicy / Granularity**: 共有粒度(例: `MeasurementsOnly` / `MeasurementsPlusBatch` / `FullTrajectory`)と opt-in フラグを表す型。既定は opt-out(共有しない)。粒度既定は最小。
2. **特徴量エクスポータ**: refine journal / 統一データセット(0035 の `TrainingExample`)から、選んだ粒度に応じて**特徴量形式**の共有バンドル(versioned JSONL 等)を生成。生オーディオ/生プロジェクトを含めない。任意で識別子の匿名化(intent_ref / id のハッシュ化やドロップ)。
3. **opt-in ゲート**: opt-in が無い/粒度既定のときは何も外に出さない(空 or ローカルのみ)ことをテストで固定。「寄付」であることをコード/報告書で明確化。

## 2. 不変制約

- 変更範囲: float-persist / float-datafactory のみ。tools/ml/ml-worker/engine/desktop 非変更。
- 決定性: 同一入力・同一ポリシーで同一バンドル。合成データで検証。
- local-first: 既定で外部出力ゼロ。opt-in が唯一のゲート。
- `unsafe` なし。workspace lint 尊重。オフライン・非RT。

## 3. 成果物

- ExportPolicy/Granularity + 特徴量エクスポータ + opt-in ゲート。
- テスト: opt-in 無しでは何も出ない / 粒度ごとに含まれる特徴が変わる(最小=特徴量のみ、生データ非包含)/ versioned バンドル roundtrip / 匿名化 / 決定性。
- 報告書 `docs/reports/0038_phase5_optin_sharing.md`(ステータス・受け入れマトリクス・テスト名・検証結果・§8.3 原則の担保・未達正直列挙・引き継ぎ)。

## 4. 受け入れ条件(テスト名付き)

1. opt-in 無し(既定)では共有バンドルが生成されない(local-first ゲート)。
2. 粒度選択で含まれる特徴が変わる。最小粒度は生オーディオ/生プロジェクトを含まない。
3. versioned 共有バンドル roundtrip・決定的。匿名化オプション。
4. tools/ml/ml-worker/engine/desktop 未変更(`git status`)。
5. `cargo build/test/clippy/fmt --workspace` PASS(必要なら `TMPDIR=/private/tmp`)。

## 5. 報告書書式

冒頭ステータス。受け入れマトリクス。追加/変更ファイル。§8.3(local-first/寄付/粒度/特徴量形式)の担保方法。未達・引き継ぎ(実共有チャネル・UI は将来)。作業完了後コミットしないこと。報告書必須。
