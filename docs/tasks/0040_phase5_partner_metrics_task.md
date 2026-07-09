# タスク0040: Phase 5 評価指標(§7 パートナー検証メトリクス)の実装

担当: **Antigravity(ドラフト)→ Claude 検証・clippy 修正**。設計書 `float_daw_ai_partner_interaction_design.md` §7(評価指標 — パートナーであることの検証)。前提: refine journal(`crates/float-persist/src/journal.rs` の `JournalRecord` / `read_journal_log`)、Phase 3.5 で「収束長分布 / routing 分布 / 言い直し頻度が journal から導出可能」と実証済み(`refine_journal_records_schema_version_and_derives_metrics`)。0035 の `TrainingExample`(参考)。

## 0. スコープと境界(厳守)

refine journal から**パートナー検証メトリクス**を算出し、Tool API の read として露出する。変更してよい crate: `crates/float-tools`(メトリクス算出 + Tool API read)、必要なら `crates/float-datafactory` か `crates/float-persist`(journal からの集計ヘルパ、ただし persist の既存 journal 型は読み取り利用)。**`crates/float-ml` / `apps/ml-worker` / `crates/float-engine` RT・`training/` には触れない**(0041 が並行で ml-worker/training を触る可能性)。desktop は最小表示があれば可、無くても可。

**重要な運用注意**: このエージェント(agy)は作業ディレクトリに関わらずメインリポジトリ `/Volumes/FastSSD02/dev/floatAIDAW` に書き込む。**変更は上記スコープの crate に限定し、他タスク領域(float-ml / ml-worker / training)を absolutely 触らないこと。**

## 1. 実装(§7 のメトリクス)

refine journal(intent → draft 系譜 → 選好)から以下を算出する `PartnerMetrics`(versioned)を実装:
1. **収束長分布**: 1つの intent が採用(Adopted)に至るまでの refine 回数の分布(件数・平均・分位)。
2. **routing 分布**: refine の RefineRouting(Replace / Extend / Adjust)の頻度分布。
3. **言い直し頻度**: 同一 intent に対する再プロンプト/やり直し(Rejected→再提案、Abandoned など)の頻度。
4. **選好率**: Adopted / Rejected / Refined / Abandoned の比率。
5. (可能なら)**オーナーシップ代理指標**: 採用までに人が関与した refine 操作の割合など、journal から導出できる範囲で。

- 目標値の設定はしない(§7 通り。導出可能性と算出の正しさのみ)。設計書 §7 の「採用率単独を成功指標にしない」思想をコメント/報告書に明記。
- Tool API に read エンドポイント(例: `get_partner_metrics`)を追加。ProposeOnly/権限・注入境界の既存規律に準拠。schema に現れるなら `COMMAND_SCHEMA_VERSION` 整合(read 集約なら不要な場合あり。既存作法に合わせる)。

## 2. 不変制約

- 変更範囲: float-tools(+必要なら datafactory/persist の集計ヘルパ、persist journal 型は読み取り)。float-ml / ml-worker / engine RT / training 非改変。
- 決定的: 同一 journal で同一メトリクス。合成 `JournalRecord` 列で検証。
- `unsafe` なし。**`cargo clippy --workspace --all-targets -- -D warnings` と `cargo fmt --all --check` を必ず通す**(`cloned_ref_to_slice_refs` / `approx_constant` / 未使用変数を残さない)。
- 注入境界維持。RT 経路に触れない(完全オフライン集計)。

## 3. 成果物

- `PartnerMetrics` 算出 + Tool API read。
- テスト: 収束長 / routing 分布 / 言い直し頻度 / 選好率 の各算出(合成 journal で決定的)/ 空 journal で degrade / 注入境界。
- 報告書 `docs/reports/0040_phase5_partner_metrics.md`(ステータス・受け入れマトリクス・テスト名・検証結果・§7 思想の明記・未達正直列挙・引き継ぎ)。

## 4. 受け入れ条件(テスト名付き)

1. refine journal から収束長分布・routing 分布・言い直し頻度・選好率を算出。
2. Tool API read で取得できる。
3. 決定的・空 journal で degrade。注入境界維持。
4. `cargo build/test/clippy/fmt --workspace` PASS(必要なら `TMPDIR=/private/tmp`)。
5. float-ml / ml-worker / engine RT / training 非改変(`git status`)。

## 5. 報告書書式

冒頭ステータス。受け入れマトリクス。追加/変更ファイル。§7 思想(目標値は実運用後、採用率単独を成功指標にしない)の明記。未達・引き継ぎ。作業完了後コミットしないこと。報告書必須。**clippy/fmt を必ず通してから完了とすること。**
