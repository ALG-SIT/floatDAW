# ADR-0102: Reset offline VST3 components on the control thread before settling

- Status: Accepted design; native and package acceptance in progress
- Date: 2026-10-04

## Context

Offline graphs retain external plug-in children across exports to avoid repeatedly loading sample libraries. Cycling only `IAudioProcessor::setProcessing` did not clear all retained Kontakt instrument state. In repeated exports of the same unchanged project, the final held Strings phrase and its release increased substantially while most earlier phrases remained similar. A full component activation cycle stabilized the phrase, but `IComponent::setActive` is a UI-thread operation. Running that cycle from the sandbox processing worker would violate the VST3 SDK contract.

A reset can also restart asynchronous vendor initialization. A cached processor identity proves ownership, not completion of its initialization after reset. Settling before reset, or skipping settling for an unchanged cached identity, therefore does not protect the subsequent export.

## Decision

Route VST3 offline reset through the sandbox child's designated main/control thread. Quiesce the processing worker using the existing pause protocol, stop processing, deactivate and reactivate the component, resume processing, and publish its latency before releasing the worker. Preserve the loaded component state; do not reload a preset or substitute an instrument. A lifecycle failure marks the child unhealthy and leaves processing paused. Remove the direct processing-worker VST3 reset path. AU reset retains its existing backend operation.

Each offline pass resets processors before bounded settling. Clear the prepared-processor cache after reset, then run the existing paced silent settling phase and cancellation checks. Use the actual 128-frame offline render size for settling, bounded by the child capacity. After settling, drain warmup output and rebase host-side sequence and cached block-shape state without another plugin reset. Otherwise warmup frames can enter the render latency FIFO or add an extra block of silence. The existing multibus bit-exact service/direct-graph comparison covers this regression. Retain `plugin_load_readiness_unverified`: neither a silent settling phase nor observed note attacks is a vendor readiness API. Production printing must additionally verify the actual source keys and velocities, independent complete prints, and observed source-capture health.

Use a VST3-specific 100-second control-response deadline covering the existing 90-second worker-quiesce deadline. Other control operations and AU reset retain their existing deadlines. Reset runs outside the host RT callback; the shared-memory layout and RT audio algorithm are unchanged. Offline children are distinct from live playback children, and retained processors are reused only from the offline graph's own pool.

## Consequences

Every external-plugin offline pass incurs a fresh settling phase. Stock-only renders have no external processors to settle. A failed reset becomes an export error rather than an apparently successful print with unknown retained state. Asynchronous sample-loading completion remains unverified at the SDK level.

Cancellation during a synchronous VST3 lifecycle operation can remain pending until that operation completes or its control deadline expires. Subsequent settling checks cancellation before rendering. This change does not claim immediate interruption of a vendor call.

## Validation

The delayed-loader regression covers retained processor identity followed by reset and reinitialization. Sandbox regressions check quiescence, control-thread execution, successful resume, and failure without resume. The SDK-backed component-restart regression checks state and output when the AGain fixture bundle is available; it was explicitly skipped on this host because the fixture bundle was absent. The SDK bridge itself is compiled. Native Kontakt exports provide separate vendor-runtime evidence. Native repeated exports, source note-window measurements, and factory/package acceptance are recorded in `docs/reports/2026-10-03-demo-audio-verification.md`; automated attack-window activity is not proof of each overlapping note's identity or a human listening review.
