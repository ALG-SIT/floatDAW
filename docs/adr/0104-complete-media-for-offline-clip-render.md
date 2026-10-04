# ADR-0104: Read complete media when rendering offline audio clips

- Status: Accepted
- Date: 2026-10-04

## Context

After reopening a stock-only demo, some source STEM exports differed during
their first ten seconds even though their media hashes and full-master PCM
matched. Unpitched offline clips used `MediaBuffer::sample_at`, whose finite
real-time read-ahead ring returns silence for uncached frames. Fast offline
rendering or a source-STEM rewind can outrun that ring. ADR-0101 had already
addressed the same boundary in pitch/stretch precompilation, but not ordinary
offline clip rendering.

## Decision

Pass the existing offline render mode to clip sample access. Offline unpitched
audio reads `MediaBuffer::samples()`, including mapped proxies, with the same
frame/channel indexing and out-of-range padding. Live audio continues using
`sample_at` and its bounded streaming ring. Complete mapped access can fault
pages and therefore remains outside the real-time callback.

## Validation and consequences

The resident-versus-streaming regression primes a 256-frame ring far from the
requested clip. Before the fix, the requested 128-frame offline block was
entirely silent and incurred 128 misses; the resident reference was nonzero.
After the fix, the miss delta is zero and PCM matches exactly. Real repeated
source-STEM exports are checked independently in the demo verification report.
No schema, command, media-cache policy, dependency, or unsafe code changes.
