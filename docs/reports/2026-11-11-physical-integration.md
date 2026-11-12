# Float Physical integration verification

The seven registered instrument families and all 23 models pass the combined acceptance battery. The measured source is `a88f7af0917dfff43e02e72fb5b78b4ed229de7a`. Changes after this source are documentation only.

## Instrument measurements

Apple M4 Max, macOS 27.3, Rust 1.97.0. Pitch checks span 44.1/48/88.2/96 kHz; the reported error is the largest absolute measured error over every model and tested note, including six stretched/inharmonic partials for piano and mallets. Fundamental-only estimates print two decimal places.

Level measurements use 48 kHz and both stereo channels over one second. The single note is MIDI 48 at velocity 127 with default controls. The chord sends ten chromatic notes 48–57 at velocity 127 with maximum CC1 and pressure and the instrument's full-polyphony mode enabled; instruments with fewer than ten voices steal voices normally. Single-note ranges span models. Chord peaks and realtime factors are the largest over the models.

Release realtime factors time two seconds of audio with every declared voice held. A factor below 1.0 is faster than realtime. These are one acceptance run, not a statistical performance benchmark.

| Instrument | Models | Voices | Worst pitch error (cent) | Single peak (dBFS) | Chord peak (dBFS) | Full-polyphony RTF |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| float.piano | Grand piano, Upright piano | 48 | 2.9079 | -13.20 to -12.78 | -2.43 | 0.1286 |
| float.epiano | Tine (electromagnetic), Reed (electrostatic) | 32 | 0.2900 | -12.47 to -12.43 | -2.46 | 0.0359 |
| float.pluck | Nylon guitar, Steel guitar, Electric bass, Harp | 16 | 0.4100 | -13.42 to -10.95 | -4.77 | 0.0140 |
| float.strings | Violin, Viola, Cello, Contrabass | 8 | 3.8800 | -17.26 to -16.82 | -0.52 | 0.0438 |
| float.winds | Flute, Clarinet, Alto Sax | 4 | 2.6600 | -13.35 to -13.14 | -1.16 | 0.0142 |
| float.brass | Trumpet, Trombone, Horn | 4 | 0.7400 | -12.90 to -12.29 | -0.65 | 0.0141 |
| float.mallets | Marimba, Vibraphone, Glockenspiel, Tubular bells, Kalimba (thumb piano) | 24 | 0.0014 | -17.58 to -14.25 | -0.15 | 0.0090 |

### Gain-staging exceptions

All strings and mallets models retain lower single-note levels to preserve chord headroom without a limiter or voice-count-dependent gain. Raising each model just to the lower target boundary of -13.5 dBFS would already make its measured chord exceed 0 dBFS. The other five families meet -12 ± 1.5 dBFS for the default single-note fixture. The shared level test enforces that tighter target for those five families and retains the original lower bound for the documented exceptions.

The winds-specific two-second chord test additionally maximizes CC2, CC1 and pressure on MIDI 60–69. Flute/clarinet/saxophone peaks are 0.9888733/0.9853836/0.96777236. The first combined gate exposed clipping after the initial gain increase; reducing the fixed output gains restored this existing test without weakening its assertions.

## Integration

Piano was already present at `f7320777` when integration started. The remaining branches were merged in the requested order:

| Family | Branch tip | Integration merge |
| --- | --- | --- |
| piano | f7320777 | already integrated |
| epiano | 8fe73d24 | 72d6c871 |
| strings | 876681bb | 2e31a98c |
| winds | b43a021d | 03597429 |
| brass | 0ff8cad2 | 133865c2 |
| mallets | 7c9e6930 | 045f0a57 |

All six branch tips are ancestors of the measured source. All 23 branch model cases remain in the shared battery. Both oracle fixes survive: `13b9bafd` measures centroid through Nyquist; `607abd52` locates the spectral main lobe before refining.

Explicit instrument module declarations make every instrument discoverable by `cargo fmt`. The performance harness sets declared `poly` maxima and disables `mono_legato`. The registry uses the requested presentation order and names. The generic physical editor uses English/Japanese parameter labels and a localized instrument accessibility label; the locale test checks all seven instrument names, all current parameter IDs and all 23 model labels.

## Gates

All commands below exited 0 on the measured source. Rust logs and command exit receipts are in the owned worktree's ignored `tmp/gates/`; frontend logs are `tmp/frontend-*-final.log`.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `cargo clippy -p float-dsp -p float-plugin -p float-core -p float-tools -p float-engine --all-targets -- -D warnings` | pass |
| `cargo test -p float-dsp -- --nocapture` | 149 passed, 7 ignored |
| `cargo test -p float-plugin` | 47 passed |
| `cargo test -p float-core physical -- --nocapture` | 1 passed |
| `cargo test -p float-tools physical -- --nocapture` | 1 passed |
| `cargo test -p float-engine physical -- --nocapture` | 5 passed |
| `cargo test --release -p float-dsp --test physical full_polyphony_realtime_factor -- --ignored --nocapture` | 1 passed, covers all 23 models |
| `bun run test` in `apps/desktop` | 123 Vitest files / 1371 tests passed, 28 Node tests passed |
| `bunx tsc -b` in `apps/desktop` | pass |
| `bun run build` in `apps/desktop` | pass |

DSP totals are summed across distinct test executables and doc-tests. Its ignored cases are optional diagnostic/performance entrypoints; the required shared release performance entrypoint was executed explicitly. The engine gate includes `physical_registry_renders_midi_after_project_roundtrip_without_rt_allocations`, which loops over all seven registry entries, saves/reloads nondefault model state, compares original/restored audio, tests MIDI/no-MIDI controls, and guards processing/events against allocation. Other engine tests matching the word physical concern graph/transport contracts rather than instrument families.

The frontend build emits existing dynamic-import and chunk-size warnings. Clippy emits no warnings. No failing required gate remains. Native GUI, installed application, user projects and hardware audio were outside this task's permitted scope.

## Demos

The default `physical_demo` invocation now renders every registered model and retains each branch's piano pedal, electric-piano syncopation, strings legato, winds/brass register and mallet transposition/pedal phrases.

`FLOAT_PHYSICAL_DEMO_OUT=/Users/maluyuu/.hermes/projects/float-daw/transport-physical-20261111/physical/demo-final cargo run --release -p float-dsp --example physical_demo` exited 0. All 23 saved WAV files were read back: 48 kHz stereo PCM16, ten seconds each, nonzero peaks below PCM saturation. `INDEX.md` beside the WAVs lists instrument/model, measured saved-file peak and duration.
