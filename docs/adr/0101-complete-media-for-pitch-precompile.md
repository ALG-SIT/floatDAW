# ADR-0101: Read complete media when precompiling pitch and stretch

- Status: Accepted
- Date: 2026-10-03

## Context

An audio clip with a pitch offset rendered correctly immediately after import,
but lost most of its sound after the saved project was reopened. Import used a
resident media buffer; reopen used a streaming proxy. Graph compilation read
the complete clip through `MediaBuffer::sample_at`, an RT accessor whose bounded
read-ahead ring returns silence for uncached pages. Those temporary cache misses
became permanent silence in the precompiled pitched buffer.

## Decision

Pitch/stretch precompilation reads `MediaBuffer::samples()` on the non-RT graph
compilation thread. This exposes the complete resident or mapped proxy. Frames
outside the source buffer retain the existing zero-padding behavior. The RT
streaming path continues to use its bounded read-ahead mechanism.

## Validation and consequences

`pitched_streaming_reload` compares resident and proxy-backed versions of a
stereo source in four distant timeline sections. Before the fix the maximum
sample difference was 0.38743827; after the fix all sections agree within 1e-6.
The real 191-second persisted project reproduction is also checked through the
desktop export command. No schema, commands, dependencies, or unsafe code change.
Mapped pages may fault during graph compilation, which is intentionally non-RT.
