# 0025 完了報告：Phase 3.5 Refine ワークストリームの封じ込め

## 1. 受け入れマトリクス

| # | 条件 | 状態 | 対応テスト / 検証コマンド |
|---|---|---|---|
| 1 | Draftが parent / routing / intent_ref / analysis_before / analysis_after を持ち、既存のライフサイクル（expiry / cleanup）が変わらない | 達成 | `cargo test --workspace` 内の `compare_preview_and_explain_do_not_mutate_project_state`、`facade_flow`、`capability_lint`。`DraftView` と `list_drafts` の経路で確認 |
| 2 | `refine_draft` がroutingの整合をCore側で検証し、違反は `RoutingViolation` で拒否する（Adjustの構造変更、Extendの既存Commandの削除・変更） | 達成 | `refine_routing_rejects_adjust_structural_command_change`、`refine_routing_rejects_extend_parent_command_deletion_and_modification`、`cargo test -p float-core --test command_bus_properties refine_routing` |
| 3 | routingの宣言とrationaleの文言で権限が昇格しない | 達成 | `refine_rationale_injection_stays_data_and_cannot_elevate_policy`。既存の `prompt_injection_text_stays_data_and_cannot_elevate_policy` |
| 4 | `refine_journal.jsonl` が行ごとのCRCとバージョン付きスキーマで全軌跡を記録する。破損した行以降は切り捨てて読める。journalが壊れてもプロジェクトはロードできる | 達成 | `refine_journal_records_schema_version_and_derives_metrics`、`refine_journal_corruption_truncates_suffix_and_repairs`、`refine_journal_rejects_unsupported_schema_version`、`cargo test -p float-persist refine_journal` |
| 5 | PreferenceEvent（Adopted / Rejected / Refined(routing) / Abandoned）が CreativeIntent.preference_log に記録される | 達成 | `preference_log_records_adopted_rejected_refined_and_abandoned`、`adopted_preference_event_is_recorded_on_intent_log_and_history_lineage`、`cargo test -p float-tools preference_log_records_adopted_rejected_refined_and_abandoned` |
| 6 | 採用時に HistoryEntry へ lineage の要約が刻まれる | 達成 | `adopted_preference_event_is_recorded_on_intent_log_and_history_lineage`。`cargo test -p float-tools --test tool_api adopted_preference_event_is_recorded_on_intent_log_and_history_lineage` |
| 7 | 提案カードは、同じintentの2〜3案を並べて実測の差分を示す表を持つ。refine操作（routingの用語は表示しない）と簡易な系譜を持つ（Vitestで分岐を検証） | 達成 | `keeps multiple pending alternatives for the same intent side by side`、`limits each intent branch to two or three visible alternatives`、`cd apps/desktop && npm test` |
| 8 | 評価の計測（収束の長さの分布、routingの分布、言い直しの頻度）が journal から導出できる | 達成 | `refine_journal_records_schema_version_and_derives_metrics` |
| 9 | preview cacheの予算（3案、512 MB）を守る。複数案のレンダは非RTで、RTに影響しない | 達成 | `keeps only the three most recent preview alternatives`、`rejects a preview entry that would exceed the 512 MB budget`、`compare_preview_and_explain_do_not_mutate_project_state`、`playback_phase0` のallocation-gatedテスト |
| 10 | 0024からの持ち越し（scope重複の判定、束のスキーマ拡張の余地）の処置 | 達成 | `fx_proposal_context_returns_measurement_metadata_intents_and_few_shot`。`crates/float-core/src/project.rs` の `IntentScope` に `#[non_exhaustive]`。`crates/float-dsp/src/lib.rs` の `AnalysisKind` に `#[non_exhaustive]` |
| 11 | `refine_draft` の例外をADRとして起票する | 達成 | `docs/adr/0039-refine-draft-as-independent-write-operation.md` が正典のディレクトリにある。`find . -path '*docs/adr*0039*' -print` |
| 12 | RTのallocation-gated違反が0で、既存のテストが全て通る | 達成 | `cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all --check`。`playback_phase0` の `block_events_reach_retained_clap_in_order_without_callback_allocations`、`builtin_effect_callback_path_is_allocation_free`、`pdc_resolve_during_callback_path_is_allocation_free`、`pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free`、`null_backend_callback_loop_is_allocation_free`、`graph_swap_stress_remains_allocation_free_on_rt_thread` |

