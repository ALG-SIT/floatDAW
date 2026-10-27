//! Strict range, readiness, revision, and completion contract tests.

use float_engine::{
    Readiness, RenderError, RenderManifest, RenderRequest, StemMode, TailPolicy,
    validate_completion, validate_readiness,
};
fn request() -> RenderRequest {
    RenderRequest {
        start: -20,
        end: 80,
        preroll_start: -100,
        latency_frames: 32,
        tail: TailPolicy::FixedFrames(50),
    }
}
#[test]
fn strict_render_rejects_unconfirmed_readiness_by_default() {
    assert_eq!(
        validate_readiness(&[Readiness::ReadyUnconfirmed], false),
        Err(RenderError::ReadinessRejected)
    );
}
#[test]
fn negative_range_plan_keeps_signed_time_and_checked_trim() {
    let p = request().plan().unwrap();
    assert_eq!(p.process_start, -100);
    assert_eq!(p.output_frames, 150);
    assert_eq!(p.trim_start_frames, 112);
}
#[test]
fn render_plan_rejects_signed_endpoint_overflow() {
    let r = RenderRequest {
        start: i64::MAX - 1,
        end: i64::MAX,
        preroll_start: i64::MAX - 1,
        latency_frames: 2,
        tail: TailPolicy::FixedFrames(0),
    };
    assert_eq!(r.plan(), Err(RenderError::ArithmeticOverflow));
}

#[test]
fn revision_fence_requires_exact_revision_and_transition_completion() {
    use float_engine::RevisionFence;
    assert!(
        RevisionFence {
            requested_revision: 9,
            applied_revision: 9,
            transition_complete: true
        }
        .validate()
        .is_ok()
    );
    assert_eq!(
        RevisionFence {
            requested_revision: 9,
            applied_revision: 8,
            transition_complete: true
        }
        .validate(),
        Err(RenderError::RevisionMismatch)
    );
    assert_eq!(
        RevisionFence {
            requested_revision: 9,
            applied_revision: 9,
            transition_complete: false
        }
        .validate(),
        Err(RenderError::RevisionMismatch)
    );
}

#[test]
fn capture_fence_binds_revision_and_exact_requested_range() {
    use float_engine::{CaptureRangeFence, RevisionFence};
    let plan = request().plan().unwrap();
    let revision = RevisionFence {
        requested_revision: 3,
        applied_revision: 3,
        transition_complete: true,
    };
    assert!(
        CaptureRangeFence {
            revision,
            plan,
            captured_start: -20,
            captured_end: 80
        }
        .validate()
        .is_ok()
    );
    assert_eq!(
        CaptureRangeFence {
            revision,
            plan,
            captured_start: -19,
            captured_end: 80
        }
        .validate(),
        Err(RenderError::InvalidRange)
    );
}

#[test]
fn nonlinear_master_cannot_claim_additive_mix_stems() {
    use float_engine::validate_stem_reconstruction;
    assert!(validate_stem_reconstruction(StemMode::MixContribution, false, true).is_ok());
    assert_eq!(
        validate_stem_reconstruction(StemMode::MixContribution, true, true),
        Err(RenderError::Degraded(
            "nonlinear master prevents additive stem guarantee"
        ))
    );
}
#[test]
fn a_zero_host_xrun_does_not_hide_plugin_underrun() {
    let m = RenderManifest {
        project_revision: 1,
        project_semantic_hash: "p".into(),
        plan_hash: "q".into(),
        engine_build: "e".into(),
        compiler_and_dependency_lock: "rust/lock".into(),
        os: "o".into(),
        isa_and_simd_policy: "scalar".into(),
        sample_rate: 48000,
        channel_layout: vec!["stereo".into()],
        internal_precision: "f64".into(),
        process_mode: "serial".into(),
        quantum: 128,
        range_start: 0,
        range_end: 100,
        preroll_policy: "project-start".into(),
        latency_plan_hash: "l".into(),
        tail_policy: TailPolicy::FixedFrames(0),
        stem_mode: StemMode::MixContribution,
        stem_reconstruction_guaranteed: false,
        plugin_identities: vec![],
        plugins: vec![],
        media_hashes: vec![],
        missing_assets: vec![],
        readiness: vec![Readiness::ReadyConfirmed],
        readiness_evidence: vec!["confirmed-by-loader".into()],
        readiness_override: false,
        readiness_override_evidence: None,
        fallback_intervals: vec![],
        dropped_events: 0,
        plugin_underruns: 1,
        event_loss: false,
        non_finite_samples: 0,
        xrun_count: 0,
        output_frames: 100,
        output_hash: Some("h".into()),
        output_format: "wav-f32".into(),
        completion_status: "completed".into(),
        provenance: [("source".into(), "test".into())].into(),
        random_seed: Some("fixed:1".into()),
        dither_policy: "none".into(),
        warnings: vec![],
        overrides: vec![],
    };
    assert_eq!(
        validate_completion(&m, 100),
        Err(RenderError::Degraded("plugin underrun"))
    );
    let encoded = serde_json::to_value(&m).unwrap();
    let roundtrip: RenderManifest = serde_json::from_value(encoded.clone()).unwrap();
    assert_eq!(roundtrip, m);
    assert_eq!(encoded["stem_reconstruction_guaranteed"], false);
    assert_eq!(encoded["xrun_count"], 0);
    let mut invalid = m.clone();
    invalid.plugin_underruns = 0;
    invalid.output_hash = Some("   ".into());
    assert_eq!(
        validate_completion(&invalid, 100),
        Err(RenderError::Incomplete)
    );
    invalid = m.clone();
    invalid.plugin_underruns = 0;
    invalid.sample_rate = 0;
    assert_eq!(
        validate_completion(&invalid, 100),
        Err(RenderError::InvalidManifest)
    );
    invalid = m.clone();
    invalid.plugin_underruns = 0;
    invalid.output_frames = 99;
    assert_eq!(
        validate_completion(&invalid, 100),
        Err(RenderError::LengthMismatch)
    );
    invalid = m.clone();
    invalid.plugin_underruns = 0;
    invalid.range_end = 101;
    assert_eq!(
        validate_completion(&invalid, 100),
        Err(RenderError::LengthMismatch)
    );
}
