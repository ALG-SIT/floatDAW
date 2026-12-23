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
    if std::env::var_os("FLOAT_TEST_AU_PRELOAD_CHILD").is_some() {
        return offline_au_scenario();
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
printf 'ready {"latency":0,"parameters":[],"accepts_midi":true,"is_instrument":true,"offline_rendering_enabled":true,"ipc_v2":%s}\n' "$ipc"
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
            "graph::au_preload_tests::offline_au_restores_the_instrument_before_starting_the_next_wave",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("FLOAT_TEST_AU_PRELOAD_CHILD", "1")
        .env("FLOAT_PLUGIN_HOST_PATH", &host)
        .env_remove("FLOAT_DISABLED_PLUGIN_BACKENDS")
        .status()
        .unwrap();
    assert!(result.success());
    let events = fs::read_to_string(dir.path().join("events")).unwrap();
    assert_eq!(
        events.lines().filter(|s| *s == "celli").count(),
        MAX_CONCURRENT_PLUGIN_STARTS
    );
    assert_eq!(events.lines().filter(|s| *s == "refused").count(), 1);
    // Even a good host protocol reply isn't enough if every restore was
    // deferred until the last child started (the sampler chose its default).
    assert_eq!(events.lines().next(), Some("celli"), "{events}");
}

fn offline_au_scenario() {
    let dir = tempfile::tempdir().unwrap();
    let mut tracks = Vec::new();
    for i in 0..=MAX_CONCURRENT_PLUGIN_STARTS {
        let last = i == MAX_CONCURRENT_PLUGIN_STARTS;
        let id = if last {
            "aumu:last:test"
        } else {
            "aumu:inst:test"
        };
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
        encoded["state_ref"] = serde_json::to_value(
            float_persist::store_plugin_state(dir.path(), state.as_bytes()).unwrap(),
        )
        .unwrap();
        tracks.push(Track::from_parts(
            TrackId::from_uuid(Uuid::new_v4()),
            TrackKind::Midi,
            id,
            Vec::new(),
            vec![serde_json::from_value(encoded).unwrap()],
            Vec::new(),
            TrackMixState::default(),
        ));
    }
    let refused = tracks.last().unwrap().chain()[0].id();
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(Uuid::new_v4()),
        48000,
        TempoMap::constant(48000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(meta, tracks, MixerState::default(), Vec::new()).unwrap();
    let graph = GraphCompiler::with_project_dir(dir.path())
        .with_offline_rendering()
        .compile(&project, &PlaybackMedia::new(), 1)
        .unwrap();
    let failures: Vec<_> = graph
        .warnings()
        .iter()
        .filter(|w| w.code == "plugin_state_load_failed")
        .map(|w| w.instance_id)
        .collect();
    assert_eq!(failures, [refused], "{:?}", graph.warnings());
    assert_eq!(graph.warnings().len(), 1, "{:?}", graph.warnings());
}
