//! Opt-in macOS smoke test for real Kontakt AU/VST3 editor lifecycle and Dock policy.

#![cfg(target_os = "macos")]

use float_plugin_sandbox::{EditorBar, PluginHealth, SandboxGainChain};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const KONTAKT_AU: &str = "aumu:NiK8:-NI-";
const KONTAKT_VST3: &str = "/Library/Audio/Plug-Ins/VST3/Kontakt 8.vst3";
const VITAL_VST3: &str = "/Library/Audio/Plug-Ins/VST3/Vital.vst3";
const NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY: i32 = 1;

#[derive(Clone, Copy)]
struct ProcessMetrics {
    pid: u32,
    cpu_seconds: f64,
    rss_kib: u64,
}

fn process_cpu_seconds(raw: &str) -> Option<f64> {
    let fields = raw.split(':').collect::<Vec<_>>();
    let mut total = 0.0;
    for (index, field) in fields.iter().rev().enumerate() {
        let value = field.parse::<f64>().ok()?;
        total += value * 60_f64.powi(index as i32);
    }
    Some(total)
}

fn vital_helper_metrics(test_pid: u32) -> ProcessMetrics {
    let output = Command::new("ps")
        .args(["-axo", "pid=,ppid=,rss=,time=,command="])
        .output()
        .expect("ps should report the live helper process");
    assert!(output.status.success(), "ps failed while measuring helper");
    let stdout = String::from_utf8(output.stdout).expect("ps output should be UTF-8");
    for line in stdout.lines() {
        let columns = line.split_whitespace().collect::<Vec<_>>();
        if columns.len() < 5
            || columns[1].parse::<u32>().ok() != Some(test_pid)
            || !columns[4..].join(" ").contains("--vst3-bundle")
            || !columns[4..].join(" ").contains("Vital.vst3")
        {
            continue;
        }
        return ProcessMetrics {
            pid: columns[0].parse().expect("ps PID should be numeric"),
            rss_kib: columns[2].parse().expect("ps RSS should be numeric"),
            cpu_seconds: process_cpu_seconds(columns[3]).expect("ps TIME should be valid"),
        };
    }
    panic!("could not find Vital helper child of test process {test_pid}");
}

fn measure_helper_idle_phase(name: &str, test_pid: u32) {
    let before = vital_helper_metrics(test_pid);
    std::thread::sleep(Duration::from_secs(10));
    let after = vital_helper_metrics(test_pid);
    assert_eq!(
        before.pid, after.pid,
        "helper changed during {name} measurement"
    );
    eprintln!(
        "Vital helper resource phase={name} wall_s=10 cpu_s={:.2} rss_kib={}",
        (after.cpu_seconds - before.cpu_seconds).max(0.0),
        after.rss_kib,
    );
}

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

#[test]
#[ignore = "requires macOS, Vital VST3 installed, and an interactive desktop session"]
fn live_vital_integrated_bar_reopens_on_the_same_processor() {
    let host = Path::new(env!("CARGO_BIN_EXE_float-plugin-host"));
    let chain = SandboxGainChain::spawn_vst3(host, Path::new(VITAL_VST3), None).unwrap();
    assert_integrated_bar_reopens(chain, "Vital");
}

#[test]
#[ignore = "macOS・Kontakt 8 AU・対話可能なデスクトップが必要"]
fn live_kontakt_au_integrated_bar_reopens_on_the_same_processor() {
    let host = Path::new(env!("CARGO_BIN_EXE_float-plugin-host"));
    let chain = SandboxGainChain::spawn_au(host, KONTAKT_AU).unwrap();
    assert_integrated_bar_reopens(chain, "Kontakt 8");
}

