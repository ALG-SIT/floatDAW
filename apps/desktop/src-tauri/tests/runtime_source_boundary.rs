//! Direct desktop-shell dependency checks for runtime modules.

#[test]
fn runtime_modules_do_not_reference_desktop_shell_directly() {
    let mut references = Vec::new();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![
        "automation.rs",
        "agent_track_presets.rs",
        "conversation_log.rs",
        "chatgpt_auth.rs",
        "command_core.rs",
        "events.rs",
        "facade.rs",
        "transport_toggle.rs",
    ]
    .into_iter()
    .map(|name| root.join(name))
    .collect::<Vec<_>>();
    let mut dirs = vec![root.join("partner")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    for path in files {
        let name = path.strip_prefix(&root).unwrap().display();
        let Ok(source) = std::fs::read_to_string(&path) else {
            references.push(format!("cannot read {name}"));
            continue;
        };

        references.extend(
            source
                .lines()
                .enumerate()
                .filter(|(_, line)| {
                    [
                        "tauri::",
                        "crate::app_update::",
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
