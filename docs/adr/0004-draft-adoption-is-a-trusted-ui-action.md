# ADR 0004: Draft Adoption Is a Trusted UI Action

- Status: Accepted
- Date: 2026-06-11

## Context

Report 0006 allowed a `ProposeOnly` MCP connection to call `adopt_draft` for a safe
proposal. That made `propose_commands` followed by `adopt_draft` equivalent to direct
execution and contradicted the meaning of `ProposeOnly`.

Phase 0 now has a resident Tauri Core process and a human review surface. Pending
drafts are process-wide so an MCP connection can propose while the trusted UI decides
whether to adopt or reject.

## Decision

- `ProposeOnly` connections may create and reject their own drafts but may not adopt.
- The rejection error includes the hint: `Wait for a user to adopt the proposal in the Float DAW UI.`
- `ExecuteSafe` connections may adopt their own non-destructive drafts.
- Destructive drafts can only be adopted through the trusted desktop façade after a
  Core-owned native dialog returns approval.
- Trusted UI adoption preserves the proposing AI session as the committed history
  actor. The human review decision is represented by the trusted adoption path rather
  than by changing the command actor to `User`.
- No MCP or WebView request contains a caller-controlled `confirmed` field.

## Consequences

- External default MCP access is genuinely propose-only.
- Headless standalone users that intentionally select `ExecuteSafe` retain safe adopt.
- Draft storage must be shared by Tool API connections in one resident process.
- Future audit work may add a separate human-review record without changing the command
  actor.

## Verification

- `propose_only_connections_must_wait_for_trusted_ui_adoption`
- `execute_safe_commits_but_propose_only_rejects_direct_execution`
- `bridge_proposal_ui_adoption_and_mcp_history_share_one_command_bus`
- MCP stdio process test checks the structured `permission_denied` response and UI hint.

## Superseded policy

このADRの「外部MCPはProposeOnly」「採用は信頼済みFloat UIだけ」という権限方針は、
[ADR-0109](0109-shared-production-skills-api.md)で更新された。現在はtransportではなく
認証済みprincipalに付与された権限を基準とし、外部Agentにも`ExecuteSafe`を付与できる。
CommandBusによる検証・原子的commit・履歴は引き続き必須である。このADRの旧テスト名や
当時の検証記録は、その時点の仕様を示すもので現在の権限方針を規定しない。