## 2. 個別の項目

- §2.1 Extendの拒否：実装済みのCore `validate_refine_routing` に対し、親batchのCommand削除と既存Commandの変更の両方を `RoutingViolation` として固定するテストを加えた。テスト名は `refine_routing_rejects_extend_parent_command_deletion_and_modification`。
- §2.2 refineへの注入のテスト：`rationale_ref` とbatchラベルに、破壊的な実行を思わせる文言を入れても、採用時は従来どおりPolicyの `ConfirmationRequired` にとどまることを検証した。テスト名は `refine_rationale_injection_stays_data_and_cannot_elevate_policy`。
- §2.3 journalのバージョン付きスキーマ：`REFINE_JOURNAL_SCHEMA_VERSION` を加えた。appendとparseの両方で、現在のバージョン以外を拒否する。テスト名は `refine_journal_rejects_unsupported_schema_version`。
- §2.4 Adoptedのpreference_log：採用時に `PreferenceAction::Adopted` がintentの `preference_log` に入る。同じ採用のHistoryEntryにlineageが入ることも検証した。Adopted / Rejected / Refined(routing) / Abandoned の4種が `preference_log` に入ることを、内部のunit testで明示した。テスト名は `adopted_preference_event_is_recorded_on_intent_log_and_history_lineage`、`preference_log_records_adopted_rejected_refined_and_abandoned`。
- §2.5 複数案の並列提示：desktop UIに `selectParallelProposalDrafts` を加えた。同じintentのpending draftを、最大3件まで並べて表示する対象として選ぶ。実際のproposal cardの描画に適用した。refineの選択肢の表示から、内部のrouting名を外した。Vitest：`keeps multiple pending alternatives for the same intent side by side`、`limits each intent branch to two or three visible alternatives`。
- §2.6 束のスキーマの拡張の余地、割り当て検査（allocation-gated）、ADRの配置：`IntentScope` と `AnalysisKind` の `#[non_exhaustive]`、およびADR-0039の `docs/adr/` への配置を確認した。割り当て検査は、`cargo test --workspace` の `playback_phase0` で違反0だった。

## 3. 検証コマンドと結果

- `cargo test --workspace`：合格
- `cargo clippy --workspace --all-targets -- -D warnings`：合格
- `cargo fmt --all --check`：合格
- `cd apps/desktop && npm test`：合格（2 files、8 tests）
- `cd apps/desktop && npx tsc -b`：合格
- `cd apps/desktop && npm run build`：合格

個別のテスト：

- `cargo test -p float-core --test command_bus_properties refine_routing`：合格
- `cargo test -p float-persist refine_journal`：合格
- `cargo test -p float-tools preference_log_records_adopted_rejected_refined_and_abandoned`：合格
- `cargo test -p float-tools --test tool_api refine_rationale_injection_stays_data_and_cannot_elevate_policy`：合格
- `cargo test -p float-tools --test tool_api adopted_preference_event_is_recorded_on_intent_log_and_history_lineage`：合格
- `cd apps/desktop && npm test -- --run App.test.tsx`：合格

## 4. 変更ファイル

- `apps/desktop/src/App.tsx`
- `apps/desktop/src/App.test.tsx`
- `crates/float-core/src/command.rs`
- `crates/float-core/src/command_bus.rs`
- `crates/float-core/src/history.rs`
- `crates/float-core/tests/command_bus_properties.rs`
- `crates/float-persist/src/journal.rs`
- `crates/float-persist/src/lib.rs`
- `crates/float-tools/src/api.rs`
- `crates/float-tools/tests/tool_api.rs`
- `docs/reports/0025_closeout_phase3_5_refine_seal.md`

## 5. 残課題と判定

未達として残る項目はない。上の受け入れマトリクス、追加のテスト、全体の検証結果に基づき、Phase 3.5 Refine の実装は完了している。
