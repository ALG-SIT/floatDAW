//! Capture clock and owned recording behavior tests.

use float_engine::{
    AudioCaptureGate, AudioErrorKind, AudioRecordingWriter, CaptureBlockMetadata, CaptureGapReason,
    ClockError, ClockEstimator, ClockMapper, RecordingError, TimestampQuality,
};

#[test]
fn owned_gated_capture_preserves_a_source_gap_after_an_empty_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gated-source-gap.wav");
    let mut initial = CaptureBlockMetadata::legacy(0, 4, 1);
    initial.session_id = "owned-gated-source-gap".into();
    initial.stream_epoch = 31;
    let (sink, writer) = AudioRecordingWriter::create_owned(
        &path,
        48_000,
        1,
        32,
        initial.session_id.clone(),
        &initial,
    )
    .unwrap();
    let gate = AudioCaptureGate::new();
    let mut callback = sink.into_owned_capture_gated_callback(initial, gate.clone());
    gate.arm(2);
    callback(&[0.1, 0.2, 0.3, 0.4], 0, Some(100));
    callback(&[], 8, None);
    callback(&[0.8, 0.9, 1.0, 1.1], 8, Some(200));

    let captured = writer.finish_owned().unwrap();
    let mut wav = hound::WavReader::open(&path).unwrap();
    let samples: Vec<f32> = wav.samples::<f32>().map(Result::unwrap).collect();
    assert_eq!(captured.recording.frames, 10);
    assert_eq!(samples, [0.3, 0.4, 0.0, 0.0, 0.0, 0.0, 0.8, 0.9, 1.0, 1.1]);
    assert_eq!(captured.capture_origin_frame, Some(2));
    assert_eq!(
        captured.gaps,
        [float_engine::CaptureGap {
            start_frame: 2,
            frames: 4,
            reason: CaptureGapReason::ExplicitBackendGap,
        }]
    );
    assert_eq!(
        captured
            .metadata
            .iter()
            .map(|block| (
                block.capture_frame_start,
                block.frames,
                block.missing_frames_before
            ))
            .collect::<Vec<_>>(),
        [(0, 4, 0), (8, 4, 4)]
    );
}

#[test]
fn owned_gated_stereo_capture_keeps_geometry_across_drains_and_terminal_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gated-stereo.wav");
    let mut initial = CaptureBlockMetadata::legacy(0, 4, 2);
    initial.session_id = "owned-gated-stereo".into();
    initial.stream_epoch = 32;
    let (sink, mut writer) = AudioRecordingWriter::create_owned(
        &path,
        48_000,
        2,
        32,
        initial.session_id.clone(),
        &initial,
    )
    .unwrap();
    let gate = AudioCaptureGate::new();
    let mut callback = sink.into_owned_capture_gated_callback(initial, gate.clone());
    gate.arm(1);
    callback(&[0.1, -0.1, 0.2, -0.2, 0.3, -0.3, 0.4, -0.4], 0, Some(100));
    writer.drain().unwrap();
    callback(&[], 8, None);
    callback(&[0.8, -0.8, 0.9, -0.9], 8, Some(200));
    writer.drain().unwrap();
    callback(&[], 11, None);

    let captured = writer.finish_owned().unwrap();
    let mut wav = hound::WavReader::open(&path).unwrap();
    let samples: Vec<f32> = wav.samples::<f32>().map(Result::unwrap).collect();
    assert_eq!(captured.recording.channels, 2);
    assert_eq!(captured.recording.frames, 10);
    assert_eq!(
        samples,
        [
            0.2, -0.2, 0.3, -0.3, 0.4, -0.4, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.8, -0.8,
            0.9, -0.9, 0.0, 0.0,
        ]
    );
    assert_eq!(captured.capture_origin_frame, Some(1));
    assert_eq!(
        captured
            .metadata
            .iter()
            .map(|block| (
                block.capture_frame_start,
                block.frames,
                block.channels,
                block.missing_frames_before
            ))
            .collect::<Vec<_>>(),
        [(0, 4, 2, 0), (8, 2, 2, 4)]
    );
    assert_eq!(
        captured.gaps,
        [
            float_engine::CaptureGap {
                start_frame: 3,
                frames: 4,
                reason: CaptureGapReason::ExplicitBackendGap,
            },
            float_engine::CaptureGap {
                start_frame: 9,
                frames: 1,
                reason: CaptureGapReason::TrailingOverrun,
            },
        ]
    );
}

