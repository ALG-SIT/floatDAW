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
