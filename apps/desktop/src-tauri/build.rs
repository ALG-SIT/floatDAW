//! Tauri build-script entry point.

fn main() {
    // Only `bun run bundle` enables in-app updates; the loopback feed is for acceptance runs.
    for (variable, cfg) in [
        ("FLOAT_RELEASE_BUNDLE", "float_release_bundle"),
        ("FLOAT_UPDATE_TEST_FEED", "float_update_test_feed"),
    ] {
        println!("cargo:rustc-check-cfg=cfg({cfg})");
        println!("cargo:rerun-if-env-changed={variable}");
        if std::env::var(variable).as_deref() == Ok("1") {
            println!("cargo:rustc-cfg={cfg}");
        }
    }
    tauri_build::build();

    // Tauri embeds the application manifest in binaries, but not in test
    // executables. MockRuntime tests still link TaskDialogIndirect through the
    // shell; it is only exported by Common Controls v6, selected by this manifest.
    // Library unit tests have no dedicated link-arg target, so the manifest is
    // applied to every target and then switched off again for the targets that
    // already carry Tauri's own manifest resource (a second one is CVT1100).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        let manifest =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/windows.manifest");
        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
        println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
        println!("cargo:rustc-link-arg-cdylib=/MANIFEST:NO");
    }
}
