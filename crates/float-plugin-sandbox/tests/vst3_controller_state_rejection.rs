//! Optional real VST3 regression for controller state rejection.

use std::path::Path;
use std::time::Duration;

use float_plugin_sandbox::{PluginHealth, PluginStateRestoreOutcome, SandboxGainChain};

const BUNDLE_ENV: &str = "FLOAT_VST3_CONTROLLER_REJECTION_BUNDLE";

#[test]
fn processor_state_survives_controller_state_rejection() {
    let Some(bundle) = std::env::var_os(BUNDLE_ENV).map(std::path::PathBuf::from) else {
        eprintln!("skipping real VST3 controller rejection test: {BUNDLE_ENV} is unset");
        return;
    };
    assert!(
        bundle.exists(),
        "{BUNDLE_ENV} points to a missing VST3 bundle: {}",
        bundle.display()
    );
    // SAFETY: this is a single-test child process; the host path is installed
    // before any sandbox child is spawned.
    unsafe {
        std::env::set_var("FLOAT_PLUGIN_HOST", env!("CARGO_BIN_EXE_float-plugin-host"));
    }

    let chain = SandboxGainChain::new_vst3(Path::new(&bundle), None).unwrap();
    assert_eq!(chain.poll_health(), PluginHealth::Available);
    let state = chain.save_state().unwrap();
    let outcome = chain.load_state_detailed(&state).unwrap();
    assert_eq!(
        outcome,
        PluginStateRestoreOutcome::ControllerStateRejected,
        "the configured bundle must exercise controller state rejection"
    );
    assert_eq!(chain.poll_health(), PluginHealth::Available);

    let input: Vec<f32> = (0..512)
        .map(|index| ((index as f32) * 0.071).sin() * 0.2)
        .collect();
    let mut output = vec![0.0_f32; input.len()];
    let mut audible = false;
    for _ in 0..16 {
        let _ = chain.process_interleaved_block_rt(&input, &mut output);
        std::thread::sleep(Duration::from_millis(10));
        audible |= output.iter().any(|sample| *sample != 0.0);
    }
    assert!(output.iter().all(|sample| sample.is_finite()));
    assert!(
        audible,
        "processor state restore left the VST3 output silent"
    );
}
