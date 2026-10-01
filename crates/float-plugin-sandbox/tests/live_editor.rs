//! Opt-in macOS smoke test for real Kontakt AU/VST3 editor lifecycle and Dock policy.

#![cfg(target_os = "macos")]

use float_plugin_sandbox::{PluginHealth, SandboxGainChain};
use std::path::Path;
use std::time::Duration;

const KONTAKT_AU: &str = "aumu:NiK8:-NI-";
const KONTAKT_VST3: &str = "/Library/Audio/Plug-Ins/VST3/Kontakt 8.vst3";
const NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY: i32 = 1;

fn assert_dock_free_editor_lifecycle(chain: SandboxGainChain, backend: &str) {
    assert_eq!(chain.poll_health(), PluginHealth::Available, "{backend}");
    assert_eq!(
        chain.app_activation_policy().unwrap(),
        Some(NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY),
        "{backend}: helper policy after vendor initialization"
    );

    let (width, height) = chain.open_editor("Kontakt live editor test").unwrap();
    assert!(width > 0 && height > 0, "{backend}: invalid editor size");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        chain.app_activation_policy().unwrap(),
        Some(NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY),
        "{backend}: helper policy after opening the editor"
    );
    assert_eq!(
        chain.editor_status().unwrap(),
        Some((width, height)),
        "{backend}: editor content size drifted"
    );

    chain.close_editor().unwrap();
    assert_eq!(chain.editor_status().unwrap(), None, "{backend}");
    chain.shutdown_child();
    assert_eq!(
        chain.poll_health(),
        PluginHealth::IntentionallyClosed,
        "{backend}"
    );
}

#[test]
#[ignore = "requires macOS, Kontakt 8 AU/VST3 installed, and an interactive desktop session"]
fn live_kontakt_editors_stay_out_of_dock_and_close_cleanly() {
    let host = std::env::var_os("FLOAT_PLUGIN_HOST")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_float-plugin-host").into());
    let au = SandboxGainChain::spawn_au(&host, KONTAKT_AU)
        .expect("Kontakt 8 AU must instantiate for this live test");
    assert_dock_free_editor_lifecycle(au, "Kontakt 8 AU");

    let bundle = Path::new(KONTAKT_VST3);
    assert!(bundle.exists(), "missing Kontakt 8 VST3 bundle: {bundle:?}");
    let vst3 = SandboxGainChain::spawn_vst3(&host, bundle, None)
        .expect("Kontakt 8 VST3 must instantiate for this live test");
    assert_dock_free_editor_lifecycle(vst3, "Kontakt 8 VST3");
}
