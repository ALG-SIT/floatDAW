# 0024 Phase 3.5 CreativeIntent と LLM2Fx 提案の報告

## 概要

CreativeIntent を `float-core` の第一級のプロジェクト状態として追加し、`SetCreativeIntent` を CommandBus の `validate → dry-run → diff → permission → commit/propose` の経路に載せた。`project.json` は `creative_intents` を既定値付きで永続化する。`vector` は Phase 3.5 では常に `None` として保存する。

LLM2Fx 側は、Float 内で推論しない。外部 AI 向けの構造化された根拠の束（grounding）を `get_fx_proposal_context` で返す。束は、現在の float-dsp の実測、built-in Fx の ParamInfo、適用範囲（scope）に関係する CreativeIntent、信頼できる少数例（few-shot）で構成する。

AI が返した Fx チェーンは、`propose_fx_chain` で effect-only のバッチとして検証する。ProposeOnly の下書き（draft）にした直後に、`compare_preview` と同じオフラインの render 経路で、数値の差分（delta）を返す。

意味層と embedding は使わない。説明は `StructuredDiff` と `AnalysisDelta` だけで行う。

## 設計判断

- Tool API の名称: `get_fx_proposal_context`、`propose_fx_chain`。
- `get_fx_proposal_context` の schema:
  - `scope`: `IntentScope`
  - `range`: 解決済みの `SampleRange`
  - `fidelity`: プレビューの忠実度
  - `current_measurement`: `AnalysisSummary`（`AnalysisKind::Full`）
  - `applicable_fx`: built-in の `float.eq` / `float.comp` のパラメータのメタデータ
  - `related_intents`: scope が完全一致する intent、または project-scope の intent
  - `few_shot`: Float 同梱の信頼できる例
- few-shot は2件に限定した。高域を抑える EQ と、ダイナミクスを制御するコンプレッサの2件である。実測の特徴からパラメータへの写像の型が分かる、最小の構成とした。
- `propose_fx_chain` は `InsertEffect` / `SetEffectParam` / `SetEffectEnabled` のみを受け付ける。汎用の `propose_commands` は残し、LLM2Fx 向けに effect-only の薄い入口を追加した。
- `COMMAND_SCHEMA_VERSION` は 1 → 2 に上げた。`SetCreativeIntent` と effect の diff の schema を追加したため。
- ADR は追加しない。既存の Tool API と CommandBus の境界に対する追加的な拡張であり、恒久的な方針は変えていない。

## 受け入れの対応表

| # | 条件 | 状態 | 実証手段 |
|---|---|---|---|
| 1 | CreativeIntent（text / scope / preference_log、vector = None）が project.json に保存され、読み込みで往復する | 達成 | `creative_intents_round_trip_through_project_json`、`cargo test --workspace` |
| 2 | `SetCreativeIntent` が CommandBus の5段を通り、undo・履歴・schema に現れる | 達成 | `set_creative_intent_commits_diffs_history_and_undoes`、`phase3_commands_are_published_and_future_commands_stay_hidden` |
| 3 | CreativeIntent への注入のテストが合格する | 達成 | `creative_intent_injection_text_stays_data_and_cannot_elevate_policy` |
| 4 | `get_fx_proposal_context` が、実測・パラメータのメタデータ・intent・few-shot を構造化データで返す | 達成 | `fx_proposal_context_returns_measurement_metadata_intents_and_few_shot` |
| 5 | intent を根拠にした Fx チェーンの案が ProposeOnly の下書きになり、compare_preview で数値の差分を示せる | 達成 | `fx_chain_proposal_is_drafted_and_compared_with_numeric_delta` |
| 6 | 提案の説明が、実測の層と StructuredDiff だけで構成される | 達成 | `propose_fx_chain` の結果は `ProposalResult.diff` と `ComparePreviewResult.delta`。embedding の型と `AnalysisKind` は使わない。 |
| 7 | RT の割り当てゲートのテストで違反が 0 であり、RT のコールバックの挙動は変わらない | 達成 | `cargo test --workspace` 内の `playback_phase0` の割り当てゲートのテスト |
| 8 | 既存のテストがすべて合格する: workspace、clippy、fmt、desktop の npm test・tsc・build | 達成 | 下記の検証コマンド |

## 検証コマンドと結果

- `cargo test --workspace`: 合格
- `cargo clippy --workspace --all-targets -- -D warnings`: 合格
- `cargo fmt --all --check`: 合格
- `cd apps/desktop && npm test`: 合格
- `cd apps/desktop && npx tsc -b`: 合格
- `cd apps/desktop && npm run build`: 合格
- 注入の境界: `creative_intent_injection_text_stays_data_and_cannot_elevate_policy`: 合格
- 割り当てゲート: `cargo test --workspace` のもとでの `playback_phase0` のコールバックの割り当てテスト: 合格

## 残課題

- 0025: draft の系譜（parent / routing）。
- 0025: `refine_draft` の Tool API。
- 0025: `refine_journal.jsonl`。
- 0025: 複数案、refine の操作、簡易な系譜を含む提案カードの UI。
