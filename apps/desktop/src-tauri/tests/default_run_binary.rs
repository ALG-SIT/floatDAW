//! `tauri dev` runs `cargo run` without `--bin`. Since the crate also ships the
//! `floatctl` CLI, Cargo needs `default-run` to pick the GUI app; without it the
//! desktop app never starts (regression from Phase 0081).

#[test]
fn cargo_default_run_is_the_desktop_app() {
    let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("read Cargo.toml");
    let package = manifest
        .split("\n[")
        .next()
        .expect("package section is first");
    assert!(
        package
            .lines()
            .any(|line| line.trim() == "default-run = \"float-desktop\""),
        "apps/desktop/src-tauri/Cargo.toml must set `default-run = \"float-desktop\"` so `tauri dev` launches the app"
    );
}
