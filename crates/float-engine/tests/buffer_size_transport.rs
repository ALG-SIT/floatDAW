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
    service_with_children(latency, plugin_id, music, 1)
}

fn service_with_children(
    latency: u32,
    plugin_id: &str,
    music: bool,
    children: usize,
) -> (EngineService, tempfile::TempDir) {
    let master_id = TrackId::from_uuid(Uuid::from_u128(1));
    let master = Track::from_parts(
        master_id,
        TrackKind::Master,
        "Master",
        vec![],
        (0..children)
            .map(|index| {
                EffectInstance::new(
                    InstanceId::from_uuid(Uuid::from_u128(2 + index as u128 * 16)),
                    PluginId {
                        backend: PluginBackendKind::Vst3,
                        id: plugin_id.into(),
                    },
                    "latency-fixture",
                    if index == 0 { latency } else { 0 },
                )
            })
            .collect(),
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

fn require_same_worktree_host() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let target = root.join("target").canonicalize().unwrap();
    let executable = std::env::current_exe().unwrap().canonicalize().unwrap();
    let profile = executable.parent().unwrap().parent().unwrap();
    assert_eq!(profile.parent().unwrap(), target);
    let expected = profile
        .join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX))
        .canonicalize()
        .unwrap();
    let host =
        std::env::var_os("FLOAT_PLUGIN_HOST").expect("build and select this worktree's test host");
    assert_eq!(
        std::path::PathBuf::from(host).canonicalize().unwrap(),
        expected
    );
    // Discovery gives this optional override priority over FLOAT_PLUGIN_HOST.
    if let Some(path) = std::env::var_os("FLOAT_PLUGIN_HOST_PATH") {
        assert_eq!(
            std::path::PathBuf::from(path).canonicalize().unwrap(),
            expected
        );
    }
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
    require_same_worktree_host();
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

#[cfg(unix)]
struct PausedChildren(Vec<String>);

#[cfg(unix)]
impl PausedChildren {
    fn new(expected: usize) -> Self {
        let host = std::env::var("FLOAT_PLUGIN_HOST").unwrap();
        let processes = std::process::Command::new("ps")
            .args(["-axo", "pid=,ppid=,args="])
            .output()
            .unwrap();
        assert!(processes.status.success());
        let pids = String::from_utf8(processes.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let pid = fields.next()?;
                let parent = fields.next()?.parse::<u32>().ok()?;
                (parent == std::process::id() && fields.next()? == host).then(|| pid.to_owned())
            })
            .collect::<Vec<_>>();
        assert_eq!(pids.len(), expected, "must use real same-worktree children");
        eprintln!("native children={pids:?}, host={host}");
        let paused = Self(pids);
        assert!(
            std::process::Command::new("kill")
                .arg("-STOP")
                .args(&paused.0)
                .status()
                .unwrap()
                .success()
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let states = std::process::Command::new("ps")
                .args(["-o", "state=", "-p", &paused.0.join(",")])
                .output()
                .unwrap();
            let states = String::from_utf8(states.stdout).unwrap();
            if states.lines().count() == expected
                && states.lines().all(|state| state.trim().starts_with('T'))
            {
                return paused;
            }
            assert!(Instant::now() < deadline, "owned children did not stop");
            std::thread::yield_now();
        }
    }
}

#[cfg(unix)]
impl Drop for PausedChildren {
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill")
            .arg("-CONT")
            .args(&self.0)
            .status();
    }
}

fn check_switch(latency: u32) {
    check_switches(latency, &[128, 512, 1024, 256]);
}

#[test]
fn growing_buffer_during_playback_is_accepted() {
    check_switches(1344, &[512, 256]);
}

fn check_switches(latency: u32, switches: &[usize]) {
    check_switches_with_children(latency, switches, 1);
}

#[test]
fn several_children_accept_buffer_switches_during_playback() {
    check_switches_with_children(1344, &[128, 512, 1024, 256], 3);
}

fn check_switches_with_children(latency: u32, switches: &[usize], children: usize) {
    // Each case owns its complete process tree, independently of parallel tests.
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "native_buffer_switch_case",
            "--nocapture",
        ])
        .env(
            "FLOAT_BUFFER_SWITCH_CASE",
            format!(
                "{latency}:{children}:{}",
                switches
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        )
        .output()
        .unwrap();
    eprintln!("{}", String::from_utf8_lossy(&result.stdout));
    eprintln!("{}", String::from_utf8_lossy(&result.stderr));
    assert!(result.status.success(), "native buffer switch case failed");
}

#[test]
#[ignore = "subprocess case; selected by the public-path regression tests"]
fn native_buffer_switch_case() {
    let case = std::env::var("FLOAT_BUFFER_SWITCH_CASE").unwrap();
    let mut parts = case.split(':');
    let latency = parts.next().unwrap().parse::<u32>().unwrap();
    let children = parts.next().unwrap().parse::<usize>().unwrap();
    let switches = parts
        .next()
        .unwrap()
        .split(',')
        .map(|value| value.parse::<usize>().unwrap())
        .collect::<Vec<_>>();
    require_same_worktree_host();
    let (mut service, _project_dir) = if children == 1 {
        service(latency)
    } else {
        service_with_children(latency, "dev.floatdaw.sandbox-gain-test", true, children)
    };
    service.set_plugin_block_frames(256).unwrap();
    let transport = service.transport();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = vec![0.0; 256 * 2];
    for _ in 0..16 {
        callback(&mut rt, &mut output);
    }
    transport.play();
    for _ in 0..16 {
        callback(&mut rt, &mut output);
    }
    assert!(transport.position() > 0);
    assert!(output.iter().any(|sample| sample.abs() > 0.1));

    // A paced backend may catch up two adjacent callbacks after a scheduling
    // delay. The helper must drain both publications, not strand the older
    // READY slot by jumping straight to the newest input_sequence.
    #[cfg(unix)]
    {
        let paused = PausedChildren::new(children);
        rt.process(&mut output);
        rt.process(&mut output);
        drop(paused);
    }
    for _ in 0..16 {
        callback(&mut rt, &mut output);
    }

    for &frames in &switches {
        // Backend reconfiguration is not a transport command: retain play state.
        assert!(service.set_plugin_block_frames(frames).unwrap());
        assert!(
            !service.set_plugin_block_frames(frames).unwrap(),
            "requested processing quantum must be committed"
        );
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
        let start = transport.position();
        for _ in 0..16 {
            callback(&mut rt, &mut output);
        }
        assert_eq!(transport.position() - start, (frames * 16) as u64);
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
