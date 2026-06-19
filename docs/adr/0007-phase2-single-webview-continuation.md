# ADR-0007: Phase 2 Continues with a Single Webview

- Status: Accepted
- Date: 2026-06-12

## Context

v3.3 requires reconsidering main-editor/AI-panel webview separation in Phase 2. The security
root is Core policy, native destructive confirmation, deny-by-default command ACLs, and
untrusted input validation. Splitting webviews would add focus, event routing, and A/B audio
ownership complexity without changing those Core guarantees.

## Decision

Continue with one exact-label `main` webview through Phase 2. Keep the AI panel as a React pane.
Do not expose MCP tokens, confirmation flags, filesystem access, or raw engine handles to it.
All new preview and analysis IPC commands receive explicit ACL entries and capability linting.

## Consequences

The frontend is not treated as a privilege boundary. Multi-webview separation will be
reconsidered when plugin GUIs or remote content create an independent renderer trust domain.
