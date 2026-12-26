//! Contracts for installing and updating the Linux main-window titlebar.
#![cfg(target_os = "linux")]

const DESKTOP: &str = include_str!("../src/lib.rs");
const SETTINGS: &str = include_str!("../src/commands.rs");

#[test]
fn linux_main_window_starts_hidden_for_native_titlebar_installation() {
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    let main = config["app"]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|window| window["label"] == "main")
        .unwrap();
    assert_eq!(main["visible"], false);
    assert_ne!(
        main.get("decorations"),
        Some(&serde_json::Value::Bool(false))
    );
}

#[test]
fn startup_and_settings_share_the_native_menu_installation_path() {
    assert!(DESKTOP.contains("#[cfg(target_os = \"linux\")]\nmod linux_header;"));
    assert!(DESKTOP.contains("install_native_menu(&app_handle, build_native_menu(&app_handle)?)?"));
    assert!(SETTINGS.contains("crate::install_native_menu(&window_app, menu)"));
}

#[test]
fn saved_linux_geometry_excludes_the_integrated_titlebar() {
    assert!(DESKTOP.contains("linux_header::client_size(&win).unwrap_or(logical)"));
}
