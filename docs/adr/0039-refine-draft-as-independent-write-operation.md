# ADR-0039: refine_draftを独立したWrite操作にする

- 状態: 採用
- 日付: 2026-07-09
- 担当: Float DAWの保守担当者

## 背景

AI提案を一度だけ実行するのではなく、系譜を持つ反復的なrefinementとして扱う必要がある。`propose_commands`のような新規提案とは異なり、直前の提案を親として指定し、親のCommandへ追加・調整・置換を行うrouting（Replace/Extend/Adjust）を指定する。Coreで方針を厳密に検証する必要がある。

親draftへのlinkとrouting ruleを`propose_commands`のoptional パラメーターに追加するか、専用のWrite API `refine_draft`を設けるかを検討した。

## 決定

`refine_draft`を独立したWrite APIとする。

- 親draftに対するCommand差分（Extend/Adjust/Replace）のCore 方針検証は、新規提案の検証とは異なる責務である。専用APIでrefinement検証を境界上も分離する。
- たとえば`Adjust`では構造Commandを不変にするなど、親draftのCommand構造に応じて新しいBatchをCoreが検証する。routing制約を迂回するCommandや意図しない権限昇格をAPI境界で防ぐ。
- `refine_draft`呼び出し時に、親draftを`Refined`状態へ移す。in-memory `preference_log`とappend log `refine_journal.jsonl`へ`Refined(routing)`を記録する。

## 理由

新規提案と、既存draftを親とするrefinementでは検証と状態遷移が異なる。専用APIに分けると、optional パラメーターの有無によって一つのmethodの処理が分岐し続けることを防げる。

## 影響

- 新規提案の受付と親draftを使ったrefinementの責務を分ける。
- `validate_refine_routing`をAPI境界で実行する。
- refineごとのpreference記録をAPI呼び出しに結び付ける。
- MCPとTauriなどのAPI境界にエンドポイントと入力structが追加される。

## 検討した代替案

`propose_commands`に`parent_draft_id`と`routing`をoptional fieldとして追加する案は採用しない。引数の有無で検証、親draft状態、`Refined` preference記録の処理が大きく分岐し、一つのAPIが肥大化するためである。