#[test]
fn owned_gated_capture_rejects_a_callback_behind_an_empty_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gated-backwards.wav");
    let mut initial = CaptureBlockMetadata::legacy(0, 2, 1);
    initial.session_id = "owned-gated-backwards".into();
    let (sink, writer) = AudioRecordingWriter::create_owned(
        &path,
        48_000,
        1,
        8,
        initial.session_id.clone(),
        &initial,
    )
    .unwrap();
    let gate = AudioCaptureGate::new();
    let mut callback = sink.into_owned_capture_gated_callback(initial, gate.clone());
    gate.arm(0);
    callback(&[0.1, 0.2], 0, Some(100));
    callback(&[], 8, None);
    callback(&[0.3], 7, Some(200));
    assert!(matches!(
        writer.finish_owned(),
        Err(RecordingError::OwnedCaptureFault { .. })
    ));
}

#[test]
fn owned_empty_watermark_consumes_count_in_before_advancing_take_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gated-empty-count-in.wav");
    let mut initial = CaptureBlockMetadata::legacy(0, 2, 1);
    initial.session_id = "owned-empty-count-in".into();
    let (sink, writer) = AudioRecordingWriter::create_owned(
        &path,
        48_000,
        1,
        8,
        initial.session_id.clone(),
        &initial,
    )
    .unwrap();
    let gate = AudioCaptureGate::new();
    let mut callback = sink.into_owned_capture_gated_callback(initial, gate.clone());
    gate.arm(2);
    callback(&[], 8, None);

    let captured = writer.finish_owned().unwrap();
    assert_eq!(captured.capture_origin_frame, Some(2));
    assert_eq!(captured.recording.frames, 6);
    let mut wav = hound::WavReader::open(&path).unwrap();
    let samples: Vec<f32> = wav.samples::<f32>().map(Result::unwrap).collect();
    assert_eq!(samples, [0.0; 6]);
}
#[test]
fn metadata_rejects_adc_timestamp_without_timestamp() {
    let mut m = CaptureBlockMetadata::legacy(0, 64, 2);
    m.timestamp_quality = TimestampQuality::Adc;
    assert_eq!(m.validate(), Err(ClockError::TimestampQualityMismatch));
}
#[test]
fn fixed_calibration_is_applied_once_and_epoch_is_fenced() {
    let c = ClockMapper {
        epoch: 4,
        origin_ns: 0,
        origin_frame: 0,
        frames_per_ns: 0.000048,
        residual_calibration_frames: 12,
    };
    assert_eq!(c.map(4, 1_000_000).unwrap(), 36);
    assert_eq!(c.map(5, 1_000_000), Err(ClockError::EpochMismatch));
}
#[test]
fn timestamp_jump_is_separate_from_continuous_clock_rate_drift() {
    let c = ClockMapper {
        epoch: 1,
        origin_ns: 0,
        origin_frame: 0,
        frames_per_ns: 0.000048048,
        residual_calibration_frames: 0,
    };
    assert!(!c.detect_jump(0, 1_000_000_000, 48_048, 2));
    assert!(c.detect_jump(0, 1_000_000_000, 48_000, 2));
}

