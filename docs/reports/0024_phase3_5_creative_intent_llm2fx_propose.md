# 0024 Phase 3.5 CreativeIntent + LLM2Fx Propose

## 概要

CreativeIntent を `float-core` の第一級 project state として追加し、`SetCreativeIntent` を CommandBus の `validate -> dry-run -> diff -> permission -> commit/propose` 経路に載せた。`project.json` は `creative_intents` を default 付きで永続化し、`vector` は Phase 3.5 では常に `None` として保存する。

LLM2Fx 側は Float 内で推論せず、外部 AI 向けの構造化 grounding 束を `get_fx_proposal_context` で返す形にした。束は現在の float-dsp 実測、built-in Fx の ParamInfo、scope 関連 CreativeIntent、trusted few-shot 例で構成される。AI が返した Fx chain は `propose_fx_chain` で effect-only batch として検証し、ProposeOnly draft 化した直後に `compare_preview` と同じ offline render 経路で数値 delta を返す。

意味層・embedding は未使用。説明は `StructuredDiff` と `AnalysisDelta` のみ。

## 設計判断

- Tool API 名称: `get_fx_proposal_context` / `propose_fx_chain`。
- `get_fx_proposal_context` schema:
  - `scope`: `IntentScope`
  - `range`: resolved `SampleRange`
  - `fidelity`: preview fidelity
  - `current_measurement`: `AnalysisSummary` (`AnalysisKind::Full`)
  - `applicable_fx`: built-in `float.eq` / `float.comp` の parameter metadata
  - `related_intents`: scope 完全一致または project-scope intent
  - `few_shot`: Float 同梱 trusted examples
- few-shot は 2 件に限定した。高域抑制 EQ と dynamics 制御 compressor の、実測特徴からパラメータ写像の型が分かる最小構成。
- `propose_fx_chain` は `InsertEffect` / `SetEffectParam` / `SetEffectEnabled` のみ受理する。汎用 `propose_commands` は残しつつ、LLM2Fx 作法用に effect-only の薄い入口を追加した。
- `COMMAND_SCHEMA_VERSION` は 1 -> 2 に bump。`SetCreativeIntent` と effect diff schema 追加のため。
- ADR: なし。既存 Tool API/CommandBus 境界の additive extension で、恒久方針を変更していない。

## 受け入れマトリクス

| # | 条件 | 状態 | 実証手段 |
|---|---|---|---|
| 1 | CreativeIntent(text/scope/preference_log、vector=None)が project.json に save/load roundtrip する | 達成 | `creative_intents_round_trip_through_project_json`; `cargo test --workspace` |
| 2 | `SetCreativeIntent` が CommandBus 5段を通り、undo・履歴・schema に現れる | 達成 | `set_creative_intent_commits_diffs_history_and_undoes`; `phase3_commands_are_published_and_future_commands_stay_hidden` |
| 3 | CreativeIntent 注入テストが通る | 達成 | `creative_intent_injection_text_stays_data_and_cannot_elevate_policy` |
| 4 | `get_fx_proposal_context` が実測・param メタデータ・intent・few-shot を構造化データで返す | 達成 | `fx_proposal_context_returns_measurement_metadata_intents_and_few_shot` |
| 5 | intent 根拠の Fx chain 案が ProposeOnly draft 化され、compare_preview で実測 delta を示せる | 達成 | `fx_chain_proposal_is_drafted_and_compared_with_numeric_delta` |
| 6 | 提案の説明が実測層 + StructuredDiff のみで構成される | 達成 | `propose_fx_chain` result は `ProposalResult.diff` + `ComparePreviewResult.delta`; embedding 型/AnalysisKind は未使用 |
| 7 | RT allocation-gated テストで違反 0、RT callback 挙動不変 | 達成 | `cargo test --workspace` 内の `playback_phase0` allocation-gated tests |
| 8 | 既存全緑: workspace / clippy / fmt / desktop npm test・tsc・build | 達成 | 下記検証コマンド |

## 検証コマンドと結果

- `cargo test --workspace`: pass
- `cargo clippy --workspace --all-targets -- -D warnings`: pass
- `cargo fmt --all --check`: pass
- `cd apps/desktop && npm test`: pass
- `cd apps/desktop && npx tsc -b`: pass
- `cd apps/desktop && npm run build`: pass
- 注入境界: `creative_intent_injection_text_stays_data_and_cannot_elevate_policy`: pass
- allocation-gated: `playback_phase0` の callback allocation tests: pass under `cargo test --workspace`

## 変更ファイル一覧

- `crates/float-core/src/project.rs`
- `crates/float-core/src/command.rs`
- `crates/float-core/tests/command_bus_properties.rs`
- `crates/float-persist/src/schema.rs`
- `crates/float-persist/tests/persistence.rs`
- `crates/float-tools/src/api.rs`
- `crates/float-tools/src/bridge.rs`
- `crates/float-tools/src/mcp.rs`
- `crates/float-tools/src/schema.rs`
- `crates/float-tools/tests/mcp_stdio.rs`
- `crates/float-tools/tests/tool_api.rs`
- `docs/reports/0024_phase3_5_creative_intent_llm2fx_propose.md`

## 残課題

- 0025: draft lineage(parent/routing)。
- 0025: `refine_draft` Tool API。
- 0025: `refine_journal.jsonl`。
- 0025: 複数案・refine 操作・簡易系譜を含む提案カード UI。
