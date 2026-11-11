//! A sandbox child that refuses to start is not spawned again by every later compile.
//!
//! Found in a real session: a project with 14 VST3 effects whose host could not
//! load them spawned 14 short-lived `float-plugin-host` processes on every solo,
//! mute and effect-enable edit, because each edit recompiles the whole graph.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime};

use float_core::{
    EffectInstance, InstanceId, MixerState, PluginBackendKind, PluginId, Project, ProjectId,
    ProjectMeta, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{DisabledPluginBackends, GraphCompiler, PlaybackMedia};
use uuid::Uuid;

const SAMPLE_RATE: u32 = 48_000;

fn project(bundle: &Path, instances: &[InstanceId]) -> Project {
    let chain = instances
        .iter()
        .enumerate()
        .map(|(slot, instance)| {
            EffectInstance::new(
                *instance,
                PluginId {
                    backend: PluginBackendKind::Vst3,
                    id: bundle.to_str().unwrap().to_owned(),
                },
                format!("slot-{slot}"),
                0,
            )
        })
        .collect();
    let track = Track::from_parts(
        TrackId::from_uuid(Uuid::from_u128(1)),
        TrackKind::Audio,
        "refused",
        Vec::new(),
        chain,
        Vec::new(),
        TrackMixState::default(),
    );
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(Uuid::from_u128(2)),
        SAMPLE_RATE,
        float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(meta, vec![track], MixerState::default(), Vec::new()).unwrap()
}

fn starts(log: &Path) -> usize {
    std::fs::read_to_string(log)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

fn refused(compiler: &GraphCompiler, project: &Project, generation: u64) -> Vec<InstanceId> {
    let graph = compiler
        .compile(project, &PlaybackMedia::new(), generation)
        .unwrap();
    let mut refused = graph
        .warnings()
        .iter()
        .filter(|warning| warning.code == "plugin_instantiate_failed")
        .map(|warning| warning.instance_id)
        .collect::<Vec<_>>();
    refused.sort_unstable_by_key(|instance| instance.as_uuid());
    refused
}

#[test]
fn a_refused_plugin_start_is_only_retried_on_request_or_when_its_bundle_changes() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("starts.log");
    // Stands in for a host that cannot load the plug-in: it records the start
    // and exits before reporting readiness.
    let host = dir.path().join("refusing-host");
    std::fs::write(
        &host,
        format!("#!/bin/sh\necho start >> '{}'\nexit 1\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&host, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Host discovery reads the process environment, which a test must not
    // mutate in place, so the scenario runs in a child copy of this test.
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "refused_start_scenario",
            "--ignored",
            "--nocapture",
        ])
        .env("FLOAT_PLUGIN_HOST_PATH", &host)
        .env(SCENARIO_DIR, dir.path())
        .status()
        .unwrap();
    assert!(status.success(), "scenario failed, see its output above");
    assert!(starts(&log) > 0, "the scenario never reached the fake host");
}

const SCENARIO_DIR: &str = "FLOAT_TEST_REFUSED_START_DIR";

#[test]
#[ignore = "run by a_refused_plugin_start_is_only_retried_on_request_or_when_its_bundle_changes"]
fn refused_start_scenario() {
    let dir = std::path::PathBuf::from(std::env::var_os(SCENARIO_DIR).expect("run by its parent"));
    let dir = dir.as_path();
    let log = dir.join("starts.log");

    // Any existing path resolves as a VST3 bundle path.
    let bundle = dir.join("Refused.vst3");
    std::fs::write(&bundle, b"not a plug-in").unwrap();
    let first = InstanceId::from_uuid(Uuid::from_u128(10));
    let second = InstanceId::from_uuid(Uuid::from_u128(11));
    let project = project(&bundle, &[first, second]);
    let compiler = GraphCompiler::new().with_disabled_backends(DisabledPluginBackends::NONE);

    assert_eq!(refused(&compiler, &project, 1), [first, second]);
    assert_eq!(starts(&log), 2, "each instance is started once");

    // Later compiles, including through a clone as proposals use, still report
    // the plug-ins as failed but start no process.
    assert_eq!(refused(&compiler, &project, 2), [first, second]);
    assert_eq!(refused(&compiler.clone(), &project, 3), [first, second]);
    assert_eq!(starts(&log), 2, "a recompile must not start refused hosts");

    // Retrying one instance starts only that one.
    compiler.retry_foreign_starts(Some(&[second]));
    assert_eq!(refused(&compiler, &project, 4), [first, second]);
    assert_eq!(starts(&log), 3);

    // Retrying everything starts both.
    compiler.retry_foreign_starts(None);
    assert_eq!(refused(&compiler, &project, 5), [first, second]);
    assert_eq!(starts(&log), 5);
    assert_eq!(refused(&compiler, &project, 6), [first, second]);
    assert_eq!(starts(&log), 5);

    // A replaced bundle is a different plug-in build and is tried again.
    std::fs::File::options()
        .write(true)
        .open(&bundle)
        .unwrap()
        .set_modified(SystemTime::now() + Duration::from_secs(60))
        .unwrap();
    assert_eq!(refused(&compiler, &project, 7), [first, second]);
    assert_eq!(starts(&log), 7);
}

#[test]
fn only_a_child_that_exited_on_its_own_counts_as_refused() {
    use float_plugin_sandbox::SandboxError;
    // Load-dependent failures must stay retryable on the next compile.
    assert!(
        !SandboxError::SharedMemory("sandbox startup timed out".to_owned()).is_child_startup_exit()
    );
    assert!(!SandboxError::Unhealthy.is_child_startup_exit());
}
