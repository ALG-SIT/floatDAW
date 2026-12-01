//! Regression for pitched media compiled from the streaming proxy used after reopen.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
    MediaAsset, MediaId, MediaStorageMode, MixerState, Project, ProjectId, ProjectMeta, SampleTime,
    StretchMode, TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{GraphCompiler, PlaybackMedia};
use float_media::{MediaBuffer, StreamingProxy};
use uuid::Uuid;

const SAMPLE_RATE: u32 = 48_000;
const SOURCE_FRAMES: usize = SAMPLE_RATE as usize * 8;
const RENDER_FRAMES: usize = SAMPLE_RATE as usize / 2;
const RENDER_BLOCK_FRAMES: usize = 256;

fn render_section(graph: &float_engine::CompiledGraph, timeline_start: u64) -> Vec<f32> {
    let mut output = vec![0.0; RENDER_FRAMES * 2];
    for offset in (0..RENDER_FRAMES).step_by(RENDER_BLOCK_FRAMES) {
        let end = (offset + RENDER_BLOCK_FRAMES).min(RENDER_FRAMES);
        graph.render_offline_block(
            timeline_start + offset as u64,
            &mut output[offset * 2..end * 2],
        );
    }
    output
}

fn write_long_f32_wave(path: &Path) -> Vec<f32> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    let mut samples = Vec::with_capacity(SOURCE_FRAMES * 2);
    for frame in 0..SOURCE_FRAMES {
        let section = frame / SAMPLE_RATE as usize;
        let frequency = 220.0 + section as f64 * 37.0;
        let phase = std::f64::consts::TAU * frequency * frame as f64 / f64::from(SAMPLE_RATE);
        let left = (phase.sin() * 0.35) as f32;
        let right = (phase.sin() * 0.21) as f32;
        let (left, right) = if frame % SAMPLE_RATE as usize == 12_345 {
            (0.8, -0.65)
        } else {
            (left, right)
        };
        samples.extend([left, right]);
        writer.write_sample(left).unwrap();
        writer.write_sample(right).unwrap();
    }
    writer.finalize().unwrap();
    samples
}

fn pitched_project(media_id: MediaId, asset_hash: &str) -> Project {
    let mut content = AudioClipContent::new(
        media_id,
        SampleTime::ZERO,
        SOURCE_FRAMES as i64,
        StretchMode::None,
    )
    .unwrap();
    content.pitch_semitones = 12.0;
    let clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(0xC311)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::Samples {
            len: SOURCE_FRAMES as i64,
        },
        ClipContent::Audio(content),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let track = Track::with_clips(
        TrackId::from_uuid(Uuid::from_u128(0x7AC4)),
        TrackKind::Audio,
        "Long pitched source",
        vec![clip],
        TrackMixState::default(),
    );
    let asset = MediaAsset::new(
        media_id,
        None,
        "media/proxy/pitched-source.wav",
        asset_hash,
        MediaStorageMode::ProxyOnlyRecovered,
    );
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(Uuid::from_u128(0xA11D)),
        SAMPLE_RATE,
        TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(meta, vec![track], MixerState::default(), vec![asset]).unwrap()
}

fn media_map(media_id: MediaId, buffer: MediaBuffer) -> PlaybackMedia {
    HashMap::from([(media_id, buffer)])
}

#[test]
fn pitch_precompile_from_reopened_stream_matches_resident_import_across_distant_sections() {
    let directory = tempfile::tempdir().unwrap();
    let wave_path = directory.path().join("long-source.wav");
    let source = write_long_f32_wave(&wave_path);
    let asset_hash = blake3::hash(&std::fs::read(&wave_path).unwrap())
        .to_hex()
        .to_string();
    let media_id = MediaId::from_uuid(Uuid::from_u128(0xB00F));
    let project = pitched_project(media_id, &asset_hash);

    // This is the resident buffer available immediately after import.
    let resident = MediaBuffer::new(Arc::<[f32]>::from(source), 2, SAMPLE_RATE).unwrap();
    // Project reopen uses this proxy-backed streaming buffer and its bounded RT ring.
    let reopened = MediaBuffer::from_streaming(StreamingProxy::open(&wave_path, 512).unwrap());
    assert!(!reopened.is_resident());

    let compiler = GraphCompiler::default();
    let resident_graph = compiler
        .compile(&project, &media_map(media_id, resident), 1)
        .unwrap();
    let reopened_graph = compiler
        .compile(&project, &media_map(media_id, reopened), 2)
        .unwrap();

    // Compare multiple half-second windows from the beginning, middle, and end.
    // The old sample_at ring snapshot silently zero-filled most of this source.
    for start_seconds in [0_u64, 2, 4, 7] {
        let start = start_seconds * u64::from(SAMPLE_RATE);
        let expected = render_section(&resident_graph, start);
        let actual = render_section(&reopened_graph, start);
        let max_difference = actual
            .iter()
            .zip(&expected)
            .map(|(actual, expected)| (actual - expected).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_difference <= 1.0e-6,
            "streamed pitch differs at {start_seconds}s: max delta {max_difference}"
        );
        let peak = actual
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak > 0.05, "section at {start_seconds}s is silent");
    }
}
