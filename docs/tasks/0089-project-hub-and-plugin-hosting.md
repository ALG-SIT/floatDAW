# 0089: Project hub, preferences and practical AU/VST3 hosting

## Delivery order

1. Projectless startup state and Web home; settings without a project.
2. Factory samples/templates and self-contained user templates; recent projects.
3. General VST3 resolution, AU parameters/state, foreign instruments and catalog.
4. Multiple outputs, sidechains, routing persistence and latency compensation.
5. Isolated native plugin windows and built-in editors; bidirectional state.
6. Integration, real-device/plugin matrix, performance regression fixes and CI.

Each slice has its own branch/worktree, logical commits and verification record.
Orchestrator integrates shared contracts. Gemini 3.8 Flash owns UI implementation,
Claude Opus plugin internals, GPT-5.6 Luna startup/contracts and regression tests.
Muse Spark 1.3 joins independent review after its unavailable billing is restored;
the other three models cover it meanwhile. See ADR-0089 for boundaries.

## Acceptance gates (record measured results, not predictions)

- `cargo fmt --all -- --check` -> exit 0.
- `cargo clippy --workspace --all-targets -- -D warnings` -> exit 0.
- `cargo test --workspace` with training dependencies installed -> 0 failures.
- `cd apps/desktop && npm run build && npm test` -> exit 0.
- `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` -> exit 0 after RT transport changes.
- No-project native launch -> visible home, no New/Open message dialog, settings
  usable before project creation; cancel/invalid path leaves the home usable.
- Explicit-project/headless launch -> existing readiness, lock and shutdown tests pass.
- Template creation -> new valid destination, original unchanged, required media
  and states present, no session/automation secrets copied; conflicting destination
  rejected without modifying it. Factory samples render non-silent finite audio.
- Plugin insert/route/parameter/Undo -> expected state/revision through CommandBus;
  rejected batch -> unchanged state; old-schema load/save -> preserved audio routing.
- Native AUv2/VST3 effect/instrument -> scan, instantiate, signal/MIDI, parameters,
  state roundtrip and actual editor lifecycle results recorded by product/version.
- Multi-output routing and sidechain -> expected isolated output/trigger signals,
  compensated timing, no unintended duplicate mix or feedback cycle.
- `scripts/agent_accept.sh`, `scripts/plugin_degrade_matrix.sh`, golden render and
  native E2E -> exit 0; fixtures/degrade are not counted as commercial-plugin tests.
- `floatui snapshot` -> backend/frontend state agrees; `errors == []`; screenshots
  at normal and small window sizes; focus and reduced-motion checks recorded.
- Standard release runs at 48 kHz/256 frames, 1/8/32 tracks, windows closed/open:
  3 repetitions, 10 minutes standard load and 30 minutes stability. Record parent
  and child CPU/RSS, callback median/p99/worst, xrun, capture peak/RMS/non-finite/drop.
  Standard scenario requires xrun/drop/non-finite zero and callback p99 below its
  block deadline. Stress saturation is reported separately. Existing signal/golden
  tolerances remain unchanged. Supported rate/buffer and actual device variants are
  recorded separately, including absent physical loopback/MIDI hardware.
- Every pushed PR -> Actions inspected; failures repaired before completion.

## Progress

- 2026-09-13: baseline d068ae4, clean main; initial read-only investigations complete.
  Implementation started on isolated startup-runtime, startup-hub and plugin-runtime
  worktrees. No completed feature or live-plugin validation is claimed yet.

- 2026-09-13 停止時点: ユーザー指示により実装を中断。起動画面・設定・AU/VST3基盤は統合済み、マルチバス実グラフと最終実機/性能/CIは未完。[再開用引き継ぎ](../reports/0089-handoff-2026-09-13.md)を最新の状態とする。

- 2026-09-14: マルチバス実グラフ（ステージ実行、ポート route、route PDC、device buffer 配線）を `codex/multibus-engine-0089` に実装。workspace fmt/clippy/test（554 passed）、ゴールデン、Miri 成功。実機・UI・性能・PR は未実施。[進捗](../reports/0089-multibus-engine-progress.md)

- 2026-09-28: インストール済みAUv2/VST3の各エフェクト・楽器を保存再読込、実音声キャプチャ、UI、負荷測定で確認。単一オブジェクトのVST3編集コントローラ、製品バンドルへのホスト同梱、外部楽器の試聴、callback xrun計測を修正。Raumの特定パラメータ変更時のクラッシュ、内蔵音源のNullBackend xrun、長時間安定性など残課題は[実測レポート](../reports/2026-09-28-au-vst3-hosting-verification.md)を参照。
