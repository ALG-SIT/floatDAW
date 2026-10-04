# ADR-0100: Calibrate whole-file spectrum summaries

- Status: Accepted
- Date: 2026-10-03
- Owners: Float DAW maintainers

## Decision

`analyze_interleaved` spectrum summaries process the complete input in bounded,
non-overlapping windows. A radix-2 FFT with Hann-window power normalization
produces one-sided band power; each channel's mean-square contribution is
averaged across channels, then reported as dBFS. The centroid uses normalized
magnitude weights across the same windows. Bins cover 20 Hz through Nyquist,
including frequencies above 12 kHz at 48 kHz sample rate. Stereo channels are
analyzed independently so antiphase audio cannot cancel.

This corrects `SpectrumSummary` values consumed by audio analysis and training
records. Existing schema-v1 records may contain values from the former
last-window, unnormalized calculation; do not mix old and new measurements in
a training set without regenerating or otherwise versioning those measurements.
The short-window calibration check uses a 1 kHz, 0.25-amplitude tone followed
by an equal silent tail at active lengths from 128 to 4096 frames. The maximum
observed band-power deviation from whole-file mean-square energy was 0.67 dB
at 128 active frames; all longer cases were within 0.16 dB. Very short or
strongly non-stationary fragments therefore retain finite-window estimation
error.

The `mix_features` v2 contract remains independent and unchanged. It extracts
its own seven relative-energy bands and spectral-center feature, and its
contract explicitly freezes feature values for existing training records and
models (`crates/float-dsp/src/mix_features.rs`).
