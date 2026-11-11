# Physical DSP primitives

`core` contains allocation-free processing primitives. `DelayLine::new` allocates its buffer; reads, writes and resets reuse it. `DelayLine::read` uses four-point Lagrange interpolation and supports delays from two samples to its configured maximum. `Allpass1::thiran` provides a first-order fractional allpass. `OnePole`, `OneZero`, `Biquad` and `DcBlocker` retain their history. Reset history before reusing a voice.

`solve_loop_loss` returns the gain and pole of a one-pole loop filter for two T60 targets. `ModalBank<N>` stores mode coefficients and history in separate arrays. `Noise` produces reproducible samples from a nonzero seed; `Smoothed` and `Envelope` advance once per sample. Construct objects outside the audio callback when configuration requires allocation.

## Adding an instrument

Create `physical/<name>.rs` with a public constructor `new(u32)`, a `PARAMETERS` table and an implementation of `PhysicalModel` in that file. Add one row to the `instruments!` table in `mod.rs`: module name, type, stable ID, display name and polyphony. Declare the module explicitly in `mod.rs` so rustfmt discovers the file; the table generates the catalog and constructor. Register implemented instruments only. Keep `PhysicalInstrument` and `PhysicalModel` signatures stable. `PhysicalInstrument::new(id, sample_rate)` returns `None` for an unknown ID. The host serializes processing and event delivery on the same audio thread.

Scopes 0–15 identify timeline channels and 16–31 identify audition channels. `VoicePool` releases the oldest held matching note, tracks sustain independently per scope, and steals the quietest released voice before the oldest held voice. `has_live_notes` reports active voices and release tails only in audition scopes 16–31. Voice buffers are allocated by the constructor. Reset clears delay and body history. `Body<N>` combines a modal bank with two diffuse allpass delays. Pluck keeps body state per scope so CC120 and CC123 clear only the addressed scope.

`float.pluck` provides model values 0–3 for nylon, steel, bass and harp. Its parameters are `model`, `palm_mute` and `level`. Waveguides use a position comb, velocity-dependent excitation smoothing, two coupled polarisations and per-note loop loss. Steel and bass include dispersion.

## Acceptance battery

Add one `Case` per model to `tests/support/mod.rs`. Supply the ID, model value, MIDI tuning notes spanning the instrument's range, and low/middle/high `(note, EnvelopeCheck)` entries. Use `Decay { min, max }` for T60 bounds in seconds or `Sustain { min, max }` for the late-to-early RMS ratio. Set `early` and `late` RMS windows in seconds, the release-to-silence deadline, polyphony and the maximum realtime factor. Set `partial_target` to a function of MIDI note and partial number to check up to six spectral peaks; return `0.0` for partial numbers the instrument does not have rather than repeating a target. The expectation must come from reference data or closed-form physics written out in the test, never from the model's own functions; for piano it returns `f0 * n * sqrt(1 + B * n²)` for a measured inharmonicity B. Set it to `None` for fundamental-only tuning. The pluck cases cover E2–E6 for nylon and steel, E1–E5 for bass, and C1–C7 for harp.

`tests/support/physical.rs` exports `tuning`, `lifecycle`, `timbre`, `levels`, `performance` and `realtime`. The integration tests run these functions for every case; no instrument-specific check is required. Tuning covers four sample rates, deterministic samples and five-cent accuracy. Lifecycle checks scoped sustain, release and exact silence after resetting an audible voice. Timbre measures four velocity centroids and per-register T60 at 44.1, 48, 88.2 and 96 kHz. Levels check both channels for one full-velocity note and a ten-note chord. Performance holds the configured voices for two seconds and compares elapsed time with audio duration. Realtime checks events, processing and reset using the allocation and deallocation guard; its integration test calibrates both detection paths in debug builds. The support module also exports `render`, `frequency`, `rms` and `centroid` for additional signal analysis.

```sh
cargo test -p float-dsp
cargo clippy -p float-dsp --all-targets -- -D warnings
cargo fmt -p float-dsp -- --check
cargo test --release -p float-dsp --test physical full_polyphony_realtime_factor -- --ignored --nocapture
FLOAT_PHYSICAL_DEMO_OUT=tmp/physical-p1/demo cargo run --release -p float-dsp --example physical_demo -- float.pluck
```

Replace `float.pluck` with any registered ID. The demo reads the `model` parameter bounds from registry metadata and renders a ten-second stereo WAV for each model; an instrument without that parameter produces one WAV. `examples/physical_measure.rs` emits floating-point pluck probes for spectral and decay analysis.
