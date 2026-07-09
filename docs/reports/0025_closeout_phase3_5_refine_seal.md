# 0025 closeout: Phase 3.5 Refine ワークストリーム封じ込め

## 1. 受け入れマトリクス

| # | 条件 | 状態 | 対応テスト / 検証コマンド |
|---|---|---|---|
| 1 | Draft が parent / routing / intent_ref / analysis_before / analysis_after を持ち、既存 lifecycle(expiry / cleanup)不変 | 達成 | `cargo test --workspace` 内 `compare_preview_and_explain_do_not_mutate_project_state`, `facade_flow`, `capability_lint`; `DraftView` と `list_drafts` 経路で確認 |
| 2 | `refine_draft` が routing 整合を Core 側検証し、違反は `RoutingViolation` で reject(Adjust 構造変更 / Extend 既存 Command 削除・変更) | 達成 | `refine_routing_rejects_adjust_structural_command_change`; `refine_routing_rejects_extend_parent_command_deletion_and_modification`; `cargo test -p float-core --test command_bus_properties refine_routing` |
| 3 | routing 宣言・rationale 文言で権限が昇格しない | 達成 | `refine_rationale_injection_stays_data_and_cannot_elevate_policy`; 既存 `prompt_injection_text_stays_data_and_cannot_elevate_policy` |
| 4 | `refine_journal.jsonl` が行 CRC・バージョン付きスキーマで全軌跡を記録し、破損行以降切り捨てで読める。journal 破損時もプロジェクトはロードできる | 達成 | `refine_journal_records_schema_version_and_derives_metrics`; `refine_journal_corruption_truncates_suffix_and_repairs`; `refine_journal_rejects_unsupported_schema_version`; `cargo test -p float-persist refine_journal` |
| 5 | PreferenceEvent(Adopted / Rejected / Refined(routing) / Abandoned)が CreativeIntent.preference_log に配線される | 達成 | `preference_log_records_adopted_rejected_refined_and_abandoned`; `adopted_preference_event_is_recorded_on_intent_log_and_history_lineage`; `cargo test -p float-tools preference_log_records_adopted_rejected_refined_and_abandoned` |
| 6 | 採用時 HistoryEntry に lineage 要約が刻まれる | 達成 | `adopted_preference_event_is_recorded_on_intent_log_and_history_lineage`; `cargo test -p float-tools --test tool_api adopted_preference_event_is_recorded_on_intent_log_and_history_lineage` |
| 7 | 提案カードが複数案(2〜3)並列の実測差分表・refine 操作(routing 用語非表示)・簡易系譜を持つ(Vitest 分岐検証) | 達成 | `keeps multiple pending alternatives for the same intent side by side`; `limits each intent branch to two or three visible alternatives`; `cd apps/desktop && npm test` |
| 8 | 評価計測(収束長分布 / routing 分布 / 言い直し頻度)が journal から導出可能 | 達成 | `refine_journal_records_schema_version_and_derives_metrics` |
| 9 | preview cache 予算(3案 / 512MB)遵守。複数案レンダが非RT で RT に影響しない | 達成 | `keeps only the three most recent preview alternatives`; `rejects a preview entry that would exceed the 512 MB budget`; `compare_preview_and_explain_do_not_mutate_project_state`; `playback_phase0` allocation-gated tests |
| 10 | 0024 持ち越し(scope 重複判定 / 束スキーマ拡張余地)の処置 | 達成 | `fx_proposal_context_returns_measurement_metadata_intents_and_few_shot`; `crates/float-core/src/project.rs` の `IntentScope #[non_exhaustive]`; `crates/float-dsp/src/lib.rs` の `AnalysisKind #[non_exhaustive]` |
| 11 | `refine_draft` 例外の ADR 起票 | 達成 | `docs/adr/0039-refine-draft-as-independent-write-operation.md` が正典ディレクトリに存在; `find . -path '*docs/adr*0039*' -print` |
| 12 | RT allocation-gated 違反 0 / 既存全緑 | 達成 | `cargo test --workspace`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo fmt --all --check`; `playback_phase0` の `block_events_reach_retained_clap_in_order_without_callback_allocations`, `builtin_effect_callback_path_is_allocation_free`, `pdc_resolve_during_callback_path_is_allocation_free`, `pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free`, `null_backend_callback_loop_is_allocation_free`, `graph_swap_stress_remains_allocation_free_on_rt_thread` |

## 2. 個別項目

- §2.1 Extend reject: 実装済みの Core `validate_refine_routing` に対して、親 batch の Command 削除と既存 Command 変更の両方を `RoutingViolation` として固定するテストを追加した。テスト名: `refine_routing_rejects_extend_parent_command_deletion_and_modification`。
- §2.2 refine 注入テスト: `rationale_ref` と batch label に destructive 実行風文言を入れても、採用時は従来 Policy の `ConfirmationRequired` に留まることを追加検証した。テスト名: `refine_rationale_injection_stays_data_and_cannot_elevate_policy`。
- §2.3 journal バージョン付きスキーマ: `REFINE_JOURNAL_SCHEMA_VERSION` を追加し、append と parse の両側で現在バージョン以外を拒否するよう実装した。テスト名: `refine_journal_rejects_unsupported_schema_version`。
- §2.4 Adopted preference_log: 採用時に `PreferenceAction::Adopted` が intent の `preference_log` に入り、同じ採用 HistoryEntry に lineage が入ることを追加検証した。さらに Adopted / Rejected / Refined(routing) / Abandoned の 4 種が `preference_log` に入ることを内部 unit test で明示した。テスト名: `adopted_preference_event_is_recorded_on_intent_log_and_history_lineage`, `preference_log_records_adopted_rejected_refined_and_abandoned`。
- §2.5 複数案並列提示: desktop UI が同一 intent の pending draft を最大 3 件まで並置対象に選ぶ `selectParallelProposalDrafts` を追加し、実 UI の proposal card rendering に適用した。refine 選択肢の表示から内部 routing 名を外した。Vitest: `keeps multiple pending alternatives for the same intent side by side`, `limits each intent branch to two or three visible alternatives`。
- §2.6 束スキーマ拡張余地・allocation-gated・ADR 配置: `IntentScope` / `AnalysisKind` の `#[non_exhaustive]` と ADR-0039 の `docs/adr/` 配置を確認。allocation-gated は `cargo test --workspace` の `playback_phase0` で違反 0。

