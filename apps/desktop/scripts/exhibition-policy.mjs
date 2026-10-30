// Keep visitor project edits available while protecting host preferences and files.
const hostChanges = new Set([
  "set_app_settings", "set_plugin_preferences", "start_plugin_scan",
  "save_ai_secret", "delete_ai_secret", "save_jev_secret", "delete_jev_secret",
  "add_loop_folder", "remove_loop_folder", "refresh_loop_library_index",
  "choose_startup_project", "return_to_startup_hub", "create_startup_from_template",
  "create_project_from_template", "save_project_template", "convert_project_to_single_file",
  "remove_recent_project", "review_partner_memory", "approve_http_grant", "revoke_http_grant",
  "agent_call", "chat_ai", "test_ai_provider", "shutdown",
]);

export function exhibitionMethodAllowed(method, mode) {
  if (hostChanges.has(method)) return false;
  if (mode === "showcase" && ["save_project", "acp_request"].includes(method)) return false;
  return true;
}