fn assert_integrated_bar_reopens(chain: SandboxGainChain, title: &str) {
    let owner = chain.editor_process().unwrap();
    for dark in [true, false] {
        let mut bar = EditorBar {
            ticket: uuid::Uuid::new_v4(),
            enabled: true,
            japanese: true,
            dark: Some(dark),
            ..Default::default()
        };
        // バーとメニュー両方の初期化、純正ビューの取り付けが済んでから表示する。
        let (width, height) = chain.open_editor_with_bar(title, &bar).unwrap();
        assert!(width > 0 && height > 0);
        chain.focus_editor().unwrap();
        assert_eq!(chain.editor_process().as_ref(), Some(&owner));
        assert_eq!(chain.editor_status().unwrap(), Some((width, height)));
        assert!(chain.editor_bar_request().unwrap().is_none());
        bar.ticket = uuid::Uuid::new_v4();
        bar.enabled = false;
        chain.update_editor_bar(&bar).unwrap();
        // Status and resize use the view, not (view + 80). A round trip must
        // not make the window taller on every call or after re-opening.
        chain.resize_editor(width, height).unwrap();
        assert_eq!(chain.editor_status().unwrap(), Some((width, height)));
        if float_plugin_sandbox::editor_computer_use_supported() {
            let (_, w, h) = chain.editor_snapshot().unwrap();
            let ratio = f64::from(width) / f64::from(height);
            assert!((f64::from(w) / f64::from(h) - ratio).abs() < 0.01);
        }
        chain.close_editor().unwrap();
        assert_eq!(chain.editor_status().unwrap(), None);
        assert!(chain.update_editor_bar(&bar).is_err());
        assert_eq!(chain.poll_health(), PluginHealth::Available);
    }
    chain.shutdown_child();
}

#[test]
#[ignore = "requires macOS, Vital VST3 installed, and an interactive desktop session"]
fn live_vital_editor_survives_rapid_open_close_cycles() {
    let host: std::path::PathBuf = env!("CARGO_BIN_EXE_float-plugin-host").into();
    let bundle = Path::new(VITAL_VST3);
    assert!(bundle.exists(), "missing Vital VST3 bundle: {bundle:?}");
    let chain = SandboxGainChain::spawn_vst3(&host, bundle, None)
        .expect("Vital VST3 must instantiate for this live test");

    assert_eq!(chain.poll_health(), PluginHealth::Available);
    for cycle in 1..=30 {
        let (width, height) = chain
            .open_editor("Vital rapid open/close lifecycle test")
            .unwrap_or_else(|error| panic!("cycle {cycle}: editor open failed: {error}"));
        assert!(
            width > 0 && height > 0,
            "cycle {cycle}: invalid editor size"
        );

        let close_started = Instant::now();
        chain
            .close_editor()
            .unwrap_or_else(|error| panic!("cycle {cycle}: editor close failed: {error}"));
        eprintln!(
            "Vital editor cycle {cycle}/30 close_ms={}",
            close_started.elapsed().as_millis()
        );

        assert_eq!(
            chain.editor_status().unwrap(),
            None,
            "cycle {cycle}: editor should be closed"
        );
        assert_eq!(
            chain.poll_health(),
            PluginHealth::Available,
            "cycle {cycle}: helper must remain healthy"
        );
    }

    chain.shutdown_child();
    assert_eq!(chain.poll_health(), PluginHealth::IntentionallyClosed);
}

#[test]
#[ignore = "requires macOS, Vital VST3 installed, and an interactive desktop session"]
fn live_vital_editor_can_close_and_shutdown_immediately() {
    let host: std::path::PathBuf = env!("CARGO_BIN_EXE_float-plugin-host").into();
    let bundle = Path::new(VITAL_VST3);
    assert!(bundle.exists(), "missing Vital VST3 bundle: {bundle:?}");

    for child in 1..=3 {
        let chain = SandboxGainChain::spawn_vst3(&host, bundle, None)
            .unwrap_or_else(|error| panic!("child {child}: Vital failed to instantiate: {error}"));
        chain
            .open_editor("Vital immediate shutdown test")
            .unwrap_or_else(|error| panic!("child {child}: editor open failed: {error}"));
        chain
            .close_editor()
            .unwrap_or_else(|error| panic!("child {child}: editor close failed: {error}"));
        assert_eq!(
            chain.editor_status().unwrap(),
            None,
            "child {child}: editor should be hidden"
        );
        assert_eq!(
            chain.poll_health(),
            PluginHealth::Available,
            "child {child}: helper must be healthy before shutdown"
        );
        assert!(
            chain.shutdown_child_with_status(),
            "child {child}: helper required forced termination during shutdown"
        );
        assert_eq!(
            chain.poll_health(),
            PluginHealth::IntentionallyClosed,
            "child {child}: immediate shutdown should complete"
        );
    }
}

