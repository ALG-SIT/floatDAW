//! Optional real plug-in regression for a tempo-synchronized VST3 parameter.

use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use float_plugin_sandbox::{PluginHealth, SandboxGainChain, SandboxParameterEvent};

const BUNDLE_ENV: &str = "FLOAT_VST3_SYNC_REGRESSION_BUNDLE";
const MODE_ENV: &str = "FLOAT_VST3_SYNC_REGRESSION_MODE";

#[test]
fn sync_parameter_recovers_and_keeps_state_saveable() {
    let Some(bundle) = std::env::var_os(BUNDLE_ENV).map(PathBuf::from) else {
        eprintln!("skipping real VST3 Sync regression: {BUNDLE_ENV} is unset");
        return;
    };
    assert!(
        bundle.exists(),
        "{BUNDLE_ENV} points to a missing VST3 bundle: {}",
        bundle.display()
    );
    // SAFETY: this test process creates one sandbox child and sets its executable
    // before any child is started.
    unsafe {
        std::env::set_var("FLOAT_PLUGIN_HOST", env!("CARGO_BIN_EXE_float-plugin-host"));
    }

    let chain = SandboxGainChain::new_vst3(&bundle, None).unwrap();
    let started = Instant::now();
    let initial_health = chain.poll_health();
    eprintln!("Raum Sync regression initial child health: {initial_health:?}");
    assert_eq!(initial_health, PluginHealth::Available);
    let sync = chain
        .plugin_parameters()
        .iter()
        .find(|parameter| parameter.name == "Sync")
        .expect("configured VST3 bundle does not expose a Sync parameter");
    assert_eq!(
        sync.id, 0,
        "regression expects the installed Raum Sync parameter"
    );
    let mode = std::env::var(MODE_ENV).unwrap_or_else(|_| "sync".to_owned());
    match mode.as_str() {
        "sync" => {
            eprintln!("Raum Sync regression mode: set Sync=1.0");
            assert!(chain.push_parameter_event(SandboxParameterEvent {
                sample_offset: 0,
                parameter_id: sync.id,
                value: 1.0,
            }));
        }
        "unchanged" => eprintln!("Raum Sync regression mode: leave Sync at its default"),
        other => panic!("unsupported {MODE_ENV} mode: {other}"),
    }

    let mut input = [0.0_f32; 512];
    let mut output = [0.0_f32; 512];
    for frame in 0..input.len() / 2 {
        let sample = ((frame as f32) * 0.07).sin() * 0.2;
        input[frame * 2] = sample;
        input[frame * 2 + 1] = sample;
    }
    let mut first_unhealthy_at = None;
    for _ in 0..20 {
        let _ = chain.process_interleaved_block_rt(&input, &mut output);
        assert!(output.iter().all(|sample| sample.is_finite()));
        let health = chain.poll_health();
        if health != PluginHealth::Available && first_unhealthy_at.is_none() {
            first_unhealthy_at = Some(started.elapsed());
            eprintln!(
                "Raum Sync regression child health changed to {health:?} at +{:?}",
                started.elapsed()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let health_after_processing = chain.poll_health();
    // Attempt capture even if processing marked the child unhealthy so the
    // regression records both failure surfaces (runtime and save protocol).
    let state_result = chain.save_state();
    assert_eq!(
        health_after_processing,
        PluginHealth::Available,
        "VST3 child became unhealthy after Sync processing"
    );
    let peak = output
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    eprintln!(
        "Raum Sync regression completed mode={mode}, first_unhealthy_at={first_unhealthy_at:?}, final_health={health_after_processing:?}, output_peak={peak}"
    );
    assert!(peak > 0.0, "VST3 child produced silent audio");
    let state = state_result.expect("live VST3 state capture failed");
    assert!(!state.is_empty(), "VST3 returned an empty state blob");
    let _ = chain
        .load_state_detailed(&state)
        .expect("VST3 processor state restore failed");
    assert_eq!(chain.poll_health(), PluginHealth::Available);
}
