//! Deterministic-shape throughput reporting for the built-in stereo processors.
//!
//! Timing is diagnostic only: CI asserts finite output, never wall-clock thresholds.

use std::hint::black_box;
use std::time::Instant;

use float_dsp::{Compressor, Limiter, Reverb, StereoDelay, StereoProcessor, ThreeBandEq};

const SAMPLE_RATE: u32 = 48_000;
const BLOCK_FRAMES: usize = 512;
const BLOCK_BUDGET_NS: f64 = BLOCK_FRAMES as f64 * 1_000_000_000.0 / SAMPLE_RATE as f64;
const SINGLE_EFFECT_BLOCKS: usize = 256;
const SCALE_BLOCKS: usize = 32;

fn input_block() -> Vec<f32> {
    (0..BLOCK_FRAMES)
        .flat_map(|frame| {
            let phase = std::f32::consts::TAU * 997.0 * frame as f32 / SAMPLE_RATE as f32;
            let sample = phase.sin() * 0.25;
            [sample, -sample * 0.75]
        })
        .collect()
}

fn measure_blocks(
    name: &str,
    blocks: usize,
    samples: &mut [f32],
    mut process: impl FnMut(&mut [f32]),
) {
    for _ in 0..8 {
        process(black_box(samples));
    }

    let started = Instant::now();
    for _ in 0..blocks {
        process(black_box(samples));
    }
    let elapsed_ns = started.elapsed().as_nanos() as f64;
    let block_ns = elapsed_ns / blocks as f64;
    let realtime_ratio = block_ns / BLOCK_BUDGET_NS;
    let checksum = samples.iter().map(|sample| f64::from(*sample)).sum::<f64>();
    black_box(checksum);
    assert!(samples.iter().all(|sample| sample.is_finite()));
    println!(
        "dsp_throughput name={name} frames={BLOCK_FRAMES} blocks={blocks} block_ns={block_ns:.0} realtime_ratio={realtime_ratio:.6} checksum={checksum:.9}"
    );
}

#[test]
fn builtin_effect_block_throughput_is_reported_without_a_timing_gate() {
    let mut eq = ThreeBandEq::new(SAMPLE_RATE);
    let mut samples = input_block();
    measure_blocks("eq", SINGLE_EFFECT_BLOCKS, &mut samples, |samples| {
        eq.process_stereo(samples);
    });

    let mut compressor = Compressor::new(SAMPLE_RATE);
    let mut samples = input_block();
    measure_blocks(
        "compressor",
        SINGLE_EFFECT_BLOCKS,
        &mut samples,
        |samples| compressor.process_stereo(samples),
    );

    let mut limiter = Limiter::new(SAMPLE_RATE);
    let mut samples = input_block();
    measure_blocks("limiter", SINGLE_EFFECT_BLOCKS, &mut samples, |samples| {
        limiter.process_stereo(samples)
    });

    let mut delay = StereoDelay::new(SAMPLE_RATE);
    let mut samples = input_block();
    measure_blocks(
        "stereo_delay",
        SINGLE_EFFECT_BLOCKS,
        &mut samples,
        |samples| delay.process_stereo(samples),
    );

    let mut reverb = Reverb::new(SAMPLE_RATE);
    let mut samples = input_block();
    measure_blocks("reverb", SINGLE_EFFECT_BLOCKS, &mut samples, |samples| {
        reverb.process_stereo(samples)
    });

    report_reverb_scaling();
}

fn report_reverb_scaling() {
    for (tracks, effects_per_track) in [(1, 1), (8, 1), (8, 2), (16, 4)] {
        let mut processors = (0..tracks)
            .map(|_| {
                (0..effects_per_track)
                    .map(|_| Reverb::new(SAMPLE_RATE))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let mut track_samples = (0..tracks).map(|_| input_block()).collect::<Vec<_>>();
        measure_blocks(
            &format!("reverb_{tracks}x{effects_per_track}"),
            SCALE_BLOCKS,
            &mut [],
            |_| {
                for (chain, samples) in processors.iter_mut().zip(&mut track_samples) {
                    for processor in chain {
                        processor.process_stereo(samples);
                    }
                }
                black_box(&track_samples);
            },
        );
        assert!(
            track_samples
                .iter()
                .flatten()
                .all(|sample| sample.is_finite())
        );
    }
}
