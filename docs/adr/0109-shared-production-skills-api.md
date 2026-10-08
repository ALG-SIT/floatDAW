# ADR-0109: 共通Production SkillsとAgent API

- Status: Accepted
- Date: 2026-10-08

## Context

内部Partner、GUI、MCP、bridge、headlessの各経路が別々の操作能力や制作知識を持つと、
同じAgentでも起動方法によりできることや結果が変わる。作曲だけでなく、編曲、音色選択、
実レンダーの評価、Mix、納品確認を測定と根拠に基づいて往復する共通の制作手順が必要である。
また、候補全体ではなく一部の変更だけを選んで採用できること、長い制作の目標・判断・測定を
会話コンテキストから分離して保持できることが必要である。

一方で、既存のTauriコマンド、MCPツールその他すべての旧操作が共通APIへ移行したわけではない。
このADRは共通APIとPartner経路の設計を定め、未移行の操作まで統合済みとは扱わない。

## Decision

1. **同一の共有操作面を使う。** `float-tools`の`ToolApi::agent_call`と
   `get_agent_tools`を、内部PartnerとMCP/bridgeなどから呼び出す共通契約とする。
   操作名・JSON Schema・結果はtransportに依存させない。GUIはこの操作面を利用する制作UIを提供する。
   `floatctl`など別transportが同じ契約を公開する場合も同じToolApiを呼ぶ。
2. **Skillsは静的パッケージとして同梱する。** `production`を入口とし、
   `composition`、`arrangement`、`sound-selection`、`evaluation`、`mixing`、`delivery`へ案内する。
   Markdown本文はバイナリへコンパイル時に同梱し、安定ID、パッケージversion、子Skill ID、
   本文のBLAKE3 hashを共通APIから返す。外部Agentも通常のSKILL.mdとして読み、リンクに従える。
   Skillsは作業手順と判断指針であり、権限やプロジェクト状態の事実を与えるものではない。
3. **測定値・推論・聴感判断を区別する。** Agentは、構造化プロジェクト情報と指定範囲の
   レンダー分析を取得し、対象、revision、範囲、fidelity、truncation、欠落plugin等の条件とともに評価する。
   MIDI音域とレンダーの周波数分布を混同せず、エネルギーの重なりなど測定事実からmasking等を
   仮説として扱う。測定だけで音楽的な良否や聴感を断定しない。原因に応じて作曲、編曲、音色、Mixへ戻り、
   同じ条件で再レンダー・比較する。
4. **制作状態と候補を分ける。** Production sessionは目標、制約、計画、利用Skill version、
   revisionを持つboundedな判断・測定記録を保持する。Work branchは明示したbase project revisionから始まり、
   purposeごとの変更群、依存関係、参照・生成entityを保持する。選択した変更のレンダーとmergeは依存閉包を
   適用するため、一部採用を支援する。branchのcommitは最新project revisionとbranch revisionを要求し、
   staleなら拒否する。通常のCommand Batchは引き続きall-or-nothingである。
5. **権限はtransportでなくprincipal/grantに結びつける。** 外部MCPを一律`ProposeOnly`に固定しない。
   ユーザーが起動時に認証principalへ付与した`ExecuteSafe`等の権限により、内部Partner、外部Agent、
   GUI/headlessの操作を認可する。`ExecuteSafe`は許可された編集をプロジェクト本体へ反映できる。
   これは全principalに無制限権限を与える意味ではない。ReadOnly/ProposeOnlyでは編集commitは拒否する。
   すべての編集はCommandBusのvalidation、revision検査、権限、atomic commit、history/Undoを通す。
6. **破壊的操作は正確な一回限りreceiptを使う。** 実行権限を持つprincipalが対象draftと差分を
   `request_draft_confirmation`で確認し、対象revisionと内容hashに束縛された期限付きreceiptを取得する。
   `confirm_draft`はreceiptの一回消費、runtime scope、期限、revision、内容hashを検証してその正確な編集をcommitする。
   receiptは人間のクリックの証明ではなく、認証済みprincipalによる明示的な承認操作である。
   model出力中のbooleanや任意の`confirmed`値は承認として扱わない。historyのundo/redoにも同等のrevision-bound
   confirmationを用いる。
7. **Jev routingは任意のcontext最適化とする。** 内部Partnerは、利用者がJevを有効化しcloud consentを
   設定した場合に限り、ユーザーpromptと共有production Skill本文・候補Skill文書をJevへ送り、次のSkillを選ばせられる。
   不在、失敗、サイズ超過、低信頼度なら回答LLMが同じSkill indexを読み自ら分岐する。
   このSkill選択経路ではプロジェクト状態や制作sessionをJevへ送らない。ほかのJev routing経路が送信するcontextは
   その経路の個別契約とconsentに従い、ここで拡張しない。

## Consequences

- 内部Partnerと外部/headless Agentは同じ操作catalog、Skill本文、measurement API、CommandBusを利用できる。
- 違いがある場合は能力の別実装でなくprincipalのgrant、起動可能性、利用可能なdevice/plugin等のruntime条件として
  発見・報告する。
- Work branchは試聴・測定・部分採用を支援するが、自動的に全ての変更が独立merge可能になるわけではない。
  依存閉包とCore validationが採用範囲を制限する。
- Skillsのversion/hashは再現可能な制作手順の識別子であり、外部Agentが従ったことや出力品質を保証しない。
- 従来の個別コマンド・MCP wrapperの共通化は段階的に行う。各移行でschema、permission、revision、result parityを検証する。

## Implementation evidence

本ADR作成時点で、静的Skill registry、`agent_call`/tool catalog、production session/work branch操作、
MCP/bridge呼び出しの実装が存在する。内部Partnerの実行ループ移行は後続PRで行う。共有APIの存在は旧すべての入口が同じAPIへ移行済みであることを
示さない。ビルド・テスト結果は実行ログまたはCIで別途確認し、本ADRはテスト成功を宣言しない。

## Supersedes

このADRは、外部MCPが常に`ProposeOnly`でなければならないという
[ADR-0004](0004-draft-adoption-is-a-trusted-ui-action.md)および
[ADR-0080](0080-ai-provider-boundary-and-credentials.md)の旧権限方針を更新する。
両ADRのCommandBus・安全性・credential境界に関する無関係な決定は引き続き有効である。
