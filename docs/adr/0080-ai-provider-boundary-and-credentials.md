# ADR 0080: AI provider boundary, proposal routing, and credentials

## Status

Accepted for task 0080.

## Context

The desktop currently turns a few keywords into a hard-coded `Batch`. The product
already has the authoritative pieces an AI must use: the Action Registry, project
snapshot queries, schema-validated `Batch` values, process-wide drafts, preview,
trusted-UI adoption, history, and Undo. The same Tool API is also exposed to external
agents over MCP stdio, the resident bridge, and authenticated loopback HTTP.

Adding model providers must not create another editing path or place credentials in a
project, settings JSON, history, prompts, logs, or the WebView's persistent storage.

## Decision

1. Provider HTTP clients live in the desktop's non-RT layer behind one replaceable
   `AiProvider` boundary. Ollama and LM Studio share an OpenAI-compatible adapter;
   Gemini uses its current `generateContent` API adapter.
2. A provider may return explanatory text and a schema-constrained proposal tool call.
   A proposed `Batch` is deserialized and submitted to the existing in-process
   `ToolApi` with `ActionSource::Ai`. It is never committed by the provider response.
   Preview, partial-plan editing, adoption, rejection, stale-base handling, and Undo
   remain the existing trusted UI flow.
3. Before answer generation, a typed router selects conversation, project-aware answer,
   editable proposal, or clarification and independently selects the minimum context
   slices required. TypeSafe Jev is preferred when the user configured a key and
   explicitly consented; otherwise the selected answer provider performs a JSON-only
   routing pass. General conversation and clarification cannot load project context or
   editing capabilities. A low-confidence or invalid routing result degrades to a
   project-aware answer with no editing capability.
4. Provider context can contain the current engine-generated project summary,
   selected-target detail, timeline structure, plug-in catalog, Action Registry, and
   Batch schema, but only the slices chosen by the router. Audio bytes and arbitrary
   project files are excluded. The Batch schema is exposed only for an editable
   proposal, and provider output still crosses the existing proposal boundary.
5. Local endpoints default to Ollama `127.0.0.1:11434` or LM Studio
   `127.0.0.1:1234`. Plain HTTP is accepted only for loopback hosts. Redirects are
   disabled. Gemini uses HTTPS. Authorization headers are created only by the matching
   provider and are never forwarded across redirects or provider kinds.
6. API credentials are held by a secret-store interface. Production uses the OS
   credential store; an explicitly selected session-only value is kept only in
   process memory. Settings persist provider kind, endpoint, model, and consent flags,
   but never a secret. Secret wrappers redact `Debug`/`Display`, and errors presented to
   the UI are sanitized. Debug builds may also load `FLOAT_GEMINI_API_KEY` and
   `FLOAT_JEV_API_KEY` from the ignored `apps/desktop/.env`; release builds never use
   this development fallback.
7. Conversation history is application state, not project state. Requests are
   cancellable and bounded by timeouts. Provider absence, invalid credentials, rate
   limits, malformed JSON, and schema violations disable only the AI request, never
   project editing, audio, or MCP. OpenAI-compatible providers stream user-facing text
   deltas to the conversation while tool-call names and arguments remain private until
   the complete response is validated.
8. External MCP reuses the existing transports and launch-scoped grants. The desktop
   may display the bound endpoint, issue/revoke a token, and generate copyable client
   configuration, but it does not rewrite another application's configuration.
   The packaged desktop executable delegates `--mcp-stdio --project PATH` to the same
   stdio launcher as the development `float-daw` binary, so a copied Claude Desktop
   configuration refers to an executable that actually ships with the application.
   **Superseded:** the former `ProposeOnly`-only external default and UI-only adoption
   rule are updated by [ADR-0109](0109-shared-production-skills-api.md). An external
   principal may be granted `ExecuteSafe`; edits still go through CommandBus and the
   shared revision, validation, and atomicity boundaries.

## Minimum vertical slice

Task 0080 is complete only when one OpenAI-compatible local provider and Gemini both
perform real provider calls through the same boundary, a schema-valid result becomes
an existing draft, the user can adopt it and Undo it, and the MCP connection screen
provides usable endpoint/stdio configuration plus grant revocation. Settings-only or
chat-only work is not completion.

## Verification consequences

- Provider adapters are tested with a local mock server for models, success, timeout,
  cancellation, 429/5xx, malformed output, schema rejection, and redaction.
- Historical task-0080 verification checked that the provider could not bypass
  `ProposeOnly`; current authorization behavior is specified by ADR-0109. Base-revision
  checks, CommandBus validation, draft adoption, and Undo remain applicable.
- MCP integration proves external proposal visibility and trusted adoption without
  exposing a bearer token in committed documentation or logs.
- Local-provider failure and missing Gemini credentials must leave normal DAW startup,
  save/reopen, and editing tests green.
