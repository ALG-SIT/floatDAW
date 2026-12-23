//! An AU can acknowledge a late document restore but keep its startup sound.
//! Use a second wave of starts as a deterministic clock, not a wall-time race.
use super::{GraphCompiler, MAX_CONCURRENT_PLUGIN_STARTS, PlaybackMedia};
use float_core::{
    EffectInstance, InstanceId, MixerState, PluginBackendKind, PluginId, Project, ProjectId,
    ProjectMeta, TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use std::{fs, os::unix::fs::PermissionsExt};
use uuid::Uuid;

#[test]
fn offline_au_restores_the_instrument_before_starting_the_next_wave() {
    with_host(
        "offline_au_restores_the_instrument_before_starting_the_next_wave",
        |dir| {
            check_wave(dir, "aumu:inst:test", true);
            // A missing document precedes offline-mode negotiation. Don't add an
            // unsupported-mode warning or keep the processor when reading fails.
            let missing = project(dir, &["aumu:none:test"], TrackKind::Midi);
            let graph = GraphCompiler::new()
                .with_offline_rendering()
                .compile(&missing, &PlaybackMedia::new(), 1)
                .unwrap();
            assert_eq!(graph.warnings().len(), 1, "{:?}", graph.warnings());
            assert_eq!(graph.warnings()[0].code, "plugin_state_load_failed");
        },
    );
}

#[test]
fn playback_au_preload() {
    with_host("playback_au_preload", |dir| {
        check_wave(dir, "aumu:inst:test", false);
        check_wave(dir, "aufx:test:test", false);
        let invalid = project(dir, &["aumu:inst:test"], TrackKind::Audio);
        let result = GraphCompiler::with_project_dir(dir)
            .with_semantic_music_making_profile()
            .compile(&invalid, &PlaybackMedia::new(), 1);
        assert!(
            matches!(
                result,
                Err(super::GraphCompileError::UnsupportedProfile {
                    feature: "AU bus layout",
                    ..
                })
            ),
            "{:?}",
            result.err()
        );
        assert_eq!(
            events(dir),
            "",
            "Music must reject the layout before loading"
        );
        check_reuse_and_undo(dir);
    });
}

fn with_host(name: &str, scenario: impl FnOnce(&std::path::Path)) {
    if let Some(dir) = std::env::var_os("FLOAT_TEST_AU_PRELOAD_CHILD") {
        return scenario(std::path::Path::new(&dir));
    }
    // Host discovery uses the environment. Keep the override local to a subprocess.
    let dir = tempfile::tempdir().unwrap();
    let host = dir.path().join("instrument");
    fs::write(&host, r#"#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
    case "$1" in
        --au-id) id=$2 ;;
        --ipc-v2-handshake) ipc=$2 ;;
    esac
    shift 2
done
log=${0%/*}/events
if [ "$id" = aumu:last:test ]; then echo default >> "$log"; fi
offline=true
if [ "$id" = aumu:none:test ]; then offline=false; fi
printf 'ready {"latency":0,"parameters":[],"accepts_midi":true,"is_instrument":true,"offline_rendering_enabled":%s,"ipc_v2":%s}\n' "$offline" "$ipc"
while IFS=' ' read -r cmd path; do
    case "$cmd" in
        load)
            read -r voice < "$path"
            echo "$voice" >> "$log"
            if [ "$id" = aumu:last:test ]; then echo 'error refused'; continue; fi ;;
        quit) echo ok; exit 0 ;;
    esac
    echo ok
done
"#).unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("graph::au_preload_tests::{name}"),
            "--test-threads=1",
            "--nocapture",
        ])
        .env("FLOAT_TEST_AU_PRELOAD_CHILD", dir.path())
        .env("FLOAT_PLUGIN_HOST_PATH", &host)
        .env_remove("FLOAT_DISABLED_PLUGIN_BACKENDS")
        .status()
        .unwrap();
    assert!(result.success());
    assert!(dir.path().join("events").exists());
}

fn events(dir: &std::path::Path) -> String {
    let path = dir.join("events");
    let log = fs::read_to_string(&path).unwrap_or_default();
    fs::write(path, "").unwrap();
    log
}

fn check_wave(dir: &std::path::Path, id: &str, offline: bool) {
    let mut ids = vec![id; MAX_CONCURRENT_PLUGIN_STARTS];
    ids.push("aumu:last:test");
    let project = project(dir, &ids, TrackKind::Midi);
    let refused = project.tracks().last().unwrap().chain()[0].id();
    let mut compiler = GraphCompiler::with_project_dir(dir);
    if offline {
        compiler = compiler.with_offline_rendering();
    }
    let graph = compiler
        .compile(&project, &PlaybackMedia::new(), 1)
        .unwrap();
    assert_eq!(graph.warnings().len(), 1, "{:?}", graph.warnings());
    assert_eq!(graph.warnings()[0].code, "plugin_state_load_failed");
    assert_eq!(graph.warnings()[0].instance_id, refused);
    assert!(
        !graph
            .builtin_processor_pool(&project)
            .foreign
            .contains_key(&refused)
    );
    let log = events(dir);
    assert_eq!(
        log.lines().filter(|s| *s == "celli").count(),
        MAX_CONCURRENT_PLUGIN_STARTS
    );
    assert_eq!(log.lines().filter(|s| *s == "refused").count(), 1);
    // Only MusicDevices load before the next wave. AU effects keep the old order.
    let first = if id.starts_with("aumu:") {
        "celli"
    } else {
        "default"
    };
    assert_eq!(log.lines().next(), Some(first), "{log}");
}

fn check_reuse_and_undo(dir: &std::path::Path) {
    use float_core::{
        Batch, Command, CommandBus, CommandPolicy, LoadPluginPreset, PermissionLevel,
    };
    let mut bus = CommandBus::new(project(dir, &["aumu:inst:test"], TrackKind::Midi));
    let compiler = GraphCompiler::with_project_dir(dir);
    let media = PlaybackMedia::new();
    let instance = bus.project().tracks()[0].chain()[0].id();
    let first = compiler.compile(bus.project(), &media, 1).unwrap();
    let pool = first.builtin_processor_pool(bus.project());
    let reused = compiler
        .compile_reusing(bus.project(), &media, 2, &pool)
        .unwrap();
    assert!(reused.shares_sandbox_chain(instance, &pool.foreign[&instance].processor));
    assert_eq!(events(dir), "celli\n");
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
    bus.apply_batch(
        Batch::new(
            "change",
            vec![Command::LoadPluginPreset(LoadPluginPreset {
                instance,
                preset_ref: float_persist::store_plugin_state(dir, b"violas\n")
                    .unwrap()
                    .hash,
                clear_parameter_overrides: true,
            })],
        ),
        crate::service_user_context(2, policy.clone()),
    )
    .unwrap();
    let changed = compiler
        .compile_reusing(bus.project(), &media, 3, &pool)
        .unwrap();
    assert_eq!(events(dir), "violas\n");
    let changed_pool = changed.builtin_processor_pool(bus.project());
    bus.undo(&policy, false).unwrap();
    let undone = compiler
        .compile_reusing(bus.project(), &media, 4, &changed_pool)
        .unwrap();
    assert!(undone.warnings().is_empty());
    assert_eq!(events(dir), "celli\n");
}

fn project(dir: &std::path::Path, ids: &[&str], kind: TrackKind) -> Project {
    let mut tracks = Vec::new();
    for (i, &id) in ids.iter().enumerate() {
        let last = id == "aumu:last:test";
        let instrument = EffectInstance::new(
            InstanceId::from_uuid(Uuid::new_v4()),
            PluginId {
                backend: PluginBackendKind::Au,
                id: id.into(),
            },
            format!("slot-{i}"),
            0,
        );
        let mut encoded = serde_json::to_value(instrument).unwrap();
        let state = if last { "refused\n" } else { "celli\n" };
        encoded["state_ref"] =
            serde_json::to_value(float_persist::store_plugin_state(dir, state.as_bytes()).unwrap())
                .unwrap();
        tracks.push(Track::from_parts(
            TrackId::from_uuid(Uuid::new_v4()),
            kind,
            id,
            Vec::new(),
            vec![serde_json::from_value(encoded).unwrap()],
            Vec::new(),
            TrackMixState::default(),
        ));
    }
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(Uuid::new_v4()),
        48000,
        TempoMap::constant(48000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(meta, tracks, MixerState::default(), Vec::new()).unwrap()
}
