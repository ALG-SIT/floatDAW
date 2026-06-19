# ADR-0005: Draft Expiry and Disconnect Retention

- Status: Accepted
- Date: 2026-06-12

## Context

Drafts are process-wide so an external ProposeOnly connection can disconnect while the
trusted desktop UI is still reviewing its proposal. Unlimited retention is a memory and
staleness risk, while immediate deletion on disconnect makes review unreliable.

## Decision

- Pending drafts expire 30 minutes after creation.
- The store is capped at 100 records.
- Disconnect does not delete a draft. It remains reviewable until expiry.
- Rejected and expired records remain visible until the UI invokes cleanup.
- Adopted records are removed immediately.
- Preview/adopt operations accept only Pending, unexpired records.

## Consequences

Disconnected proposals remain reviewable, but cannot live indefinitely. The lifecycle is
explicit in `DraftStatus`; cleanup is a trusted UI operation. Persistence across process
restart is intentionally not provided.
