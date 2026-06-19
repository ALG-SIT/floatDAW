# Phase 3 Hardware Sign-Off Checklist

Date: 2026-06-15
Owner: maluyuu

Software acceptance is complete. These checks require physical devices,
platform drivers, or third-party binaries and are not Codex-closeable.

## Mac Studio / CoreAudio

- [ ] 48 kHz / 128 frames, 64 host-loaded Float EQ+Comp tracks, 10 minutes.
- [ ] Record callback interval median/p99/max/xrun and DSP duration statistics.
- [ ] Audibly verify EQ and compressor automation at block boundaries.
- [ ] Verify preset/state graph swaps while playback remains continuous.
- [ ] Verify PDC impulse/null alignment with a CLAP reporting non-zero latency.
- [ ] Approve, reconnect, revoke one HTTP grant, and reject a disallowed Origin
      through the packaged desktop application.
- [ ] Record cold-start time and idle RSS.

## Windows Notebook / WASAPI

- [ ] Repeat the 64-track 48 kHz / 128-frame run in shared mode.
- [ ] Record callback interval median/p99/max/xrun and DSP duration statistics.
- [ ] Verify isolated scanner crash containment with a malformed `.vst3` bundle.
- [ ] Repeat packaged-desktop HTTP approval/reconnect/revoke/Origin checks.
- [ ] Record cold-start time and idle RSS.

## Third-Party CLAP Contract Matrix

- [ ] Parameter enumeration and inactive/active flush.
- [ ] State round-trip and malformed-state rejection.
- [ ] Static and dynamic latency reporting followed by PDC graph rebuild.
- [ ] Main-thread callback request handling.
- [ ] Remove/replace while the old graph is still referenced by RT.
- [ ] Confirm that third-party RT violations are reported as unsupported risk;
      Phase 3 does not claim sandboxing or foreign-code RT safety.

## Phase 4 VST3 Handoff

- [ ] Replace the feasibility stand-in with SDK-backed component/controller
      instantiate, processing, parameter, and state support.
- [ ] Keep the Phase 3 isolated scanner and crash-containment boundary.

