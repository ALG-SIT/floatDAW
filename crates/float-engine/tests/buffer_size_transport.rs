//! Runtime buffer reconfiguration must not strand a retained sandbox generation.

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, CommandBus,
    Db, EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime, StretchMode,
    TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{EngineService, RtProcessor};
use float_media::MediaBuffer;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

fn service(latency: u32) -> (EngineService, tempfile::TempDir) {
    service_with_plugin(latency, "dev.floatdaw.sandbox-gain-test", true)
}

fn service_with_plugin(
    latency: u32,
    plugin_id: &str,
    music: bool,
) -> (EngineService, tempfile::TempDir) {
    let master_id = TrackId::from_uuid(Uuid::from_u128(1));
    let master = Track::from_parts(
        master_id,
        TrackKind::Master,
        "Master",
        vec![],
        vec![EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(2)),
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: plugin_id.into(),
            },
            "latency-fixture",
            latency,
        )],
        vec![],
        TrackMixState::default(),
    );
    let media_id = MediaId::from_uuid(Uuid::from_u128(4));
    let clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(5)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(480_000).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, 480_000, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let source = Track::from_parts(
        TrackId::from_uuid(Uuid::from_u128(6)),
        TrackKind::Audio,
        "constant source",
        vec![clip],
        vec![],
        vec![],
        TrackMixState::default(),
    );
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(Uuid::from_u128(3)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![source, master],
        MixerState::new(Some(master_id)),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/constant.wav",
            "constant",
            MediaStorageMode::CopiedOriginal,
        )],
    )
    .unwrap();
    let media = HashMap::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(vec![0.25; 480_000]), 1, 48_000).unwrap(),
    )]);
    let project_dir = tempfile::tempdir().unwrap();
    let service = if music {
        EngineService::new_music_making_with_plugin_exclusions(
            CommandBus::new(project),
            media,
            64,
            project_dir.path(),
            vec![],
        )
    } else {
        // The gated helper is the existing Legacy activation fixture. Positive
        // cases above use the application's Music profile.
        EngineService::new(CommandBus::new(project), media, 64)
    }
    .unwrap();
    (service, project_dir)
}

fn callback(rt: &mut RtProcessor, output: &mut [f32]) {
    rt.process(output);
    // Give an actual child one callback period, not a burst of 16 requests.
    std::thread::sleep(Duration::from_secs_f64(
        output.len() as f64 / 2.0 / 48_000.0,
    ));
}

#[test]
fn buffer_switch_during_playback_keeps_advancing() {
    check_switch(1344);
    check_switch(0);
}

#[test]
fn inadmissible_buffer_change_keeps_previous_graph_playing() {
    use float_plugin_sandbox::{SandboxGainChain, SandboxQuiescenceTestGate};
    std::env::var_os("FLOAT_PLUGIN_HOST").expect("build and select this worktree's test host");
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    struct Release<'a>(&'a SandboxQuiescenceTestGate);
    impl Drop for Release<'_> {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let _release = Release(&gate);
    SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(gate.path()));
    let (mut service, _project_dir) =
        service_with_plugin(0, "dev.floatdaw.sandbox-quiescence-test", false);
    SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
    // This existing gated tenant is prepared for 128-frame blocks. Exercise
    // the same shrinking-buffer admission boundary within its supported size.
    service.set_plugin_block_frames(128).unwrap();
    let transport = service.transport();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = vec![0.0; 256];
    callback(&mut rt, &mut output);
    transport.play();
    callback(&mut rt, &mut output);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !gate.entered() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(gate.entered(), "actual helper must own the blocked input");
    let before = service.activation_status();
    let result = service.set_plugin_block_frames(64);
    assert!(
        result.is_err(),
        "inadmissible candidate must be rejected, got {result:?}"
    );
    assert_eq!(
        format!("{:?}", result.unwrap_err()),
        "PluginBlockSizeNotAdmissible { frames: 64 }"
    );
    assert_eq!(
        service.activation_status(),
        before,
        "rejection must not publish a candidate"
    );
    gate.release();
    let start = transport.position();
    for _ in 0..16 {
        callback(&mut rt, &mut output);
    }
    assert!(transport.is_playing());
    assert!(transport.position() > start);
    assert!(
        !service.set_plugin_block_frames(128).unwrap(),
        "old block configuration remains committed"
    );
    let start = transport.position();
    for _ in 0..16 {
        callback(&mut rt, &mut output);
    }
    assert!(
        transport.position() > start,
        "switching back must keep advancing"
    );
    assert_eq!(service.activation_status().deferred_reason, None);
    drop(rt);
    service.shutdown().unwrap();
}

fn check_switch(latency: u32) {
    let (mut service, _project_dir) = service(latency);
    service.set_plugin_block_frames(256).unwrap();
    let transport = service.transport();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = vec![0.0; 256 * 2];
    callback(&mut rt, &mut output);
    transport.play();
    for _ in 0..16 {
        callback(&mut rt, &mut output);
    }
    assert!(transport.position() > 0);
    assert!(output.iter().any(|sample| sample.abs() > 0.1));

    for frames in [128, 512, 256] {
        // Backend reconfiguration is not a transport command: retain play state.
        assert!(service.set_plugin_block_frames(frames).unwrap());
        output.resize(frames * 2, 0.0);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            callback(&mut rt, &mut output);
            let status = service.activation_status();
            if status.callback_active_generation == Some(status.published_generation)
                || status.recreate_required
                || Instant::now() >= deadline
            {
                break;
            }
        }
        transport.play();
        let start = transport.position();
        for _ in 0..16 {
            callback(&mut rt, &mut output);
        }
        let status = service.activation_status();
        eprintln!(
            "latency={latency}, frames={frames}, position={start}->{}; activation={status:?}",
            transport.position()
        );
        assert!(transport.is_playing());
        assert!(
            transport.position() > start,
            "latency={latency}, frames={frames}, position={start}, activation={status:?}"
        );
        assert_eq!(
            status.callback_active_generation,
            Some(status.published_generation)
        );
        assert_eq!(status.deferred_reason, None);
        assert!(
            output.iter().any(|sample| sample.abs() > 0.1),
            "audio must resume too"
        );
    }
    drop(rt);
    service.shutdown().unwrap();
}