#[test]
fn explicit_missing_frame_gap_is_accepted_for_writer_alignment() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("owned.wav");
    let mut first = CaptureBlockMetadata::legacy(0, 1, 2);
    first.session_id = "take-a".into();
    first.timestamp_quality = TimestampQuality::Adc;
    first.adc_monotonic_ns = Some(100);
    let (mut sink, mut writer) =
        AudioRecordingWriter::create_owned(&path, 48000, 2, 8, "take-a".into(), &first).unwrap();
    sink.push_with_metadata(&[0.25, -0.25], &first).unwrap();
    writer.drain().unwrap();
    let mut after_gap = first.clone();
    after_gap.capture_frame_start = 3;
    after_gap.frames = 1;
    after_gap.missing_frames_before = 2;
    after_gap.adc_monotonic_ns = Some(163);
    assert!(sink.push_with_metadata(&[0.5, -0.5], &after_gap).is_ok());
    let captured = writer.finish_owned().unwrap();
    assert_eq!(captured.recording.frames, 4);
    assert_eq!(captured.metadata.len(), 2);
    assert_eq!(captured.metadata[1].missing_frames_before, 2);
    assert_eq!(captured.metadata[1].adc_monotonic_ns, Some(163));
    let mut wav = hound::WavReader::open(path).unwrap();
    let samples: Vec<f32> = wav.samples::<f32>().map(Result::unwrap).collect();
    assert_eq!(samples, vec![0.25, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, -0.5]);
}

#[test]
fn owned_session_rejects_device_revision_change_without_advancing_take() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("revision.wav");
    let mut metadata = CaptureBlockMetadata::legacy(0, 1, 1);
    metadata.session_id = "take-b".into();
    let (mut sink, writer) =
        AudioRecordingWriter::create_owned(&path, 48000, 1, 8, "take-b".into(), &metadata).unwrap();
    let original = metadata.clone();
    metadata.device_config_revision += 1;
    assert!(sink.push_with_metadata(&[0.1], &metadata).is_err());
    assert!(sink.push_with_metadata(&[0.1], &original).is_err());
    assert!(matches!(
        writer.finish_owned(),
        Err(RecordingError::OwnedCaptureFault { .. })
    ));
}

#[test]
fn compatibility_callback_marks_timestamp_quality_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.wav");
    let (mut sink, writer) = AudioRecordingWriter::create(&path, 48000, 1, 8).unwrap();
    sink.push(&[0.1, 0.2]);
    let captured = writer.finish_owned().unwrap();
    assert_eq!(captured.metadata.len(), 1);
    assert_eq!(
        captured.metadata[0].timestamp_quality,
        TimestampQuality::Unavailable
    );
    assert_eq!(captured.metadata[0].adc_monotonic_ns, None);
}

#[test]
fn ring_overrun_is_recorded_as_a_block_gap_without_breaking_stereo_frames() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overrun.wav");
    let mut metadata = CaptureBlockMetadata::legacy(0, 2, 2);
    metadata.session_id = "take-overrun".into();
    metadata.timestamp_quality = TimestampQuality::Adc;
    metadata.adc_monotonic_ns = Some(10);
    let (mut sink, writer) =
        AudioRecordingWriter::create_owned(&path, 48000, 2, 2, "take-overrun".into(), &metadata)
            .unwrap();
    sink.push_with_metadata(&[0.2, -0.2, 0.4, -0.4], &metadata)
        .unwrap();
    let captured = writer.finish_owned().unwrap();
    assert_eq!(captured.recording.frames, 2);
    assert_eq!(captured.recording.dropped_samples, 2);
    assert_eq!(captured.metadata[0].capture_frame_start, 0);
    assert_eq!(captured.metadata[0].frames, 2);
    assert_eq!(captured.metadata[0].adc_monotonic_ns, Some(10));
    assert_eq!(
        captured.gaps,
        vec![float_engine::CaptureGap {
            start_frame: 1,
            frames: 1,
            reason: CaptureGapReason::TrailingOverrun
        }]
    );
}

#[test]
fn estimator_tracks_long_term_rate_and_starts_epochs_on_discontinuity() {
    let mut e = ClockEstimator::new(4, 48_000.0 / 1e9, 7).unwrap();
    e.observe(0, 0, false).unwrap();
    e.observe(1_000_000_000_000, 48_000_000, false).unwrap();
    assert!((e.frames_per_ns - 0.000048).abs() < 1e-12);
    let mapped = e.map_position(1_000_000_000_000).unwrap();
    assert_eq!(mapped.raw_frame, 48_000_000);
    assert_eq!(mapped.corrected_frame, 47_999_993);
    let old = e.stream_epoch;
    e.observe(1_000_000_000_001, 48_100_000, false).unwrap();
    assert_eq!(e.stream_epoch, old + 1);
}

