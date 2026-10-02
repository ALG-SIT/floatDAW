//! Keeps the trusted UI invocation surface and Automation RPC surface aligned.

use std::collections::BTreeSet;

#[test]
fn every_tauri_command_is_registered_for_automation() {
    let source = include_str!("../src/lib.rs");
    let commands = source
        .lines()
        .filter_map(|line| line.trim().strip_prefix("commands::"))
        .filter_map(|line| line.strip_suffix(',').or_else(|| line.strip_suffix(",\r")))
        .filter(|name| *name != "event_name()")
        .filter(|name| {
            cfg!(feature = "e2e")
                || !matches!(
                    *name,
                    "ui_health_enabled" | "frontend_log" | "report_ui_health"
                )
        })
        .collect::<BTreeSet<_>>();
    let methods = float_desktop::automation::METHODS
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    let missing = commands.difference(&methods).copied().collect::<Vec<_>>();
    assert!(
        missing.is_empty(),
        "Tauri commands missing from Automation RPC: {missing:?}"
    );

    // RPC-only methods are deliberately excluded. All other registered methods must remain a
    // Tauri command, preventing stale names from silently becoming a second API.
    let rpc_only: BTreeSet<_> = [
        "ping",
        "describe",
        "subscribe",
        "shutdown",
        "capture_start",
        "capture_stop",
        "capture_status",
        "runtime_metrics",
        "wait_revision",
        "wait_transport",
    ]
    .into_iter()
    .collect();
    let stale = methods
        .difference(&commands)
        .filter(|name| !rpc_only.contains(**name))
        .copied()
        .collect::<Vec<_>>();
    assert!(
        stale.is_empty(),
        "Automation mirror methods absent from Tauri: {stale:?}"
    );
}

#[test]
fn commands_state_parameters_use_arc_desktop_runtime() {
    let source = include_str!("../src/commands.rs");
    for (line_num, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        assert!(
            !trimmed.contains("State<'_, DesktopRuntime>")
                && !trimmed.contains("State<'_, crate::DesktopRuntime>"),
            "Line {}: DesktopRuntime state must be wrapped in Arc<DesktopRuntime> to match managed state type",
            line_num + 1
        );
    }
}

/// Facade methods that never wait on the Service thread, the filesystem, a decoder, or a device.
/// Every other `.facade.<method>(` call inside a `#[tauri::command]` body must be wrapped in
/// `run_service_call` (or `spawn_blocking`) through a cloned facade handle.
const CHEAP_FACADE_METHODS: &[(&str, &str)] = &[
    (
        "clone",
        "Arc/handle clone used to move the facade into a blocking closure",
    ),
    ("project_dir", "returns a borrowed field; no I/O"),
    ("action_registry", "pure static registry; no Service access"),
    (
        "cancel_import",
        "sets an atomic flag under a short in-process mutex",
    ),
    (
        "set_metronome",
        "stores two atomics on the shared TransportControl; no Service round trip",
    ),
];

/// Returns `(name, body)` for every `#[tauri::command]` function in `source`.
fn tauri_command_bodies(source: &str) -> Vec<(String, String)> {
    let normalized = source.replace("\r\n", "\n");
    let source = normalized.as_str();
    let mut out = Vec::new();
    let mut parts = source.split("#[tauri::command]");
    parts.next();
    for part in parts {
        let Some(fn_at) = part.find("fn ") else {
            continue;
        };
        let after = &part[fn_at + 3..];
        let name: String = after
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        // The body ends where the next top-level item starts; commands are separated by
        // blank-line-delimited top-level items, so cut at the first column-0 `}` line.
        let end = part.find("\n}\n").map_or(part.len(), |at| at + 3);
        out.push((name, part[..end].to_owned()));
    }
    out
}

fn async_function_body(source: &str, name: &str) -> String {
    let normalized = source.replace("\r\n", "\n");
    let source = normalized.as_str();
    let marker = format!("fn {name}(");
    let start = source
        .find(&marker)
        .unwrap_or_else(|| panic!("async helper {name} missing"));
    let body = &source[start..];
    let end = body
        .find("\n}\n")
        .unwrap_or_else(|| panic!("could not find end of async helper {name}"));
    body[..end].to_owned()
}

