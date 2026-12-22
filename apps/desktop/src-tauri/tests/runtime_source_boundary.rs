//! Direct desktop-shell dependency checks for runtime modules.

#[test]
fn runtime_modules_do_not_reference_desktop_shell_directly() {
    let mut references = Vec::new();
    for (name, source) in [
        ("events.rs", include_str!("../src/events.rs")),
        ("facade.rs", include_str!("../src/facade.rs")),
        (
            "transport_toggle.rs",
            include_str!("../src/transport_toggle.rs"),
        ),
    ] {
        references.extend(
            source
                .lines()
                .enumerate()
                .filter(|(_, line)| {
                    [
                        "tauri::",
                        "crate::native_plugin_editors::",
                        "crate::commands::",
                        "crate::plugin_editors::",
                    ]
                    .iter()
                    .any(|path| line.contains(path))
                })
                .map(|(index, line)| format!("{name}:{}: {}", index + 1, line.trim())),
        );
    }
    assert!(
        references.is_empty(),
        "runtime modules directly reference the desktop shell:\n{}",
        references.join("\n")
    );
}
