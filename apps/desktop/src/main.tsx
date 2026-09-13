import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { StartupShell } from "./components/StartupShell";
import { I18nProvider } from "./i18n";
import { installRemoteBackend } from "./remoteBackend";
import { installUiHealth } from "./uiHealth";
import { installAutomationHooks } from "./automationHooks";
import "./styles.css";
import "./song-map.css";
import "./theme.css";
import "./startup-hub.css";

// Install remote backend shim if configured before other hooks
installRemoteBackend();

// Install console/error capture before the app boots so startup errors are recorded.
installUiHealth();

// Install automation hooks for UI snapshot/actions inspection if enabled
installAutomationHooks();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <I18nProvider>
      <StartupShell />
    </I18nProvider>
  </StrictMode>,
);