#[test]
fn estimator_rejects_invalid_rates_and_detects_restart_or_backwards_time() {
    assert!(ClockEstimator::new(4, 0.0, 0).is_err());
    let mut e = ClockEstimator::new(4, 0.000048, 0).unwrap();
    e.observe(100, 100, false).unwrap();
    e.observe(200, 101, false).unwrap();
    let old = e.stream_epoch;
    e.observe(150, 102, false).unwrap();
    assert_eq!(e.stream_epoch, old + 1);
    let old = e.stream_epoch;
    e.observe(300, 103, true).unwrap();
    assert_eq!(e.stream_epoch, old + 1);
}

#[test]
fn legacy_push_on_owned_take_latches_partial_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fault.wav");
    let mut metadata = CaptureBlockMetadata::legacy(0, 1, 1);
    metadata.session_id = "owned".into();
    let (mut sink, writer) =
        AudioRecordingWriter::create_owned(&path, 48000, 1, 8, "owned".into(), &metadata).unwrap();
    sink.push(&[0.1]);
    assert!(matches!(
        writer.finish_owned(),
        Err(RecordingError::OwnedCaptureFault { .. })
    ));
}

#[test]
fn wholly_dropped_callback_is_inferred_from_final_frame_watermark_without_duplicate_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("whole-block.wav");
    let mut first = CaptureBlockMetadata::legacy(0, 1, 2);
    first.session_id = "whole".into();
    let (mut sink, writer) =
        AudioRecordingWriter::create_owned(&path, 48000, 2, 2, "whole".into(), &first).unwrap();
    sink.push_with_metadata(&[0.2, -0.2], &first).unwrap();
    let mut lost = first.clone();
    lost.capture_frame_start = 1;
    lost.frames = 2;
    lost.adc_monotonic_ns = None;
    sink.push_with_metadata(&[0.3, -0.3, 0.4, -0.4], &lost)
        .unwrap();
    let captured = writer.finish_owned().unwrap();
    assert_eq!(captured.metadata.len(), 1);
    assert_eq!(captured.metadata[0].capture_frame_start, 0);
    assert_eq!(
        captured.gaps,
        vec![float_engine::CaptureGap {
            start_frame: 1,
            frames: 2,
            reason: CaptureGapReason::TrailingOverrun
        }]
    );
    assert_eq!(captured.recording.frames, 3);
    let samples: Vec<f32> = hound::WavReader::open(path)
        .unwrap()
        .samples::<f32>()
        .map(Result::unwrap)
        .collect();
    assert_eq!(samples, vec![0.2, -0.2, 0.0, 0.0, 0.0, 0.0]);
}

#[test]
fn estimator_reanchors_offset_on_first_observation_and_restart() {
    let mut estimator = ClockEstimator::new(4, 0.000048, 7).unwrap();
    estimator.observe(1_000_000_000, 10_000, false).unwrap();
    assert_eq!(
        estimator.map_position(1_000_000_000).unwrap().raw_frame,
        10_000
    );
    estimator.observe(2_000_000_000, 58_000, false).unwrap();
    estimator.observe(9_000_000_000, 900_000, true).unwrap();
    assert_eq!(
        estimator.map_position(9_000_000_000).unwrap().raw_frame,
        900_000
    );
    assert_eq!(
        estimator
            .map_position(9_000_000_000)
            .unwrap()
            .corrected_frame,
        899_993
    );
}

#[test]
fn clock_mapper_rejects_nonpositive_or_nonfinite_rates() {
    for rate in [0.0, -0.000048, f64::NAN, f64::INFINITY] {
        let mapper = ClockMapper {
            epoch: 1,
            origin_ns: 0,
            origin_frame: 0,
            frames_per_ns: rate,
            residual_calibration_frames: 0,
        };
        assert!(
            mapper.map(1, 1_000_000).is_err(),
            "invalid rate {rate} must not map"
        );
    }
}

