//! Direct desktop-shell dependency checks for runtime modules.

#[test]
fn runtime_modules_do_not_reference_desktop_shell_directly() {
    let mut references = Vec::new();
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../crates/float-runtime/src");
    let mut files = vec![
        "automation.rs",
        "boot.rs",
        "headless.rs",
        "launch.rs",
        "runtime.rs",
        "session.rs",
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
    // Require explicit module paths, including in tests. Reject grouped root imports
    // (`use crate::{...}`) so they cannot hide dependencies on lib.rs items.
    // AudioMode and DesktopFacade are existing re-exports of runtime modules.
    const RUNTIME_ROOTS: &[&str] = &[
        "AudioMode",
        "DesktopFacade",
        "acp",
        "agent_adapter",
        "agent_music_operations",
        "agent_plugin_presets",
        "agent_trace",
        "agent_visual",
        "ai_planning",
        "ai_provider",
        "ai_reply_style",
        "ai_tools",
        "automation",
        "boot",
        "chatgpt_auth",
        "command_core",
        "conversation_log",
        "engine_policy",
        "events",
        "facade",
        "factory_instruments",
        "factory_kit",
        "headless",
        "launch",
        "loop_search",
        "loop_waveform",
        "model_download",
        "partner",
        "plugin_catalog",
        "plugin_sound_library",
        "runtime",
        "sample_musical",
        "secrets",
        "session",
        "settings",
        "sound_capture",
        "sound_embedding",
        "transport_toggle",
    ];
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
                        "crate::tauri_events::",
                        "crate::app_update::",
                        "crate::native_plugin_editors::",
                        "crate::commands::",
                        "crate::plugin_editors::",
                    ]
                    .iter()
                    .any(|path| line.contains(path))
                        || line.split("crate::").skip(1).any(|rest| {
                            let item = rest
                                .trim_start()
                                .split(|c: char| !c.is_alphanumeric() && c != '_')
                                .next()
                                .unwrap();
                            !RUNTIME_ROOTS.contains(&item)
                        })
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
