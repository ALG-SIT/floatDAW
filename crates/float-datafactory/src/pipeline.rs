//! End-to-end pair generation pipeline using offline rendering.
//!
//! Synthesizes signals, configures test projects, runs offline rendering,
//! and gathers comparative analysis summaries.

use float_core::{
    Actor, ApplyContext, AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, CommandPolicy, Db, EffectInstance, MediaAsset, MediaStorageMode, MixerState,
    PermissionLevel, PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime,
    StretchMode, TempoMap, TimeSignature, Timestamp, Track, TrackId, TrackKind, TrackMixState,
};
use float_dsp::AnalysisKind;
use float_engine::{EngineService, EngineServiceThread};
use float_media::MediaBuffer;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

use crate::persistence::{SignalInfo, SynthesisPair};
use crate::sampler::sample_batch;

/// Helper function to create a Uuid deterministically from a seed and namespace prefix.
fn deterministic_uuid(prefix: u64, seed: u64) -> Uuid {
    Uuid::from_u128((prefix as u128) << 64 | (seed as u128))
}

/// Generates a single synthesis pair deterministically for the given seed.
///
/// # Errors
///
/// Returns an error if engine initialization, rendering, or analysis fails.
pub fn generate_pair(seed: u64) -> Result<SynthesisPair, Box<dyn std::error::Error>> {
    let sample_rate = 48_000;
    let length_samples = 2_048;

    // 1. Determine UUIDs based on the seed
    let project_id = ProjectId::from_uuid(deterministic_uuid(1, seed));
    let track_id = TrackId::from_uuid(deterministic_uuid(2, seed));
    let clip_id = ClipId::from_uuid(deterministic_uuid(3, seed));
    let media_id = float_core::MediaId::from_uuid(deterministic_uuid(4, seed));
    let effect_id = float_core::InstanceId::from_uuid(deterministic_uuid(5, seed));

    // 2. Synthesize a deterministic sine wave signal based on seed
    // Using a simple algorithm to compute sine values deterministically
    let freq = 220.0 + (seed % 20) as f32 * 20.0; // deterministic frequency based on seed
    let mut samples = Vec::with_capacity(length_samples as usize);
    for frame in 0..length_samples {
        let phase = 2.0 * std::f32::consts::PI * freq * (frame as f32) / (sample_rate as f32);
        samples.push(phase.sin() * 0.4); // Max amplitude 0.4
    }

    let media_buffer = MediaBuffer::new(Arc::<[f32]>::from(samples), 1, sample_rate)?;
    let mut media_map = HashMap::new();
    media_map.insert(media_id, media_buffer);

    // 3. Build a project structure with 1 Track containing 1 Clip and 1 Effect (float.eq)
    let clip = Clip::new(
        clip_id,
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(length_samples as i64).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                media_id,
                SampleTime::ZERO,
                length_samples as i64,
                StretchMode::None,
            )
            .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )?;

    let eq_effect = EffectInstance::new(
        effect_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.eq".to_owned(),
        },
        "eq-slot",
        0,
    );

    let track = Track::from_parts(
        track_id,
        TrackKind::Audio,
        "SynthTrack",
        vec![clip],
        vec![eq_effect],
        Vec::new(),
        TrackMixState::default(),
    );

    let project = Project::new(
        ProjectMeta::new(
            1,
            project_id,
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![track],
        MixerState::default(),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/synth.wav",
            "hash-synth",
            MediaStorageMode::CopiedOriginal,
        )],
    )?;

    // 4. Instantiate EngineService and EngineServiceThread
    let service = EngineService::new(float_core::CommandBus::new(project), media_map, 32)?;
    let (service, rt) = EngineServiceThread::spawn(service)?;
    drop(rt); // Terminate the real-time thread since we are in offline mode

    // 5. Render "Before" state
    let render_before = service.render_current(0, length_samples)?;
    let analysis_before = float_dsp::analyze_interleaved(
        &render_before.samples,
        2, // Stereo output
        render_before.sample_rate,
        AnalysisKind::Full,
    );

    // 6. Generate deterministic command batch
    let batch = sample_batch(seed, track_id, clip_id, effect_id);

    // 7. Render "After" state using render_draft (dry-run proposal)
    let context = ApplyContext::propose(
        Actor::AI {
            session_id: format!("datafactory-{}", seed),
        },
        Timestamp::new(seed as i64), // deterministic timestamp
        CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64),
    );

    let (_draft, render_after) = service.render_draft(batch.clone(), context, 0, length_samples)?;

    let analysis_after = float_dsp::analyze_interleaved(
        &render_after.samples,
        2, // Stereo output
        render_after.sample_rate,
        AnalysisKind::Full,
    );

    let input_signal_info = SignalInfo {
        sample_rate,
        length_samples,
        generator_type: format!("sine_{:.1}hz", freq),
    };

    Ok(SynthesisPair {
        schema_version: crate::persistence::SCHEMA_VERSION,
        seed,
        input_signal_info,
        command_batch: batch,
        analysis_before,
        analysis_after,
    })
}
