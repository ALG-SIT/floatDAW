import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import { installDesktopContextMenu, selectAllFromNativeMenu } from "./desktopInteraction";
import { StartupShell } from "./components/StartupShell";
import { PluginEditorPage } from "./components/PluginEditorPage";
import { MusicalTypingPage } from "./components/MusicalTypingWindow";
import { I18nProvider } from "./i18n";
import { installRemoteBackend } from "./remoteBackend";
import { installUiHealth } from "./uiHealth";
import { installAutomationHooks } from "./automationHooks";
import { installTheme } from "./theme";
import { OverlayScrollbars } from "./OverlayScrollbars";
import "./styles.css";
import "./song-map.css";
import "./theme.css";
import "./startup-hub.css";
import "./plugin-editor.css";
import "./piano-ux.css";
import "./plugin-ux.css";
import "./browser-inspector-ux.css";
import "./workspace-ux.css";
import "./workspace-proposals.css";
import "./scroll-ux.css";
import "./analysis-panel.css";
import "./partner-activity.css";
import "./mixer-layout.css";
import "./plugin-inserts.css";
import "./panel-tabs.css";
import "./components/SaveTemplateModal.css";
import "./components/CommandPalette.css";
import "./desktopInteraction.css";

// Install remote backend shim if configured before other hooks
installRemoteBackend();

installDesktopContextMenu(document);
if (window.__TAURI_INTERNALS__) {
  void listen<string>("float://native-menu-action", ({ payload }) => {
    if (payload === "edit.select_all") selectAllFromNativeMenu(document);
  }).catch(console.error);
}

// Paint the cached light/dark preference before the first render to avoid a flash.
installTheme();

// Install console/error capture before the app boots so startup errors are recorded.
installUiHealth();

// Install automation hooks for UI snapshot/actions inspection if enabled
installAutomationHooks();

const params = typeof window !== "undefined" ? new URLSearchParams(window.location.search) : null;
const pluginEditorInstance = params?.get("plugin-editor") || params?.get("plugin_editor");
const musicalTypingWindow = params?.has("musical-typing") ?? false;

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <I18nProvider>
      <OverlayScrollbars />
      {pluginEditorInstance ? (
        <PluginEditorPage instanceId={pluginEditorInstance} />
      ) : musicalTypingWindow ? (
        <MusicalTypingPage />
      ) : (
        <StartupShell />
      )}
    </I18nProvider>
  </StrictMode>,
);
