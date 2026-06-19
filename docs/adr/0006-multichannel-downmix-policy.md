# ADR-0006: Multichannel Proxy Downmix Policy

- Status: Accepted
- Date: 2026-06-12

## Context

The current engine output is stereo. Phase 0 duplicated mono proxies and used the first two
channels of wider proxies, but this behavior was not a formal project contract.

## Decision

For Phase 2:

- mono is duplicated to left and right;
- stereo is passed through;
- media with more than two channels uses channels 1 and 2 only;
- no implicit surround coefficient matrix is applied.

The policy is deterministic and preserves the existing golden audio path. A future explicit
`DownmixMatrix` project field is required before introducing center/LFE/surround coefficients.

## Consequences

Existing projects remain bit-exact. Multichannel imports can omit meaningful channels, so the
UI and Tool API must not claim standards-based surround downmixing.