#[test]
fn estimator_handles_extreme_signed_anchor_span_without_panicking() {
    let mut estimator = ClockEstimator::new(4, 1.0, 0).unwrap();
    estimator.observe(0, i64::MIN, false).unwrap();
    estimator.observe(u64::MAX, i64::MAX, false).unwrap();
    assert_eq!(estimator.stream_epoch, 0);
    assert!((estimator.frames_per_ns - 1.0).abs() < 1e-12);
}

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

#[test]
fn owned_callback_and_ring_overrun_do_not_allocate() {
    let dir = tempfile::tempdir().unwrap();
    let mut metadata = CaptureBlockMetadata::legacy(0, 2, 2);
    metadata.session_id = "allocation-check".into();
    let (mut sink, writer) = AudioRecordingWriter::create_owned(
        dir.path().join("capture.wav"),
        48000,
        2,
        2,
        metadata.session_id.clone(),
        &metadata,
    )
    .unwrap();
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| sink.push_with_metadata(&[0.2; 4], &metadata).unwrap());
    metadata.capture_frame_start = 2;
    assert_no_alloc::assert_no_alloc(|| sink.push_with_metadata(&[0.2; 4], &metadata).unwrap());
    assert_eq!(assert_no_alloc::violation_count(), 0);
    let recording = writer.finish_owned().unwrap();
    assert_eq!(recording.recording.frames, 4);
    assert_eq!(recording.recording.dropped_samples, 6);
}

#[test]
fn estimator_separates_constant_offset_calibration_and_sustained_drift() {
    let mut e = ClockEstimator::new(8, 0.000048, 13).unwrap();
    for second in 1..=3600 {
        e.observe(second * 1_000_000_000, 777 + second as i64 * 48_048, false)
            .unwrap();
    }
    assert_eq!(e.stream_epoch, 0);
    assert!((e.frames_per_ns / 0.000048 - 1.001).abs() < 1e-10);
    assert!((e.offset_frames - 777.0).abs() < 1e-5);
    let mapped = e.map_position(3_600_000_000_000).unwrap();
    assert_eq!(mapped.raw_frame, 777 + 3600 * 48048);
    assert_eq!(mapped.corrected_frame, mapped.raw_frame - 13);
}

#[cfg(unix)]
#[test]
fn writer_file_size_failure_preserves_identifiable_partial_audio() {
    const CHILD: &str = "FLOAT_AUDIO_V2_FSIZE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("limited.partial.wav");
        let (mut sink, writer) = AudioRecordingWriter::create(&path, 48000, 2, 8192).unwrap();
        sink.push(&[0.1; 8192]);
        let error = writer
            .finish()
            .expect_err("RLIMIT_FSIZE must reject this real file write");
        match error {
            RecordingError::PartialAudio { path: retained, .. } => {
                assert_eq!(retained, path);
                assert!(retained.exists(), "failed take must not be deleted");
            }
            other => panic!("unexpected error: {other}"),
        }
        return;
    }
    let output = std::process::Command::new("python3")
        .args(["-c", "import os,resource,signal,sys; signal.signal(signal.SIGXFSZ,signal.SIG_IGN); resource.setrlimit(resource.RLIMIT_FSIZE,(4096,4096)); os.execv(sys.argv[1],[sys.argv[1],'--exact','writer_file_size_failure_preserves_identifiable_partial_audio','--nocapture'])"])
        .arg(std::env::current_exe().unwrap()).env(CHILD, "1").output().unwrap();
    assert!(
        output.status.success(),
        "child failed: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn owned_capture_retains_the_supplied_session_identity_in_callback_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.wav");
    let mut metadata = CaptureBlockMetadata::legacy(0, 1, 1);
    metadata.session_id = "desktop-session-42".into();
    let (mut sink, writer) = AudioRecordingWriter::create_owned(
        &path,
        48_000,
        1,
        8,
        metadata.session_id.clone(),
        &metadata,
    )
    .unwrap();
    sink.push_with_metadata(&[0.25], &metadata).unwrap();
    let captured = writer.finish_owned().unwrap();
    assert_eq!(captured.metadata[0].session_id, "desktop-session-42");
    assert_eq!(
        captured.metadata[0].timestamp_quality,
        TimestampQuality::Unavailable
    );
}