#[test]
#[ignore = "requires macOS, Vital VST3 installed, and an interactive desktop session"]
fn live_vital_editor_reports_parked_window_idle_cpu_and_rss() {
    let host: std::path::PathBuf = env!("CARGO_BIN_EXE_float-plugin-host").into();
    let bundle = Path::new(VITAL_VST3);
    assert!(bundle.exists(), "missing Vital VST3 bundle: {bundle:?}");
    let chain = SandboxGainChain::spawn_vst3(&host, bundle, None)
        .expect("Vital VST3 must instantiate for resource measurement");
    let test_pid = std::process::id();
    assert_eq!(chain.poll_health(), PluginHealth::Available);

    measure_helper_idle_phase("never_open", test_pid);
    chain
        .open_editor("Vital parked resource measurement")
        .expect("Vital editor should open");
    measure_helper_idle_phase("visible", test_pid);
    chain.close_editor().expect("Vital editor should hide");
    assert_eq!(chain.editor_status().unwrap(), None);
    measure_helper_idle_phase("parked_hidden", test_pid);
    assert_eq!(chain.poll_health(), PluginHealth::Available);
    assert!(
        chain.shutdown_child_with_status(),
        "helper should shut down cleanly"
    );
    assert_eq!(chain.poll_health(), PluginHealth::IntentionallyClosed);
}

#[test]
#[ignore = "requires macOS, Saturation Knob VST3 installed, and an interactive desktop session"]
fn live_saturation_knob_editor_opens_closes_and_reopens() {
    let host: std::path::PathBuf = env!("CARGO_BIN_EXE_float-plugin-host").into();
    let bundle = Path::new("/Library/Audio/Plug-Ins/VST3/Saturation Knob.vst3");
    assert!(
        bundle.exists(),
        "missing Saturation Knob VST3 bundle: {bundle:?}"
    );
    let chain = SandboxGainChain::spawn_vst3(&host, bundle, None)
        .expect("Saturation Knob must instantiate");
    assert_eq!(chain.poll_health(), PluginHealth::Available);
    for cycle in 1..=2 {
        let size = chain
            .open_editor("Saturation Knob lifecycle regression")
            .unwrap_or_else(|error| {
                panic!(
                    "cycle {cycle}: editor open failed: {error}; health={:?}",
                    chain.poll_health()
                )
            });
        assert!(
            size.0 > 0 && size.1 > 0,
            "cycle {cycle}: invalid editor size"
        );
        assert!(
            chain.editor_status().unwrap().is_some(),
            "cycle {cycle}: editor not open"
        );
        chain
            .close_editor()
            .unwrap_or_else(|error| panic!("cycle {cycle}: close failed: {error}"));
        assert_eq!(
            chain.editor_status().unwrap(),
            None,
            "cycle {cycle}: editor still open"
        );
    }
    assert!(
        chain.shutdown_child_with_status(),
        "helper must shut down cleanly"
    );
}

#[test]
#[ignore = "requires macOS, Kontakt 8 VST3 installed, and an interactive desktop session"]
fn live_kontakt_vst3_editor_opens_closes_and_reopens() {
    let host: std::path::PathBuf = env!("CARGO_BIN_EXE_float-plugin-host").into();
    let chain = SandboxGainChain::spawn_vst3(&host, Path::new(KONTAKT_VST3), None)
        .expect("Kontakt VST3 must instantiate");
    for cycle in 1..=2 {
        let size = chain
            .open_editor("Kontakt lifecycle regression")
            .unwrap_or_else(|e| {
                panic!(
                    "cycle {cycle}: open failed: {e}; health={:?}",
                    chain.poll_health()
                )
            });
        assert!(size.0 > 0 && size.1 > 0);
        assert!(chain.editor_status().unwrap().is_some());
        chain.close_editor().expect("editor close");
        assert_eq!(chain.editor_status().unwrap(), None);
    }
    chain.shutdown_child();
    assert_eq!(chain.poll_health(), PluginHealth::IntentionallyClosed);
}
