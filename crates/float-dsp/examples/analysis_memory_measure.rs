//! Measures full-analysis memory use on a deterministic 48 kHz stereo tone.

use float_dsp::{AnalysisKind, analyze_interleaved};

fn main() {
    let rate = 48_000_u32;
    let frames = 3_000_000_usize;
    let samples = (0..frames)
        .flat_map(|frame| {
            let phase = std::f64::consts::TAU * 440.0 * frame as f64 / f64::from(rate);
            [(0.2 * phase.sin()) as f32, (0.15 * phase.sin()) as f32]
        })
        .collect::<Vec<_>>();
    let summary = analyze_interleaved(&samples, 2, rate, AnalysisKind::Full);
    println!(
        "frames={} loudness={:?} spectrum={:?}",
        summary.frames, summary.loudness, summary.spectrum
    );
}
