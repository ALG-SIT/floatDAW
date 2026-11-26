# ADR-0004: Draftの採用は信頼済みUIの操作とする

- 状態: 採用（権限方針はADR-0109、承認方針はADR-0132で更新）
- 日付: 2026-06-11

## 背景

レポート0006では、`ProposeOnly`のMCP接続から安全な提案を`adopt_draft`で採用できた。この設計では、`propose_commands`の後に`adopt_draft`を呼ぶと直接実行と同じ結果になり、`ProposeOnly`の意味を失う。

Phase 0では常駐Tauri Coreプロセスと人間によるレビュー画面を導入した。保留中のdraftをプロセス全体で共有すれば、MCP接続が提案し、信頼済みUIが採否を決められる。

## 当時の決定

- `ProposeOnly`接続は自身のdraftを作成・却下できるが、採用できない。
- 拒否エラーには次の案内を含める: `Wait for a user to adopt the proposal in the Float DAW UI.`
- `ExecuteSafe`接続は、自身の非破壊draftを採用できる。
- 破壊的draftは、Coreが管理するネイティブダイアログで承認を得た後、信頼済みdesktop façadeだけが採用できる。
- UIで採用しても、確定履歴上のactorは提案したAI sessionのままにする。人間によるレビューは信頼済み採用経路で記録し、Command actorを`User`へ置き換えない。
- MCPまたはWebViewの要求に、呼び出し側が指定できる`confirmed`フィールドを含めない。

## 理由

当時の設計では、提案権限と実行権限を区別し、破壊的変更の承認をCoreが所有するUI操作に結び付ける必要があった。

## 影響と後続決定

このADRの「外部MCPは`ProposeOnly`」「採用は信頼済みFloat UIだけ」というトランスポート単位の権限方針は、[ADR-0109](0109-shared-production-skills-api.md)で更新された。現在はトランスポートではなく、認証済みの主体に付与された権限で操作を判定する。外部Agentにも`ExecuteSafe`を付与でき、許可された操作はCommandBusを通じてプロジェクトへ反映できる。

現在もCommandBusによる検証、リビジョン確認、Batchの全件適用または全件拒否、認証済みの主体に結び付く権限が必要である。[ADR-0132](0132-reversible-edits-need-no-approval.md)では、破壊的操作をUndoで戻せない操作に限り、Draftカードの「採用」を一回の明示操作として扱う。カード操作の後にネイティブダイアログを重ねる当時の決定は更新された。このADRのテスト名と検証記録は当時の仕様を示し、現在の権限方針を定めない。

## 当時の検証

- `propose_only_connections_must_wait_for_trusted_ui_adoption`
- `execute_safe_commits_but_propose_only_rejects_direct_execution`
- `bridge_proposal_ui_adoption_and_mcp_history_share_one_command_bus`
- MCP stdioプロセステストで、構造化された`permission_denied`応答とUI向け案内を確認した。
