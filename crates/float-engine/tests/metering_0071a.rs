//! 0071a numerical and RT-allocation acceptance tests for extended metering.

use std::collections::HashMap;
use std::sync::Arc;

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
    EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime, StretchMode,
    TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{GraphCompiler, MASTER_SPECTRUM_FFT_SIZE};
use float_media::MediaBuffer;
use uuid::Uuid;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const SAMPLE_RATE: u32 = 48_000;

fn uuid(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn build_graph(samples: Vec<f32>, effects: Vec<EffectInstance>) -> float_engine::CompiledGraph {
    let frames = samples.len() / 2;
    let media_id = MediaId::from_uuid(uuid(71_001));
    let clip = Clip::new(
        ClipId::from_uuid(uuid(71_002)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(frames as i64).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, frames as i64, StretchMode::None)
                .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let track = Track::from_parts(
        TrackId::from_uuid(uuid(71_003)),
        TrackKind::Audio,
        "0071a tone",
        vec![clip],
        effects,
        Vec::new(),
        TrackMixState::default(),
    );
    let tempo_map = float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap();
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uuid(71_004)),
        SAMPLE_RATE,
        tempo_map,
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let asset = MediaAsset::new(
        media_id,
        None,
        "media/proxy/0071a.wav",
        "0071a-hash",
        MediaStorageMode::CopiedOriginal,
    );
    let project = Project::new(meta, vec![track], MixerState::default(), vec![asset]).unwrap();
    let playback = HashMap::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(samples), 2, SAMPLE_RATE).unwrap(),
    )]);
    GraphCompiler::new()
        .compile(&project, &playback, 71)
        .unwrap()
}

fn stereo_sine(frames: usize, frequency_hz: f64, amplitude: f32, phase: f64) -> Vec<f32> {
    let mut samples = Vec::with_capacity(frames * 2);
    for frame in 0..frames {
        let angle = 2.0 * std::f64::consts::PI * frequency_hz * frame as f64
            / f64::from(SAMPLE_RATE)
            + phase;
        let sample = amplitude * angle.sin() as f32;
        samples.extend_from_slice(&[sample, sample]);
    }
    samples
}

fn render_all(graph: &float_engine::CompiledGraph, frames: usize) {
    let mut start = 0usize;
    while start < frames {
        let block_frames = (frames - start).min(4_096);
        let mut output = vec![0.0_f32; block_frames * 2];
        graph.render_offline_block(start as u64, &mut output);
        start += block_frames;
    }
}

#[test]
fn known_sines_land_near_theoretical_lufs_and_true_peak() {
    let loudness_frames = SAMPLE_RATE as usize * 4;
    let loudness_graph = build_graph(stereo_sine(loudness_frames, 1_000.0, 0.1, 0.0), Vec::new());
    render_all(&loudness_graph, loudness_frames);
    let loudness = loudness_graph.master_meter();
    // BS.1770's K-weighting response and -0.691 calibration place this stereo
    // 1 kHz signal at approximately -20.25 LUFS.
    let expected_lufs = -20.25;
    assert!(
        (loudness.lufs_m - expected_lufs).abs() < 0.15,
        "momentary LUFS was {}",
        loudness.lufs_m
    );
    assert!(
        (loudness.lufs_s - expected_lufs).abs() < 0.15,
        "short-term LUFS was {}",
        loudness.lufs_s
    );
    assert!(
        (loudness.lufs_i - expected_lufs).abs() < 0.15,
        "integrated LUFS was {}",
        loudness.lufs_i
    );

    let peak_frames = MASTER_SPECTRUM_FFT_SIZE * 2;
    let amplitude = 0.99_f32;
    let peak_graph = build_graph(
        stereo_sine(peak_frames, 11_731.0, amplitude, std::f64::consts::PI / 7.0),
        Vec::new(),
    );
    render_all(&peak_graph, peak_frames);
    let peak = peak_graph.master_meter().true_peak_db;
    let expected = 20.0 * amplitude.log10();
    assert!(
        (peak - expected).abs() < 0.15,
        "true peak was {peak} dBTP, expected {expected} dBTP"
    );
}

#[test]
fn compressor_gain_reduction_is_nonzero_and_keyed_by_instance() {
    let instance_id = InstanceId::from_uuid(uuid(71_101));
    let mut compressor = EffectInstance::new(
        instance_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".to_owned(),
        },
        "compressor",
        0,
    );
    compressor.set_param("threshold_db".to_owned(), -24.0);
    compressor.set_param("ratio".to_owned(), 10.0);
    compressor.set_param("attack_ms".to_owned(), 0.1);
    compressor.set_param("release_ms".to_owned(), 100.0);
    let frames = SAMPLE_RATE as usize;
    let graph = build_graph(vec![1.0; frames * 2], vec![compressor]);
    render_all(&graph, frames);
    let meters = graph.take_gain_reduction_meters();
    let meter = meters
        .iter()
        .find(|meter| meter.instance_id == instance_id)
        .expect("compressor GR must be public by effect instance");
    assert!(
        meter.gain_reduction_db > 18.0,
        "compressor GR was {} dB",
        meter.gain_reduction_db
    );
    let drained = graph.take_gain_reduction_meters();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].gain_reduction_db, 0.0);
}

#[test]
fn spectrum_peaks_at_the_known_tone_bin() {
    let expected_bin = 64usize;
    let frequency = expected_bin as f64 * f64::from(SAMPLE_RATE) / MASTER_SPECTRUM_FFT_SIZE as f64;
    let frames = MASTER_SPECTRUM_FFT_SIZE * 2;
    let graph = build_graph(stereo_sine(frames, frequency, 0.5, 0.0), Vec::new());
    render_all(&graph, frames);
    let spectrum = graph.master_spectrum();
    let peak_bin = spectrum
        .magnitudes_db
        .iter()
        .enumerate()
        .skip(1)
        .max_by(|left, right| left.1.total_cmp(right.1))
        .map(|(bin, _)| bin)
        .unwrap();
    assert_eq!(peak_bin, expected_bin);
    assert!(
        (spectrum.magnitudes_db[expected_bin] - -6.0206).abs() < 0.1,
        "tone bin magnitude was {} dBFS",
        spectrum.magnitudes_db[expected_bin]
    );
}

#[test]
fn master_meter_rt_capture_path_allocates_zero_times() {
    let frames = 4_096;
    let graph = build_graph(stereo_sine(frames, 1_000.0, 0.25, 0.0), Vec::new());
    let mut output = vec![0.0_f32; frames * 2];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| graph.render_offline_block(0, &mut output));
    assert_eq!(assert_no_alloc::violation_count(), 0);
}
