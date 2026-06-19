# ADR-0008: MCP Authentication Token Lifetime

- Status: Accepted
- Date: 2026-06-12

## Context

Streamable HTTP needs a launch-scoped revocation boundary and a separate credential for every
approved connection. Session IDs identify MCP conversations and must not act as authorization.

## Decision

- Generate a random launch secret in Core memory at startup.
- After Core-owned connection approval, issue a random connection token namespaced by that
  launch secret.
- Record every issued token in a Core-owned in-memory registry. Merely matching the launch
  secret's token format is not authorization.
- Carry it only in `Authorization: Bearer ...`.
- Do not persist HTTP tokens to the project, webview storage, logs, or command history.
- Revoke the connection token on disconnect or explicit user action.
- Process exit invalidates the launch secret and every connection token.
- MCP session IDs remain transport identifiers and grant no permission.
- HTTP binds only to `127.0.0.1`; Host and configured Origin validation remain enabled.

The legacy UDS launch token remains for compatibility until peer-credential hardening is
complete.

## Consequences

Copied tokens cannot survive restart. Clients must reconnect and receive a newly approved
token. The in-memory registry permits per-token revocation before process exit.