#[test]
fn source_extractors_keep_the_same_boundaries_with_crlf() {
    let source = "#[tauri::command]\nasync fn save() {\n    run_service_call();\n}\n\nfn helper() {\n    facade.save();\n}\n\n#[tauri::command]\nasync fn query() {\n    run_service_call();\n}\n";
    let crlf = source.replace('\n', "\r\n");
    let bodies = tauri_command_bodies(source);
    assert_eq!(tauri_command_bodies(&crlf), bodies);
    assert_eq!(bodies.len(), 2);
    assert!(!bodies[0].1.contains("facade.save"));
    assert_eq!(
        async_function_body(&crlf, "save"),
        async_function_body(source, "save")
    );
    assert!(!async_function_body(&crlf, "save").contains("fn helper"));
}

/// Checks only synchronous Facade method calls. Provider `.await` expressions are intentionally
/// outside this rule: they are the work that should remain cancellable on the async executor.
fn assert_async_facade_calls_are_offloaded(name: &str, body: &str) {
    let squashed: String = body
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    let mut rest = squashed.as_str();
    while let Some(at) = rest.find("facade.") {
        let method_start = at + "facade.".len();
        let tail = &rest[method_start..];
        let method: String = tail
            .chars()
            .take_while(|character| character.is_alphanumeric() || *character == '_')
            .collect();
        if tail[method.len()..].starts_with('(') && method != "clone" {
            let absolute_at = squashed.len() - rest.len() + at;
            let before = &squashed[..absolute_at];
            let service_start = before.rfind("run_service_call(");
            let closure_end = before.rfind("}).await");
            assert!(
                service_start.is_some_and(|start| {
                    closure_end.is_none_or(|end| start > end) && before[start..].contains("move||")
                }),
                "{name}: synchronous facade.{method}() must run inside run_service_call"
            );
        }
        rest = &tail[method.len()..];
    }
}

#[test]
fn service_waiting_gui_commands_yield_the_async_executor() {
    let source = include_str!("../src/commands.rs");
    let bodies = tauri_command_bodies(source);
    assert!(
        bodies.len() >= 90,
        "command extraction regressed: {}",
        bodies.len()
    );
    let cheap: BTreeSet<&str> = CHEAP_FACADE_METHODS.iter().map(|(name, _)| *name).collect();
    let mut violations = Vec::new();
    for (name, body) in &bodies {
        // Strip whitespace so rustfmt line-wrapped `state\n    .facade\n    .method(` is seen.
        let squashed: String = body.chars().filter(|c| !c.is_whitespace()).collect();
        let mut rest = squashed.as_str();
        while let Some(at) = rest.find(".facade.") {
            let tail = &rest[at + ".facade.".len()..];
            let method: String = tail
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if tail[method.len()..].starts_with('(') && !cheap.contains(method.as_str()) {
                violations.push(format!("{name}: direct facade.{method}()"));
            }
            rest = tail;
        }
        // A cloned local `facade` handle must be used only inside an offloaded closure.
        if squashed.contains("letfacade=") || squashed.contains("facade.") {
            let offloaded =
                squashed.contains("run_service_call(") || squashed.contains("spawn_blocking(");
            let uses_local = squashed.match_indices("facade.").any(|(i, _)| {
                i == 0
                    || !squashed[..i]
                        .ends_with(|c: char| c == '.' || c.is_alphanumeric() || c == '_')
            });
            if uses_local && !offloaded {
                violations.push(format!(
                    "{name}: local facade used outside run_service_call"
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "GUI commands must offload Service/I-O waits with run_service_call: {violations:#?}"
    );

    for name in [
        "apply_batch",
        "apply_internal_arrangement_batch",
        "preview_track_param",
        "query_state",
        "reinstantiate_plugins",
        "save_project",
        "save_project_template",
        "undo",
        "redo",
        "get_plugin_editor_state",
        "get_plugin_editor_meters",
        "preview_plugin_editor_parameter",
        "trigger_instrument_note",
        "set_plugin_editor_parameter",
        "set_plugin_editor_parameters",
        "load_instrument_sample",
        "clear_instrument_sample",
        "load_factory_drum_kit",
        "load_factory_instrument",
    ] {
        let (_, body) = bodies
            .iter()
            .find(|(candidate, _)| candidate == name)
            .unwrap_or_else(|| panic!("command {name} missing"));
        assert!(
            body.contains("run_service_call("),
            "{name} must offload synchronous Service waits"
        );
    }

    // These async helpers are called from Tauri commands and Automation RPC alike. Keep their
    // synchronous Facade waits off the async executor while leaving provider futures cancellable.
    for name in ["refine_ai_draft_core", "chat_ai_core"] {
        let body = async_function_body(source, name);
        assert_async_facade_calls_are_offloaded(name, &body);
    }
}