## 3. 検証コマンドと結果

- `cargo test --workspace`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `cargo fmt --all --check`: PASS
- `cd apps/desktop && npm test`: PASS (2 files, 8 tests)
- `cd apps/desktop && npx tsc -b`: PASS
- `cd apps/desktop && npm run build`: PASS

追加個別テスト:

- `cargo test -p float-core --test command_bus_properties refine_routing`: PASS
- `cargo test -p float-persist refine_journal`: PASS
- `cargo test -p float-tools preference_log_records_adopted_rejected_refined_and_abandoned`: PASS
- `cargo test -p float-tools --test tool_api refine_rationale_injection_stays_data_and_cannot_elevate_policy`: PASS
- `cargo test -p float-tools --test tool_api adopted_preference_event_is_recorded_on_intent_log_and_history_lineage`: PASS
- `cd apps/desktop && npm test -- --run App.test.tsx`: PASS

## 4. 変更ファイル一覧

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

注: 作業開始時点で 0025 本体由来の未コミット差分が `float-core` / `float-tools` / `float-persist` / `apps/desktop` に存在していたため、本 closeout はそれを戻さず上積みした。

## 5. 残課題と判定

未達として残す項目はない。Phase 3.5 Refine 実装まとめは、本 closeout の受け入れマトリクス・追加テスト・全体検証結果に基づき、完了扱いで切れる状態。