#[test]
fn null_backend_metadata_callback_feeds_owned_writer_with_capture_frames() {
    use float_engine::{AudioInputAdapter, InputStreamRequest, NullBackend};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("null-owned.wav");
    let mut metadata = CaptureBlockMetadata::legacy(0, 2, 1);
    metadata.session_id = "null-session".into();
    metadata.stream_epoch = 77;
    let (sink, writer) = AudioRecordingWriter::create_owned(
        &path,
        48_000,
        1,
        8,
        metadata.session_id.clone(),
        &metadata,
    )
    .unwrap();
    let callback = sink.into_owned_callback(metadata);
    let request = InputStreamRequest {
        device_id: None,
        sample_rate: 48_000,
        channels: 1,
        block_size: 2,
    };
    let mut backend = NullBackend::new();
    let mut stream = backend.open_input_with_metadata(request, callback).unwrap();
    stream.inject(&[0.1, 0.2]).unwrap();
    stream.inject(&[0.3, 0.4]).unwrap();
    let captured = writer.finish_owned().unwrap();
    assert_eq!(captured.recording.frames, 4);
    assert_eq!(
        captured
            .metadata
            .iter()
            .map(|block| block.capture_frame_start)
            .collect::<Vec<_>>(),
        vec![0, 2]
    );
    assert_eq!(captured.metadata[1].session_id, "null-session");
    assert_eq!(
        captured.metadata[0].timestamp_quality,
        TimestampQuality::Unavailable
    );
}

#[test]
fn owned_capture_distinguishes_input_stream_xrun_from_metadata_fault() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stream-xrun.wav");
    let mut metadata = CaptureBlockMetadata::legacy(0, 2, 1);
    metadata.session_id = "stream-xrun".into();
    let (mut sink, writer) = AudioRecordingWriter::create_owned(
        &path,
        48_000,
        1,
        16,
        metadata.session_id.clone(),
        &metadata,
    )
    .unwrap();
    let monitor = sink.monitor();
    sink.push_with_metadata(&[0.25, -0.25], &metadata).unwrap();
    monitor.mark_stream_error(AudioErrorKind::Xrun);

    let error = writer.finish_owned().unwrap_err();
    match &error {
        RecordingError::OwnedCaptureStreamError {
            kind,
            message,
            path: partial_path,
        } => {
            assert_eq!(*kind, AudioErrorKind::Xrun);
            assert!(message.contains("overrun"));
            assert_eq!(partial_path, &path);
        }
        other => panic!("expected OwnedCaptureStreamError, got {other:?}"),
    }
    let rendered = error.to_string();
    assert!(
        rendered.contains("overrun") && rendered.contains("Xrun"),
        "unexpected error message: {rendered}"
    );
    assert!(
        !rendered.to_lowercase().contains("metadata fault"),
        "stream error must not be reported as a metadata fault: {rendered}"
    );

    let mut wav = hound::WavReader::open(&path).unwrap();
    let samples: Vec<f32> = wav.samples::<f32>().map(Result::unwrap).collect();
    assert_eq!(samples, vec![0.25, -0.25]);
    let sidecar: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path.with_extension("capture.json")).unwrap())
            .unwrap();
    assert_eq!(sidecar["recording_state"], "uncommittable_partial");
    assert_eq!(sidecar["fault_kind"], "input_stream_error");
    assert_eq!(sidecar["stream_error"]["kind"], "Xrun");
}

