//! Opt-in headless real-plug-in coverage for the UI-thread connection policy.

use std::path::PathBuf;
use std::time::Duration;

use float_plugin_sandbox::{
    PluginHealth, PluginStateRestoreOutcome, SandboxGainChain, SandboxNoteEvent,
};

fn stop_and_record(chain: &SandboxGainChain, bundle_env: &str) {
    // The installed NI bundles exceed the existing 500ms graceful-exit budget
    // on BOTH the original direct connection and the proxy. Keep that bound
    // and report forced cleanup separately from processing/state compatibility.
    let graceful = chain.shutdown_child_with_status();
    eprintln!("{bundle_env} teardown graceful={graceful} (existing 500ms budget)");
    assert_eq!(chain.poll_health(), PluginHealth::IntentionallyClosed);
}

// These opt-in fixtures were recorded as Windows COM GUID bytes. The scanner
// publishes native TUID bytes; only the fixture constants need platform conversion.
fn fixture_class_id(windows_id: &str) -> String {
    if cfg!(windows) {
        return windows_id.to_owned();
    }
    [
        6..8,
        4..6,
        2..4,
        0..2,
        10..12,
        8..10,
        14..16,
        12..14,
        16..32,
    ]
    .iter()
    .map(|range| &windows_id[range.clone()])
    .collect()
}

fn verify(bundle_env: &str, class_id: &str, instrument: bool) {
    let Some(bundle) = std::env::var_os(bundle_env).map(PathBuf::from) else {
        eprintln!("skipping real VST3 connection compatibility: {bundle_env} is unset");
        return;
    };
    assert!(bundle.exists(), "missing configured bundle: {bundle_env}");
    let host = std::env::var_os("FLOAT_PLUGIN_HOST")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_float-plugin-host")));
    // Explicit child path avoids environment mutation or sibling-worktree hosts.
    let class_id = fixture_class_id(class_id);
    let mut chain = SandboxGainChain::spawn_vst3(&host, &bundle, Some(&class_id)).unwrap();
    assert_eq!(chain.poll_health(), PluginHealth::Available);
    assert_eq!(chain.is_instrument(), instrument);
    assert!(!chain.plugin_parameters().is_empty());

    let input: Vec<f32> = (0..256)
        .map(|index| {
            if instrument {
                0.0
            } else {
                ((index / 2) as f32 * 0.071).sin() * 0.2
            }
        })
        .collect();
    let mut output = [0.0; 256];
    for phase in ["fresh", "restored", "recreated"] {
        if instrument {
            assert!(chain.push_note_event(SandboxNoteEvent {
                channel: 0,
                sample_offset: 0,
                key: 60,
                velocity: 100,
                note_on: true,
            }));
        }
        let mut ready_blocks = 0;
        let mut peak = 0.0_f32;
        let mut sum_squares = 0.0_f64;
        let before_underruns = chain.underrun_count();
        for _ in 0..64 {
            if chain.process_interleaved_block_rt(&input, &mut output) {
                ready_blocks += 1;
                assert!(output.iter().all(|sample| sample.is_finite()));
                for sample in output {
                    peak = peak.max(sample.abs());
                    sum_squares += f64::from(sample).powi(2);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
            assert_eq!(chain.poll_health(), PluginHealth::Available);
        }
        assert!(ready_blocks > 0, "child never published processed audio");
        if !instrument {
            assert!(peak > 0.0, "effect produced silent processed audio");
        }
        let state = chain.save_state().expect("state capture failed");
        assert!(!state.is_empty());
        let restored = chain.load_state_detailed(&state).expect("restore failed");
        assert_eq!(restored, PluginStateRestoreOutcome::Complete);
        let recaptured = chain.save_state().expect("recapture failed");
        assert!(!recaptured.is_empty());
        eprintln!(
            "{bundle_env} phase={phase} blocks={ready_blocks}/64 peak={peak:.8} rms={:.8} underruns={} parameters={} state_bytes={} recaptured_bytes={} state_equal={} restore={restored:?}",
            (sum_squares / f64::from(ready_blocks * 256)).sqrt(),
            chain.underrun_count() - before_underruns,
            chain.plugin_parameters().len(),
            state.len(),
            recaptured.len(),
            state == recaptured,
        );
        if phase == "restored" {
            // Restart the actual child, then restore the captured state in the
            // new component/controller pair as a project reopen would do.
            stop_and_record(&chain, bundle_env);
            chain = SandboxGainChain::spawn_vst3(&host, &bundle, Some(&class_id)).unwrap();
            assert_eq!(
                chain.load_state_detailed(&state).unwrap(),
                PluginStateRestoreOutcome::Complete
            );
        }
    }
    stop_and_record(&chain, bundle_env);
}

#[test]
fn yamaha_compressor_processes_and_roundtrips_with_connection_proxy() {
    verify(
        "FLOAT_VST3_REAL_YAMAHA_BUNDLE",
        "3FC4411CCE358446A29DE9723A1A70E6",
        false,
    );
}

#[test]
fn ozone10_processes_and_roundtrips_with_connection_proxy() {
    verify(
        "FLOAT_VST3_REAL_OZONE_BUNDLE",
        "5A5453564F6E4F5A7A6F6E652050726F",
        false,
    );
}

#[test]
fn kontakt8_stays_healthy_and_roundtrips_with_connection_proxy() {
    verify(
        "FLOAT_VST3_REAL_KONTAKT_BUNDLE",
        "4E5453564B696B386F6E74616B742038",
        true,
    );
}

#[test]
fn massive_x_stays_healthy_and_roundtrips_with_connection_proxy() {
    verify(
        "FLOAT_VST3_REAL_MASSIVE_BUNDLE",
        "4E54535624696D486173736976652078",
        true,
    );
}
