//! Acceptance tests for audio export (mixdown/stems) and metronome functionality.

use std::collections::HashMap;

use float_core::{
    AudioClipContent, BeatTick, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement,
    Db, MediaAsset, MediaId, MediaStorageMode, MeterChangeId, MeterMap, MixerState, Project,
    ProjectId, ProjectMeta, SampleTime, SendRoute, StretchMode, TempoChangeId, TimeSignature,
    Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{EngineService, ExportConfig, PlaybackMedia};
use float_media::MediaBuffer;
use uuid::Uuid;

const SAMPLE_RATE: u32 = 48_000;

/// Helper to construct a ProjectId.
pub fn project_id(value: u128) -> ProjectId {
    ProjectId::from_uuid(Uuid::from_u128(value))
}

/// Helper to construct a TrackId.
pub fn track_id(value: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(value))
}

/// Helper to construct a ClipId.
pub fn clip_id(value: u128) -> ClipId {
    ClipId::from_uuid(Uuid::from_u128(value))
}

/// Helper to construct a MediaId.
pub fn media_id(value: u128) -> MediaId {
    MediaId::from_uuid(Uuid::from_u128(value))
}

/// Helper to construct a MediaAsset.
pub fn media_asset(id: MediaId) -> MediaAsset {
    MediaAsset::new(
        id,
        None,
        format!("media/proxy/{}.wav", id.as_uuid()),
        format!("hash-{}", id.as_uuid()),
        MediaStorageMode::CopiedOriginal,
    )
}

