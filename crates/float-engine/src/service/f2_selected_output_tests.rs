//! Public selected-output rendering must exclude unrelated failed native processors.

use super::*;
use float_plugin_sandbox::{PluginHealth, SandboxGainChain};

const SAMPLE_RATE: u32 = 48_000;
const END: u64 = 96_000;
// Apple SDK AUComponent.h: MusicDevice / DLSSynth / Apple (the subtype ends in a space).
// DLSMusicDevice accepts the MIDI controls sent by production offline Reset.
// Use only the native device's default GM bank; do not configure or load a bank here.
const APPLE_DLS: &str = "aumu:dls :appl";

fn cached_processor(service: &EngineService, instance: InstanceId) -> Arc<SandboxGainChain> {
    let cache = service.offline_graph.lock().unwrap();
    let graph = &cache
        .as_ref()
        .expect("healthy render populated cache")
        .graph;
    graph
        .offline_processors(None)
        .into_iter()
        .find_map(|(id, processor)| (id == instance).then_some(processor))
        .expect("real AU must remain in the complete offline graph")
}

fn assert_unchanged(service: &EngineService, project: &Project, bytes: &[u8]) {
    assert_eq!(
        float_persist::serialize_project_json(
            project,
            float_core::ProjectRevision::ZERO,
            "f2-fixture"
        )
        .unwrap(),
        bytes
    );
    assert_eq!(
        float_persist::serialize_project_json(
            service.project(),
            float_core::ProjectRevision::ZERO,
            "f2-fixture"
        )
        .unwrap(),
        bytes
    );
    let cache = service.offline_graph.lock().unwrap();
    assert_eq!(
        float_persist::serialize_project_json(
            &cache.as_ref().unwrap().project,
            float_core::ProjectRevision::ZERO,
            "f2-fixture"
        )
        .unwrap(),
        bytes,
        "offline cache must retain the full project"
    );
}

fn assert_stereo_audio(label: &str, render: &OfflineRender) {
    assert_eq!(render.start_sample, 0);
    assert_eq!(render.sample_rate, SAMPLE_RATE);
    assert_eq!(render.samples.len(), END as usize * 2);
    assert!(render.samples.iter().all(|sample| sample.is_finite()));
    let mut peaks = [0.0_f32; 2];
    for frame in render.samples.chunks_exact(2) {
        for channel in 0..2 {
            peaks[channel] = peaks[channel].max(frame[channel].abs());
        }
    }
    eprintln!(
        "{label}: frames={} peak={} left={} right={} warnings={:?}",
        render.samples.len() / 2,
        peaks[0].max(peaks[1]),
        peaks[0],
        peaks[1],
        render.warnings
    );
    assert!(peaks[0] > 1.0e-5, "{label}: left channel is silent");
    assert!(peaks[1] > 1.0e-5, "{label}: right channel is silent");
}

fn assert_b_reset_error(error: &EngineServiceError, b: InstanceId) {
    assert!(
        matches!(error, EngineServiceError::Graph(GraphCompileError::PluginStateCapture {
            instance, message,
        }) if *instance == b && message == "offline processor reset failed: sandbox process is not healthy"),
        "expected exact B reset failure, got {error:?}: {error}"
    );
}