#[test]
fn owned_capture_unknown_backend_stream_error_does_not_claim_overrun_or_metadata_fault() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stream-backend.wav");
    let mut metadata = CaptureBlockMetadata::legacy(0, 2, 1);
    metadata.session_id = "stream-backend".into();
    let (mut sink, writer) = AudioRecordingWriter::create_owned(
        &path,
        48_000,
        1,
        16,
        metadata.session_id.clone(),
        &metadata,
    )
    .unwrap();
    let monitor = sink.monitor();
    sink.push_with_metadata(&[0.1, 0.2], &metadata).unwrap();
    monitor.mark_stream_error(AudioErrorKind::Backend);

    let error = writer.finish_owned().unwrap_err();
    assert!(matches!(
        error,
        RecordingError::OwnedCaptureStreamError {
            kind: AudioErrorKind::Backend,
            ..
        }
    ));
    let rendered = error.to_string().to_lowercase();
    assert!(
        !rendered.contains("overrun") && !rendered.contains("xrun"),
        "unspecified backend error must not claim overrun: {rendered}"
    );
    assert!(
        !rendered.contains("metadata fault"),
        "stream error must not be reported as a metadata fault: {rendered}"
    );
    assert!(path.exists());
    assert!(path.with_extension("capture.json").exists());
}

#[test]
fn owned_capture_true_metadata_fault_stays_metadata_fault_even_with_stream_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("true-metadata-fault.wav");
    let mut metadata = CaptureBlockMetadata::legacy(0, 1, 1);
    metadata.session_id = "true-metadata-fault".into();
    let (mut sink, writer) = AudioRecordingWriter::create_owned(
        &path,
        48_000,
        1,
        8,
        metadata.session_id.clone(),
        &metadata,
    )
    .unwrap();
    let monitor = sink.monitor();
    sink.push(&[0.1]);
    monitor.mark_stream_error(AudioErrorKind::Xrun);

    let error = writer.finish_owned().unwrap_err();
    assert!(matches!(error, RecordingError::OwnedCaptureFault { .. }));
    assert!(error.to_string().contains("metadata fault"));
}

#[test]
fn owned_capture_every_stream_error_kind_is_uncommittable_and_first_kind_wins() {
    use AudioErrorKind as K;
    let kinds = [
        K::NoInputDevice,
        K::NoOutputDevice,
        K::DeviceUnavailable,
        K::PermissionDenied,
        K::DeviceBusy,
        K::UnsupportedConfiguration,
        K::HostUnavailable,
        K::RealtimePriorityDenied,
        K::Xrun,
        K::StreamInvalidated,
        K::Backend,
    ];
    for kind in kinds {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kind.wav");
        let mut metadata = CaptureBlockMetadata::legacy(0, 1, 1);
        metadata.session_id = "kind".into();
        let (sink, writer) = AudioRecordingWriter::create_owned(
            &path,
            48_000,
            1,
            8,
            metadata.session_id.clone(),
            &metadata,
        )
        .unwrap();
        let monitor = sink.monitor();
        monitor.mark_stream_error(kind);
        monitor.mark_stream_error(K::Xrun);
        match writer.finish_owned().unwrap_err() {
            RecordingError::OwnedCaptureStreamError { kind: got, .. } => assert_eq!(got, kind),
            other => panic!("expected OwnedCaptureStreamError for {kind:?}, got {other:?}"),
        }
    }
}

#[test]
fn owned_capture_stream_error_survives_poisoned_unrelated_lock_on_monitor_clone() {
    // The error slot is lock-free: marking from a panicking thread's aftermath
    // and from clones must still make the take uncommittable.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("poison.wav");
    let mut metadata = CaptureBlockMetadata::legacy(0, 1, 1);
    metadata.session_id = "poison".into();
    let (sink, writer) = AudioRecordingWriter::create_owned(
        &path,
        48_000,
        1,
        8,
        metadata.session_id.clone(),
        &metadata,
    )
    .unwrap();
    let monitor = sink.monitor();
    let clone = monitor.clone();
    let _ = std::thread::spawn(move || {
        clone.mark_stream_error(AudioErrorKind::DeviceBusy);
        panic!("simulated panic after marking");
    })
    .join();
    assert!(matches!(
        writer.finish_owned().unwrap_err(),
        RecordingError::OwnedCaptureStreamError {
            kind: AudioErrorKind::DeviceBusy,
            ..
        }
    ));
}
