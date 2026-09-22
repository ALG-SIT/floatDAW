# AI Partner live acceptance harness

`scripts/ai_partner_accept.py` runs the ten fixed scenarios from the capability/UX audit against a temporary copy of a `.floatproj` directory. It launches the normal headless app, makes real `chat_ai` requests, records Drafts and one-second A/B Preview summaries, shuts the runtime down, and checks that the source project revision and `project.json` hash did not change.

The harness never adopts or rejects generated Drafts. It creates a private temporary config directory, puts runtime discovery outside the copied project, and deletes the work directory after shutdown. It refuses to copy a source project while its recovery lock indicates a live session. The source project path is not written into the JSONL file.

## Run

Build the normal debug binaries first, make sure LM Studio has the audited model loaded, and pass the actual project directory:

```bash
python3 scripts/ai_partner_accept.py \
  --project "/path/to/Prism.floatproj" \
  --provider lm_studio
```

The LM Studio defaults are `http://127.0.0.1:1234` and `qwen/qwen3.6-35b-a3b`. Gemini requires a model ID and a key available through the app's credential store or one of `FLOAT_GEMINI_API_KEY`, `GEMINI_API_KEY`, or `GOOGLE_API_KEY`:

```bash
python3 scripts/ai_partner_accept.py \
  --project "/path/to/Prism.floatproj" \
  --provider gemini \
  --model "<available Gemini model ID>"
```

Jev routing is enabled by default and resolves `FLOAT_JEV_API_KEY`, `JEV_API_KEY`, the app's credential store, or the desktop debug `.env` already supported by the app. Use `--no-jev` only for a provider-only comparison. Optional key flag values are environment variable names, never secret values. Secrets are inherited by the child runtime and are not put in process arguments, JSONL, or progress output. Gemini cloud consent is set only inside the temporary config because the operator explicitly selected the Gemini run.

Use `--output PATH` to choose a JSONL destination; otherwise the file is placed under ignored `artifacts/` with a timestamped name. `--timeout SECONDS` controls the request timeout. P10 sends a cancellation request after one second and then retries once; `--skip-cancel-retry` keeps P10 as a single request.

## JSONL records

The file contains one `inference` row for each live request and a final `run_summary` row. It records fixture ID and expected route, any route/context/schema/token/timing/validation/repair telemetry exposed by the RPC, measured client latency, Draft and command counts, and a summarized preview with raw audio omitted. The live response text and credential values are not stored.

The current `chat_ai` RPC response does not expose route, context bytes, schema bytes, prompt token usage, TTFT, tool-call time, or repair count. Those properties are recorded as JSON `null` with a `*_source` marker. The harness recursively recognizes camelCase and snake_case fields at any response nesting level, so adding telemetry later does not break the reader. `project_state_snapshot_bytes` is the byte size of `query_state`; it is explicitly not treated as the prompt context byte count.

For P10, the Draft and project-state snapshot is captured immediately after each request completes and before a retry starts. Cancel and retry records therefore report only Drafts created by their own attempt.

The Qwen loop-focused prompts are P04 gain, P05 reverb, P07 counter melody, and P08 full-song. Each request carries `reasoning_effort=off`, a bounded `max_output_tokens` (default 512), and `max_iterations` (default 2). The record contains provider prompt, completion, and reasoning token counts when returned; loop iteration count; tool-call completion; timeout; provider duration; and total request latency. `reasoning_effort_applied` and `max_output_tokens_applied` are `true` only when the runtime echoes matching telemetry, `false` on a mismatch, and `null` when the current RPC does not expose the value. This makes an unverified control state fail visibly instead of being reported as applied.

Draft creation is the validation boundary available in the current CLI: a returned Draft means the backend deserialized and accepted a proposal. When future RPC telemetry supplies a validation result or repair count, that value takes precedence. The response's `proposed_batch.commands` supplies the actual command count; the Draft's structured diff change count is recorded separately because one command can affect multiple entities.

The last row reports runtime shutdown, discovery-file removal, clean copied-project session lock, residual PID check, source-project hash equality, and whether the copied runtime's project revision stayed constant. `integrity_ok` covers those checks; a nonzero exit means one or more cleanup/integrity checks failed, or setup could not complete. Model quality remains visible per prompt in the JSONL validation fields.

## Offline contract tests

```bash
PYTHONDONTWRITEBYTECODE=1 python3 -B -m unittest scripts.test_ai_partner_accept
python3 -B scripts/ai_partner_accept.py --help
```

These tests exercise prompt stability, future-field collection, legacy null handling, preview audio omission, separate Draft command/change counts, secret redaction, source-copy safety, shutdown-state detection, and the Qwen control telemetry without contacting any provider. On 2026-09-22 all 10 tests passed; `--help` rendered successfully and `git diff --check` passed.

## 2026-09-22 Qwen loop-remediation verification

The loaded `qwen/qwen3.6-35b-a3b` model reproduced the failure before the provider change: P04 consumed 22,073 completion tokens, of which 22,072 were reasoning tokens, and timed out after 240 seconds without a tool result. Direct endpoint probes also showed that `/v1/chat/completions` still emitted reasoning when supplied the commonly used thinking-disable fields.

The production LM Studio adapter now uses `/v1/responses` with `reasoning.effort=none`, required closed-set function calling, use-case output caps, and Qwen's documented non-thinking sampling profile. The following post-change runs used the real headless runtime and normal `chat_ai` RPC. The JSONL files are local ignored artifacts and are named here for reproducibility:

| Scenario | Result | Provider telemetry | Draft / preview evidence |
| --- | --- | --- | --- |
| P04 relative gain | Accepted in 12.15 ms through the deterministic gain route | No model call; `route_reason=deterministic_relative_gain` | One Draft change; full-fidelity preview; source unchanged |
| P05 reverb | Accepted in 3.925 s | 2,483 input, 149 output, **0 reasoning** tokens; provider 3.904 s | One Draft change; full-fidelity preview; source unchanged |
| P08 full song | Accepted in 24.8 s total | Initial stage: 895 input, 294 output, **0 reasoning** tokens; provider 3.05 s | One Draft, 9 changes; preview -16.61 LUFS, -4.31 dBTP, 2,513 Hz centroid; source unchanged |

Artifacts: `artifacts/ai-partner-acceptance-20260922-103014.jsonl` (P04), `artifacts/ai-partner-acceptance-20260922-103104.jsonl` (P05), and `artifacts/ai-partner-acceptance-20260922-102119.jsonl` (P08). Each run shut down cleanly, removed runtime discovery state, left no residual process, and preserved the source project's hash and revision.

Jev remained enabled in code and is covered by routing tests, but the live shell used for these runs did not expose `FLOAT_JEV_API_KEY` or `JEV_API_KEY`; therefore these measurements used the deterministic local router and must not be treated as a live Jev API verification. P07 was not separately executed because the available fixture did not provide the required lead-note material; P08 provides the real non-silent music-generation check.
