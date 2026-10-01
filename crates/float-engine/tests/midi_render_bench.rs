//! Benchmark for measuring MIDI note rendering performance before and after optimization.

use std::collections::HashMap;
use std::hint::black_box;
use std::time::Instant;

use float_core::{
    BeatTick, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, CommandBus, Db,
    MidiClipContent, MixerState, Note, Project, ProjectId, ProjectMeta, TimeSignature, Track,
    TrackId, TrackKind, TrackMixState,
};
use float_engine::{AudioBackendAdapter, EngineService, NullBackend, StreamRequest};
use uuid::Uuid;

const SAMPLE_RATE: u32 = 48_000;
const BLOCK_FRAMES: usize = 128;
const TRACK_COUNT: usize = 32;
const BLOCKS_PER_RUN: usize = 400; // 400 * 128 = 51,200 samples (~1.067s @ 48kHz)
const WARMUP_BLOCKS: usize = 50;

fn project_id(val: u128) -> ProjectId {
    ProjectId::from_uuid(Uuid::from_u128(val))
}

fn track_id(val: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(val))
}

fn clip_id(val: u128) -> ClipId {
    ClipId::from_uuid(Uuid::from_u128(val))
}

fn midi_note(start: i64, len: i64, key: u8, velocity: u8) -> Note {
    Note {
        channel: 0,
        start: BeatTick::new(start).unwrap(),
        len: BeatTick::new(len).unwrap(),
        key,
        velocity,
    }
}

fn build_benchmark_project() -> Project {
    let tempo_map = float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap();
    let meta = ProjectMeta::new(
        1,
        project_id(1),
        SAMPLE_RATE,
        tempo_map,
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();

    let mut tracks = Vec::with_capacity(TRACK_COUNT);
    for t in 0..TRACK_COUNT {
        let t_u128 = (t + 1) as u128;
        // 4-note chord spanning 1.0s (1,920,000 ticks @ 120BPM).
        // The measured window includes its release and the following silence.
        let root = (36 + (t % 24) * 2) as u8; // root between 36 and 82
        let chord_notes = vec![
            midi_note(0, 1_920_000, root, 100),
            midi_note(0, 1_920_000, (root + 4).min(127), 90),
            midi_note(0, 1_920_000, (root + 7).min(127), 95),
            midi_note(0, 1_920_000, (root + 11).min(127), 85),
        ];

        let clip = Clip::new(
            clip_id(t_u128 * 100),
            ClipPlacement::Musical {
                start: BeatTick::ZERO,
            },
            ClipExtent::Musical {
                len: BeatTick::new(1_920_000).unwrap(),
            },
            ClipContent::Midi(MidiClipContent {
                notes: chord_notes,
                events: Vec::new(),
                local_start: BeatTick::ZERO,
                local_len: BeatTick::new(1_920_000).unwrap(),
            }),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();

        // Track with TrackKind::Midi and NO effects => triggers CompiledMidiNote::render_sample
        let track = Track::from_parts(
            track_id(t_u128),
            TrackKind::Midi,
            format!("MIDI Track {t}"),
            vec![clip],
            Vec::new(),
            Vec::new(),
            TrackMixState::default(),
        );
        tracks.push(track);
    }

    Project::new(meta, tracks, MixerState::default(), Vec::new()).unwrap()
}

struct RunResult {
    total_time_us: u128,
    avg_block_ns: u128,
    median_block_ns: u64,
    p99_block_ns: u64,
    max_block_ns: u64,
}

fn execute_one_run() -> RunResult {
    let project = build_benchmark_project();
    let mut service = EngineService::new(CommandBus::new(project), HashMap::new(), 64).unwrap();
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();

    let mut stream = NullBackend::new()
        .open_output(
            StreamRequest::stereo(SAMPLE_RATE, BLOCK_FRAMES as u32),
            rt.into_callback(),
        )
        .unwrap();

    let mut output = [0.0_f32; BLOCK_FRAMES * 2];

    // Warmup
    for _ in 0..WARMUP_BLOCKS {
        stream.process_block(&mut output).unwrap();
        black_box(&output);
    }

    // Benchmark measurement
    let mut block_durations = Vec::with_capacity(BLOCKS_PER_RUN);
    let run_start = Instant::now();

    for _ in 0..BLOCKS_PER_RUN {
        let block_start = Instant::now();
        stream.process_block(&mut output).unwrap();
        let elapsed = block_start.elapsed().as_nanos() as u64;
        block_durations.push(elapsed);
        black_box(&output);
    }

    let total_time_us = run_start.elapsed().as_micros();
    drop(stream);
    service.shutdown().unwrap();

    block_durations.sort_unstable();
    let median_block_ns = block_durations[block_durations.len() / 2];
    let p99_block_ns = block_durations[block_durations.len() * 99 / 100];
    let max_block_ns = *block_durations.last().unwrap();
    let avg_block_ns =
        block_durations.iter().map(|&v| u128::from(v)).sum::<u128>() / (BLOCKS_PER_RUN as u128);

    RunResult {
        total_time_us,
        avg_block_ns,
        median_block_ns,
        p99_block_ns,
        max_block_ns,
    }
}

#[test]
#[ignore = "benchmark for MIDI note rendering performance"]
fn bench_midi_note_render_5_runs() {
    println!("=== MIDI Note Render Benchmark (Release) ===");
    println!(
        "Configuration: {} tracks, {} frames/block, {} blocks (~1.067s render @ {}Hz), {} warmup blocks",
        TRACK_COUNT, BLOCK_FRAMES, BLOCKS_PER_RUN, SAMPLE_RATE, WARMUP_BLOCKS
    );

    let mut results = Vec::with_capacity(5);
    for run in 1..=5 {
        let res = execute_one_run();
        println!(
            "Run {run}: total_time={} us, avg_block={} ns, median_block={} ns, p99_block={} ns, max_block={} ns",
            res.total_time_us,
            res.avg_block_ns,
            res.median_block_ns,
            res.p99_block_ns,
            res.max_block_ns
        );
        results.push(res);
    }

    let avg_total_us = results.iter().map(|r| r.total_time_us).sum::<u128>() / 5;
    let avg_block_ns = results.iter().map(|r| r.avg_block_ns).sum::<u128>() / 5;
    let median_total_us = {
        let mut totals: Vec<u128> = results.iter().map(|r| r.total_time_us).collect();
        totals.sort_unstable();
        totals[2]
    };

    println!("--- Summary over 5 runs ---");
    println!(
        "Average Total Time: {} us ({:.3} ms)",
        avg_total_us,
        avg_total_us as f64 / 1000.0
    );
    println!(
        "Median Total Time:  {} us ({:.3} ms)",
        median_total_us,
        median_total_us as f64 / 1000.0
    );
    println!(
        "Average Block Time: {} ns ({:.3} us)",
        avg_block_ns,
        avg_block_ns as f64 / 1000.0
    );
}