/// Creates a test project with 2 tracks and clips.
pub fn create_test_project() -> Project {
    let mut tracks = Vec::new();

    // Track 1
    let t1_id = track_id(1);
    let c1 = Clip::new(
        clip_id(1),
        ClipPlacement::Absolute {
            start: SampleTime::new(0).unwrap(),
        },
        ClipExtent::samples(48000).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                media_id(1),
                SampleTime::new(0).unwrap(),
                48000,
                StretchMode::None,
            )
            .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let t1 = Track::from_parts(
        t1_id,
        TrackKind::Audio,
        "AudioTrack1",
        vec![c1],
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    );
    tracks.push(t1);

    // Track 2
    let t2_id = track_id(2);
    let c2 = Clip::new(
        clip_id(2),
        ClipPlacement::Absolute {
            start: SampleTime::new(24000).unwrap(),
        },
        ClipExtent::samples(24000).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                media_id(2),
                SampleTime::new(0).unwrap(),
                24000,
                StretchMode::None,
            )
            .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let t2 = Track::from_parts(
        t2_id,
        TrackKind::Audio,
        "AudioTrack2",
        vec![c2],
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    );
    tracks.push(t2);

    let tempo_map = float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap();
    let meta = ProjectMeta::new(
        1,
        project_id(100),
        SAMPLE_RATE,
        tempo_map,
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();

    let pool = vec![media_asset(media_id(1)), media_asset(media_id(2))];
    Project::new(meta, tracks, float_core::MixerState::default(), pool).unwrap()
}

/// Creates a mock media database containing synthesized sine waves.
pub fn create_media() -> PlaybackMedia {
    let mut media = HashMap::new();

    // Media for Track 1 (48000 samples sine wave)
    let mut samples1 = vec![0.0f32; 48000 * 2];
    for i in 0..48000 {
        let val = (2.0 * std::f32::consts::PI * 440.0 * (i as f32 / 48000.0)).sin() * 0.5;
        samples1[i * 2] = val;
        samples1[i * 2 + 1] = val;
    }
    media.insert(
        media_id(1),
        MediaBuffer::new(samples1, 2, SAMPLE_RATE).unwrap(),
    );

    // Media for Track 2 (24000 samples sine wave)
    let mut samples2 = vec![0.0f32; 24000 * 2];
    for i in 0..24000 {
        let val = (2.0 * std::f32::consts::PI * 880.0 * (i as f32 / 48000.0)).sin() * 0.25;
        samples2[i * 2] = val;
        samples2[i * 2 + 1] = val;
    }
    media.insert(
        media_id(2),
        MediaBuffer::new(samples2, 2, SAMPLE_RATE).unwrap(),
    );

    media
}

#[test]
fn test_audio_export_mixdown_and_stems() {
    let temp_dir = tempfile::tempdir().unwrap();
    let output_path = temp_dir.path().join("export_mixdown.wav");

    let project = create_test_project();
    let media = create_media();

    let bus = float_core::CommandBus::new(project);
    let mut service = EngineService::new(bus, media, 128).unwrap();
    service.enable_history_log(temp_dir.path());

    // Mixdown export
    let config = ExportConfig {
        output_path: output_path.clone(),
        target_hz: 48000,
        bits_per_sample: 16,
        range_kind: "all".to_string(),
        is_stem: false,
        tail_seconds: 0.0,
    };

    let (tx, rx) = std::sync::mpsc::channel();
    service
        .export_audio(
            config,
            Box::new(move |progress| {
                let _ = tx.send(progress);
            }),
        )
        .unwrap();

    // Wait for completion
    let mut last_progress = None;
    while let Ok(progress) = rx.recv() {
        last_progress = Some(progress.clone());
        if progress.done {
            assert!(progress.error.is_none());
            break;
        }
    }
    assert!(last_progress.unwrap().done);

    // Read and verify WAV metadata
    assert!(output_path.exists());
    let mut reader = hound::WavReader::open(&output_path).unwrap();
    let spec = reader.spec();
    assert_eq!(spec.channels, 2);
    assert_eq!(spec.sample_rate, 48000);
    assert_eq!(spec.bits_per_sample, 16);

    let wav_samples: Vec<i16> = reader.samples::<i16>().map(Result::unwrap).collect();
    // 48000 frames = 96000 interleaved samples
    assert_eq!(wav_samples.len(), 96000);

    // Render directly and compare
    let direct_render = service.render_current(0, 48000).unwrap();
    assert_eq!(direct_render.samples.len(), 96000);

    // Verify samples are within 16-bit dither tolerance (approx ±2.0 LSB)
    for (i, &direct_sample) in direct_render.samples.iter().enumerate() {
        let wav_val = wav_samples[i] as f32 / 32768.0;
        let diff = (direct_sample - wav_val).abs();
        assert!(
            diff <= 2.0 / 32768.0,
            "Sample diff at {}: direct={}, wav={}",
            i,
            direct_sample,
            wav_val
        );
    }

    // The file extension selects the encoder; FLAC encodes in process and
    // replaces the previous file only after it completes.
    let flac_path = temp_dir.path().join("export_mixdown.flac");
    std::fs::write(&flac_path, b"previous export").unwrap();
    let (flac_tx, flac_rx) = std::sync::mpsc::channel();
    service
        .export_audio(
            ExportConfig {
                output_path: flac_path.clone(),
                target_hz: 48000,
                bits_per_sample: 24,
                range_kind: "all".to_string(),
                is_stem: false,
                tail_seconds: 0.0,
            },
            Box::new(move |progress| {
                let _ = flac_tx.send(progress);
            }),
        )
        .unwrap();
    let flac_result = loop {
        let progress = flac_rx.recv().unwrap();
        if progress.done {
            break progress;
        }
    };
    assert_eq!(flac_result.error, None);
    assert!(std::fs::read(&flac_path).unwrap().starts_with(b"fLaC"));

    // Stem export
    let stem_output_path = temp_dir.path().join("export_stem.wav");
    let stem_config = ExportConfig {
        output_path: stem_output_path.clone(),
        target_hz: 48000,
        bits_per_sample: 24,
        range_kind: "all".to_string(),
        is_stem: true,
        tail_seconds: 0.0,
    };

    let (tx2, rx2) = std::sync::mpsc::channel();
    service
        .export_audio(
            stem_config,
            Box::new(move |progress| {
                let _ = tx2.send(progress);
            }),
        )
        .unwrap();

    while let Ok(progress) = rx2.recv() {
        if progress.done {
            assert!(progress.error.is_none());
            break;
        }
    }

    // Verify stem files exist and are correct
    let project_name = temp_dir.path().file_name().unwrap().to_str().unwrap();
    let track1_file = temp_dir
        .path()
        .join(format!("{}_AudioTrack1_0.wav", project_name));
    let track2_file = temp_dir
        .path()
        .join(format!("{}_AudioTrack2_1.wav", project_name));

    assert!(track1_file.exists());
    assert!(track2_file.exists());

    // Verify 24-bit WAV
    let mut reader1 = hound::WavReader::open(&track1_file).unwrap();
    assert_eq!(reader1.spec().bits_per_sample, 24);
    let wav_samples1: Vec<i32> = reader1.samples::<i32>().map(Result::unwrap).collect();
    assert_eq!(wav_samples1.len(), 96000);
}

#[test]
fn bus_stem_exports_only_the_selected_bus_output() {
    let temp_dir = tempfile::tempdir().unwrap();
    let source_a_id = media_id(301);
    let source_b_id = media_id(302);
    let source_a_track = track_id(301);
    let source_b_track = track_id(302);
    let bus_track = track_id(303);
    let clip = |id, media_id| {
        Clip::new(
            id,
            ClipPlacement::Absolute {
                start: SampleTime::new(0).unwrap(),
            },
            ClipExtent::samples(48000).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(
                    media_id,
                    SampleTime::new(0).unwrap(),
                    48000,
                    StretchMode::None,
                )
                .unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap()
    };
    let tracks = vec![
        Track::from_parts(
            source_a_track,
            TrackKind::Audio,
            "SourceA",
            vec![clip(clip_id(301), source_a_id)],
            Vec::new(),
            Vec::new(),
            TrackMixState::default(),
        ),
        Track::from_parts(
            source_b_track,
            TrackKind::Audio,
            "SourceB",
            vec![clip(clip_id(302), source_b_id)],
            Vec::new(),
            Vec::new(),
            TrackMixState::default(),
        ),
        Track::new(bus_track, TrackKind::Bus, "BusReturn"),
    ];
    let mixer = MixerState::with_sends(
        None,
        vec![SendRoute {
            source: source_a_track,
            destination: bus_track,
            gain: Db::UNITY,
            enabled: true,
            pre_fader: false,
            source_output: None,
            destination_input: None,
        }],
    );
    let meta = ProjectMeta::new(
        1,
        project_id(301),
        SAMPLE_RATE,
        float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        tracks,
        mixer,
        vec![media_asset(source_a_id), media_asset(source_b_id)],
    )
    .unwrap();
    let mut media = HashMap::new();
    media.insert(
        source_a_id,
        MediaBuffer::new(vec![0.25; 96000], 2, SAMPLE_RATE).unwrap(),
    );
    media.insert(
        source_b_id,
        MediaBuffer::new(vec![0.5; 96000], 2, SAMPLE_RATE).unwrap(),
    );
    let mut service = EngineService::new(float_core::CommandBus::new(project), media, 128).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    service
        .export_audio(
            ExportConfig {
                output_path: temp_dir.path().join("bus-stems.wav"),
                target_hz: SAMPLE_RATE,
                bits_per_sample: 16,
                range_kind: "all".to_owned(),
                is_stem: true,
                tail_seconds: 0.0,
            },
            Box::new(move |progress| {
                let _ = tx.send(progress);
            }),
        )
        .unwrap();
    loop {
        let progress = rx.recv().unwrap();
        if progress.done {
            assert!(progress.error.is_none());
            break;
        }
    }
    let project_name = temp_dir.path().file_name().unwrap().to_str().unwrap();
    for (name, expected) in [("SourceA", 0.5), ("SourceB", 0.5)] {
        let path = temp_dir.path().join(format!(
            "{project_name}_{name}_{}.wav",
            if name == "SourceA" { 0 } else { 1 }
        ));
        let mut source_reader = hound::WavReader::open(path).unwrap();
        let source_samples = source_reader
            .samples::<i16>()
            .map(Result::unwrap)
            .collect::<Vec<_>>();
        for sample in source_samples {
            assert!((sample as f32 / 32768.0 - expected).abs() < 0.001);
        }
    }
    let bus_path = temp_dir
        .path()
        .join(format!("{project_name}_BusReturn_2.wav"));
    let mut reader = hound::WavReader::open(bus_path).unwrap();
    let samples = reader
        .samples::<i16>()
        .map(Result::unwrap)
        .collect::<Vec<_>>();
    assert_eq!(samples.len(), 96000);
    for (frame, pair) in samples.as_chunks::<2>().0.iter().enumerate() {
        let left = pair[0] as f32 / 32768.0;
        let right = pair[1] as f32 / 32768.0;
        assert!((left - 0.25).abs() < 0.001, "left frame {frame}: {left}");
        assert!((right - 0.25).abs() < 0.001, "right frame {frame}: {right}");
    }
    service.shutdown().unwrap();
}

#[test]
fn export_end_resolves_musical_extent_from_the_clip_start_tempo() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("tempo-tail.wav");
    let tempo = float_core::TempoMap::constant(SAMPLE_RATE, 120.0)
        .unwrap()
        .add_change(
            TempoChangeId::from_uuid(Uuid::from_u128(99)),
            BeatTick::new(4 * 960_000).unwrap(),
            60.0,
        )
        .unwrap();
    let meta = ProjectMeta::new(
        1,
        project_id(200),
        SAMPLE_RATE,
        tempo,
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let clip = Clip::new(
        clip_id(200),
        ClipPlacement::Musical {
            start: BeatTick::new(4 * 960_000).unwrap(),
        },
        ClipExtent::Musical {
            len: BeatTick::new(4 * 960_000).unwrap(),
        },
        ClipContent::Audio(
            AudioClipContent::new(media_id(200), SampleTime::ZERO, 192_000, StretchMode::None)
                .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let track = Track::from_parts(
        track_id(200),
        TrackKind::Audio,
        "tempo",
        vec![clip],
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    );
    let project = Project::new(
        meta,
        vec![track],
        float_core::MixerState::default(),
        vec![media_asset(media_id(200))],
    )
    .unwrap();
    let media = HashMap::from([(
        media_id(200),
        MediaBuffer::new(vec![0.0; 192_000 * 2], 2, SAMPLE_RATE).unwrap(),
    )]);
    let mut service = EngineService::new(float_core::CommandBus::new(project), media, 128).unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    service
        .export_audio(
            ExportConfig {
                output_path: output.clone(),
                target_hz: SAMPLE_RATE,
                bits_per_sample: 24,
                range_kind: "all".to_owned(),
                is_stem: false,
                tail_seconds: 0.0,
            },
            Box::new(move |progress| {
                let _ = sender.send(progress);
            }),
        )
        .unwrap();
    while !receiver.recv().unwrap().done {}
    assert_eq!(hound::WavReader::open(output).unwrap().duration(), 288_000);
}

#[test]
fn active_streaming_export_can_be_cancelled() {
    let temp = tempfile::tempdir().unwrap();
    let mut service = EngineService::new(
        float_core::CommandBus::new(create_test_project()),
        create_media(),
        128,
    )
    .unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    service
        .export_audio(
            ExportConfig {
                output_path: temp.path().join("cancelled.wav"),
                target_hz: SAMPLE_RATE,
                bits_per_sample: 24,
                range_kind: "all".to_owned(),
                is_stem: false,
                tail_seconds: 120.0,
            },
            Box::new(move |progress| {
                let _ = sender.send(progress);
            }),
        )
        .unwrap();
    assert!(service.cancel_export());
    let final_event = loop {
        let event = receiver.recv().unwrap();
        if event.done {
            break event;
        }
    };
    assert!(final_event.error.unwrap().contains("cancelled"));
}

#[test]
fn test_metronome_rendering() {
    let project = create_test_project();
    let media = create_media();

    let bus = float_core::CommandBus::new(project);
    let mut service = EngineService::new(bus, media, 128).unwrap();

    // Enable metronome and set volume to 1.0
    service.transport().set_metronome_enabled(true);
    service.transport().set_metronome_volume(1.0);

    let mut processor = service.take_rt_processor().unwrap();

    // Start transport playback
    service.transport().play();

    let mut output = vec![0.0f32; 512 * 2]; // 512 frames

    // Run RT process and verify no allocation occurs
    assert_no_alloc::assert_no_alloc(|| {
        processor.process(&mut output);
    });

    // Check that click is triggered at sample 0 (downbeat)
    // 1st frame is at t = 1/48000. click_val = sin(2 * pi * 1000 * t) = sin(pi/24) = 0.1305.
    assert!(output[2] > 0.0);
    assert!(output[3] > 0.0);
}

fn render_meter_click_at(sample: u64, signature: TimeSignature) -> f32 {
    let boundary = BeatTick::new(4 * float_core::TICKS_PER_QUARTER).unwrap();
    let meter_map = MeterMap::constant(TimeSignature::new(4, 4).unwrap())
        .unwrap()
        .add_change(
            MeterChangeId::from_uuid(Uuid::from_u128(70)),
            boundary,
            signature,
        )
        .unwrap();
    let meta = ProjectMeta::with_meter_map(
        7,
        project_id(700),
        SAMPLE_RATE,
        float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        meter_map,
    )
    .unwrap();
    let project = Project::new(
        meta,
        Vec::new(),
        float_core::MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    let mut service = EngineService::new(
        float_core::CommandBus::new(project),
        PlaybackMedia::new(),
        128,
    )
    .unwrap();
    service.transport().set_metronome_enabled(true);
    service.transport().set_metronome_volume(1.0);
    service.transport().seek(sample);
    service.transport().play();
    let mut processor = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 8];
    assert_no_alloc::assert_no_alloc(|| processor.process(&mut output));
    drop(processor);
    service.shutdown().unwrap();
    output[2]
}

#[test]
fn metronome_beat_and_bar_grid_switches_at_meter_change_without_rt_allocations() {
    // At 120 BPM / 48 kHz, the 4/4 change anchor is sample 96_000. The new 3/8
    // beat is 12_000 samples and its bar is 36_000 samples.
    let signature = TimeSignature::new(3, 8).unwrap();
    let change_accent = render_meter_click_at(96_000, signature);
    let new_eighth_note_beat = render_meter_click_at(108_000, signature);
    let between_new_beats = render_meter_click_at(114_000, signature);
    let next_three_eight_bar = render_meter_click_at(132_000, signature);

    assert!(change_accent > 0.0);
    assert!(new_eighth_note_beat > 0.0);
    assert_eq!(between_new_beats, 0.0);
    assert!(next_three_eight_bar > new_eighth_note_beat);
}

#[test]
fn metronome_accents_group_starts_without_moving_numbered_beats() {
    let grouped = TimeSignature::with_beat_groups(7, 8, &[2, 2, 3]).unwrap();
    let ungrouped = TimeSignature::new(7, 8).unwrap();
    let bar = render_meter_click_at(96_000, grouped);
    let ordinary = render_meter_click_at(108_000, grouped);
    let group = render_meter_click_at(120_000, grouped);
    assert_eq!(ordinary, render_meter_click_at(120_000, ungrouped));
    assert!(ordinary > 0.0 && ordinary < group && group < bar);
    assert_eq!(group, render_meter_click_at(144_000, grouped));
    assert_eq!(bar, render_meter_click_at(180_000, grouped));
}

#[test]
fn metronome_click_pitch_decay_and_spacing() {
    let meta = ProjectMeta::with_meter_map(
        7,
        project_id(701),
        SAMPLE_RATE,
        float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        MeterMap::constant(TimeSignature::new(4, 4).unwrap()).unwrap(),
    )
    .unwrap();
    let project = Project::new(meta, Vec::new(), MixerState::default(), Vec::new()).unwrap();
    let mut service = EngineService::new(
        float_core::CommandBus::new(project),
        PlaybackMedia::new(),
        128,
    )
    .unwrap();
    service.transport().set_metronome_enabled(true);
    service.transport().set_metronome_volume(1.0);
    service.transport().play();
    let mut processor = service.take_rt_processor().unwrap();
    let mut samples = Vec::new();
    for _ in 0..800 {
        let mut block = [0.0_f32; 256];
        assert_no_alloc::assert_no_alloc(|| processor.process(&mut block));
        samples.extend_from_slice(&block);
    }
    if let Ok(path) = std::env::var("FLOAT_METRONOME_EVIDENCE") {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: SAMPLE_RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for &sample in &samples {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
    }
    let mono: Vec<f32> = samples
        .chunks_exact(2)
        .map(|x| {
            assert_eq!(x[0], x[1]);
            x[0]
        })
        .collect();
    for (start, lo, hi) in [(0, 1500.0, 2000.0), (24000, 1000.0, 1200.0)] {
        let click = &mono[start..start + 4800];
        let crossings = click[..960]
            .windows(2)
            .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
            .count();
        let frequency = crossings as f32 / 0.02;
        assert!(
            (lo..=hi).contains(&frequency),
            "frequency {frequency} at {start}"
        );
        let peak = click.iter().copied().map(f32::abs).fold(0.0, f32::max);
        let last = click.iter().rposition(|x| x.abs() >= peak * 0.001).unwrap();
        assert!(
            (1440..=2400).contains(&last),
            "-60 dB duration {} samples at {start}",
            last
        );
        assert!(click[2400..].iter().all(|x| x.abs() < peak * 0.001));
    }
    for beat in 0..4 {
        let start = beat * 24000;
        assert!(
            mono[start + 1..start + 64].iter().any(|x| x.abs() > 0.001),
            "missing beat {beat}"
        );
        assert!(
            mono[start + 4800..start + 24000]
                .iter()
                .all(|x| x.abs() < 0.001),
            "extra click after beat {beat}"
        );
    }
}

#[test]
fn metronome_click_crossing_callback_boundary_has_no_gap() {
    let meta = ProjectMeta::with_meter_map(
        7,
        project_id(702),
        SAMPLE_RATE,
        float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        MeterMap::constant(TimeSignature::new(4, 4).unwrap()).unwrap(),
    )
    .unwrap();
    let project = Project::new(meta, Vec::new(), MixerState::default(), Vec::new()).unwrap();
    let mut service = EngineService::new(
        float_core::CommandBus::new(project),
        PlaybackMedia::new(),
        128,
    )
    .unwrap();
    service.transport().set_metronome_enabled(true);
    service.transport().set_metronome_volume(1.0);
    service.transport().play();
    let mut processor = service.take_rt_processor().unwrap();
    let mut samples = Vec::new();
    for _ in 0..400 {
        let mut block = [0.0_f32; 256];
        assert_no_alloc::assert_no_alloc(|| processor.process(&mut block));
        samples.extend(block.chunks_exact(2).map(|frame| frame[0]));
    }
    // Beat 1 starts 64 frames into a block, beat 2 at its beginning.
    // Both normal clicks must be identical across subsequent block boundaries.
    assert_eq!(&samples[24_000..26_400], &samples[48_000..50_400]);
}
