//! Tauri build-script entry point.

fn main() {
    println!("cargo:rustc-check-cfg=cfg(float_update_signed_bundle)");
    println!("cargo:rerun-if-env-changed=FLOAT_UPDATE_SIGNED_BUILD");
    // The opt-in bundler preflights the signing key and supplies it only to
    // `tauri bundle`. Cargo fingerprints can persist watched environment values.
    if std::env::var("FLOAT_UPDATE_SIGNED_BUILD").as_deref() == Ok("1") {
        println!("cargo:rustc-cfg=float_update_signed_bundle");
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
