//! Release-purity guardrails: test-only automation surface must be compiled out
//! of production builds.
//!
//! These are compile-time / source-level assertions so they run in the normal
//! `cargo test --workspace` (default features, i.e. production-equivalent). A
//! runtime port check lives in the E2E harness (report §release-check).

/// The embedded WebDriver plugin must only be linked under the `e2e` feature.
#[test]
fn webdriver_plugin_is_feature_gated() {
    let lib = include_str!("../src/lib.rs");
    // The only registration site must be guarded by cfg(feature = "e2e").
    let idx = lib
        .find("tauri_plugin_wdio_webdriver::init()")
        .expect("wdio plugin registration present");
    let preceding = &lib[..idx];
    let last_cfg = preceding
        .rfind("#[cfg(feature = \"e2e\")]")
        .expect("wdio plugin registration must be under #[cfg(feature = \"e2e\")]");
    // Nothing but the `let builder = builder.plugin(` line should sit between the
    // cfg attribute and the registration.
    let between = &preceding[last_cfg..];
    assert!(
        between.matches('\n').count() <= 2,
        "cfg(feature=e2e) must directly guard the wdio plugin registration"
    );

    // The dependency itself must be optional.
    let cargo = include_str!("../Cargo.toml");
    assert!(
        cargo.contains("tauri-plugin-wdio-webdriver = { version = \"1.2.0\", optional = true }"),
        "wdio plugin dependency must be optional"
    );
    assert!(
        cargo.contains("e2e = [\"dep:tauri-plugin-wdio-webdriver\", \"float-runtime/e2e\"]"),
        "e2e feature must enable the wdio plugin"
    );
}

/// The private-WebKit keep-alive must only exist under the experimental feature.
#[test]
fn private_webkit_keepalive_is_experimental_only() {
    let lib = include_str!("../src/lib.rs");
    let idx = lib
        .find("webview_tuning::keep_webcontent_alive")
        .expect("keep_webcontent_alive call present");
    let preceding = &lib[..idx];
    assert!(
        preceding
            .rfind("#[cfg(feature = \"experimental-webcontent-keepalive\")]")
            .map(|cfg| preceding[cfg..].matches('\n').count() <= 2)
            .unwrap_or(false),
        "keep_webcontent_alive call must be guarded by the experimental feature"
    );
}

/// App foregrounding (focus steal) must be gated on the test env var, not
/// unconditional in product launches.
#[test]
fn app_activation_is_test_gated() {
    let lib = include_str!("../src/lib.rs");
    let idx = lib
        .find("webview_tuning::activate_app")
        .expect("activate_app call present");
    let preceding = &lib[..idx];
    let guard = preceding
        .rfind("FLOAT_TEST_ACTIVATE")
        .expect("activate_app must be guarded by FLOAT_TEST_ACTIVATE");
    assert!(
        preceding[guard..].matches('\n').count() <= 3,
        "activate_app must be inside the FLOAT_TEST_ACTIVATE guard"
    );
}

/// withGlobalTauri must NOT be in the production config (it belongs to the test
/// config only).
#[test]
fn production_config_has_no_global_tauri() {
    let prod = include_str!("../tauri.conf.json");
    assert!(
        !prod.contains("withGlobalTauri"),
        "withGlobalTauri must live in tauri.test.conf.json, not the production config"
    );
    let test = include_str!("../tauri.test.conf.json");
    assert!(
        test.contains("\"withGlobalTauri\": true"),
        "test config must enable withGlobalTauri"
    );
}

/// Production config keeps the public backgroundThrottling mitigation.
#[test]
fn production_config_keeps_background_throttling() {
    let prod = include_str!("../tauri.conf.json");
    assert!(
        prod.contains("\"backgroundThrottling\": \"disabled\""),
        "production keeps the public backgroundThrottling mitigation"
    );
}

/// The production capability must not grant the WebDriver plugin permission.
#[test]
fn production_capability_has_no_webdriver_grant() {
    let cap = include_str!("../capabilities/main.json");
    assert!(
        !cap.contains("wdio-webdriver"),
        "production capability must not grant wdio-webdriver; use the test config"
    );
}

#[test]
fn runtime_test_support_is_dev_only() {
    let desktop: toml::Table = toml::from_str(include_str!("../Cargo.toml")).unwrap();
    let runtime: toml::Table =
        toml::from_str(include_str!("../../../../crates/float-runtime/Cargo.toml")).unwrap();
    assert!(
        !desktop["dependencies"]["float-runtime"]
            .to_string()
            .contains("test-support")
    );
    assert!(
        !runtime["features"]["default"]
            .to_string()
            .contains("test-support")
    );
    assert!(
        desktop["dev-dependencies"]["float-runtime"]
            .to_string()
            .contains("test-support")
    );
    let tree = std::process::Command::new(env!("CARGO"))
        .args([
            "tree",
            "--locked",
            "-p",
            "float-desktop",
            "-e",
            "normal",
            "--prefix",
            "none",
            "-f",
            "{p} {f}",
        ])
        .output()
        .unwrap();
    assert!(
        tree.status.success(),
        "{}",
        String::from_utf8_lossy(&tree.stderr)
    );
    let packages = String::from_utf8(tree.stdout).unwrap();
    let mut runtime = packages
        .lines()
        .filter(|line| line.starts_with("float-runtime "))
        .peekable();
    assert!(runtime.peek().is_some());
    for line in runtime {
        assert!(
            !line.contains("test-support") && !line.contains("e2e"),
            "{line}"
        );
    }
}