#[test]
#[ignore = "macOS native Apple AU; build the same-worktree helper, set FLOAT_PLUGIN_HOST to it, and run with --ignored --exact --nocapture"]
fn selected_source_survives_unrelated_crashed_apple_au_reset() {
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let metadata = std::process::Command::new(cargo)
        .current_dir(&workspace)
        .args(["metadata", "--locked", "--no-deps", "--format-version", "1"])
        .output()
        .expect("prerequisite: cargo metadata must run for this workspace");
    assert!(
        metadata.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&metadata.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&metadata.stdout).unwrap();
    let target = metadata["target_directory"]
        .as_str()
        .expect("cargo metadata target_directory");
    let expected_host = PathBuf::from(target)
        .join("debug/float-plugin-host")
        .canonicalize()
        .expect("prerequisite: build this workspace's float-plugin-host in its Cargo target");
    let host = PathBuf::from(std::env::var_os("FLOAT_PLUGIN_HOST").expect(
        "prerequisite: FLOAT_PLUGIN_HOST must explicitly name this candidate's built helper",
    ));
    assert_eq!(host.canonicalize().unwrap(), expected_host);
    // Discovery gives PATH precedence over HOST; do not allow a stale installed helper.
    if let Some(path) = std::env::var_os("FLOAT_PLUGIN_HOST_PATH") {
        assert_eq!(PathBuf::from(path).canonicalize().unwrap(), expected_host);
    }
    eprintln!("native AU fixture={APPLE_DLS} host={}", host.display());

    let selected = TrackId::from_uuid(uuid::Uuid::from_u128(0xf2_501));
    let unrelated = TrackId::from_uuid(uuid::Uuid::from_u128(0xf2_502));
    let b = InstanceId::from_uuid(uuid::Uuid::from_u128(0xf2_503));
    let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xf2_504));
    let meta = float_core::ProjectMeta::new(
        1,
        float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(0xf2_500)),
        SAMPLE_RATE,
        float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        float_core::TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let tracks = [selected, unrelated]
        .into_iter()
        .enumerate()
        .map(|(index, track_id)| {
            let (kind, placement, extent, content) = if track_id == unrelated {
                // Eight quarters at 120 BPM hold the note beyond the two-second render.
                // Match the engine's existing MIDI fixture, using the AU's default program.
                let len = float_core::BeatTick::new(8 * float_core::TICKS_PER_QUARTER).unwrap();
                (
                    float_core::TrackKind::Midi,
                    float_core::ClipPlacement::Musical {
                        start: float_core::BeatTick::ZERO,
                    },
                    float_core::ClipExtent::Musical { len },
                    float_core::ClipContent::Midi(float_core::MidiClipContent {
                        notes: vec![float_core::Note::new(
                            float_core::BeatTick::ZERO,
                            len,
                            60,
                            100,
                        )],
                        events: Vec::new(),
                        local_start: float_core::BeatTick::ZERO,
                        local_len: len,
                    }),
                )
            } else {
                (
                    float_core::TrackKind::Audio,
                    float_core::ClipPlacement::Absolute {
                        start: float_core::SampleTime::ZERO,
                    },
                    float_core::ClipExtent::samples(END as i64).unwrap(),
                    float_core::ClipContent::Audio(
                        float_core::AudioClipContent::new(
                            media_id,
                            float_core::SampleTime::ZERO,
                            END as i64,
                            float_core::StretchMode::None,
                        )
                        .unwrap(),
                    ),
                )
            };
            let clip = float_core::Clip::new(
                float_core::ClipId::from_uuid(uuid::Uuid::from_u128(0xf2_510 + index as u128)),
                placement,
                extent,
                content,
                float_core::ClipFades::default(),
                float_core::Db::UNITY,
            )
            .unwrap();
            let chain = if track_id == unrelated {
                vec![float_core::EffectInstance::new(
                    b,
                    float_core::PluginId {
                        backend: PluginBackendKind::Au,
                        id: APPLE_DLS.into(),
                    },
                    "B: Apple DLSMusicDevice",
                    0,
                )]
            } else {
                Vec::new()
            };
            float_core::Track::from_parts(
                track_id,
                kind,
                if track_id == selected { "S" } else { "B" },
                vec![clip],
                chain,
                Vec::new(),
                float_core::TrackMixState::default(),
            )
        })
        .collect();
    let project = Project::new(
        meta,
        tracks,
        float_core::MixerState::default(),
        vec![float_core::MediaAsset::new(
            media_id,
            None,
            "media/resident-stereo.wav",
            "f2-resident-stereo",
            float_core::MediaStorageMode::CopiedOriginal,
        )],
    )
    .unwrap();
    let b_track = project.track(unrelated).unwrap();
    assert!(!b_track.mute());
    assert!(!crate::graph::track_reaches_output_target(
        &project,
        b_track,
        Some(selected)
    ));
    assert!(crate::graph::track_reaches_output_target(
        &project, b_track, None
    ));
    let samples: Vec<f32> = (0..END)
        .flat_map(|frame| {
            let phase = std::f32::consts::TAU * 220.0 * frame as f32 / SAMPLE_RATE as f32;
            [0.2 * phase.sin(), 0.15 * phase.sin()]
        })
        .collect();
    let media = PlaybackMedia::from([(
        media_id,
        float_media::MediaBuffer::new(Arc::<[f32]>::from(samples), 2, SAMPLE_RATE).unwrap(),
    )]);
    let before = float_persist::serialize_project_json(
        &project,
        float_core::ProjectRevision::ZERO,
        "f2-fixture",
    )
    .unwrap();
    let service = EngineService::new(CommandBus::new(project.clone()), media, 16).unwrap();

    // Exercise the same public method and complete topology before introducing failure.
    let healthy_selected = service
        .render_project_target(&project, 0, END, Some(selected))
        .expect("healthy full topology must render S through the public API");
    assert_stereo_audio("healthy Some(S)", &healthy_selected);
    let original_b = cached_processor(&service, b);
    assert_eq!(original_b.poll_health(), PluginHealth::Available);
    let healthy_main = service
        .render_project_target(&project, 0, END, None)
        .expect("healthy full topology must render main through the public API");
    assert_stereo_audio("healthy None/main", &healthy_main);
    assert!(
        healthy_main
            .samples
            .iter()
            .zip(&healthy_selected.samples)
            .any(|(main, selected)| (main - selected).abs() > 1.0e-4),
        "unmuted B must contribute to main"
    );
    assert!(Arc::ptr_eq(&original_b, &cached_processor(&service, b)));
    assert_unchanged(&service, &project, &before);

    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.kill_sandbox_child_for_test(b));
        let health = graph.plugin_health();
        eprintln!("after actual B child exit: {health:?}");
        assert!(
            health
                .iter()
                .any(|entry| { entry.instance_id == b && entry.health == PluginHealth::Crashed })
        );
    }
    assert_unchanged(&service, &project, &before);

    // Main still depends on B. Check its exact error before the selected-output RED.
    let main_error = match service.render_project_target(&project, 0, END, None) {
        Err(error) => error,
        Ok(render) => {
            eprintln!(
                "hypothesis rejected: unhealthy main succeeded; frames={} retained_B={}",
                render.samples.len() / 2,
                Arc::ptr_eq(&original_b, &cached_processor(&service, b))
            );
            service.shutdown().unwrap();
            panic!(
                "main accepted crashed B; this is a fixture/control failure, not the selected-output RED"
            );
        }
    };
    eprintln!("unhealthy None/main: {main_error:?}; product error: {main_error}");
    assert_b_reset_error(&main_error, b);
    assert!(
        Arc::ptr_eq(&original_b, &cached_processor(&service, b)),
        "hypothesis rejected: public main replaced crashed B"
    );
    assert_eq!(original_b.health(), PluginHealth::Crashed);
    assert_unchanged(&service, &project, &before);

    let selected_result = service.render_project_target(&project, 0, END, Some(selected));
    if let Err(error) = &selected_result {
        eprintln!("unhealthy Some(S): {error:?}; product error: {error}");
        assert_b_reset_error(error, b);
    }
    assert!(
        Arc::ptr_eq(&original_b, &cached_processor(&service, b)),
        "hypothesis rejected: public Some(S) replaced crashed B"
    );
    assert_eq!(original_b.health(), PluginHealth::Crashed);
    assert_unchanged(&service, &project, &before);
    service.shutdown().unwrap();

    // Expected RED: render_project_snapshot loses Some(S) before reset/prepare.
    let selected_render = selected_result
        .expect("Some(S) must succeed: unrelated crashed B has no path to selected S");
    assert_stereo_audio("unhealthy unrelated B, Some(S)", &selected_render);
    assert_eq!(
        selected_render
            .samples
            .iter()
            .map(|sample| sample.to_bits())
            .collect::<Vec<_>>(),
        healthy_selected
            .samples
            .iter()
            .map(|sample| sample.to_bits())
            .collect::<Vec<_>>(),
        "Some(S) samples must remain bit-identical after unrelated B crashes"
    );
}
