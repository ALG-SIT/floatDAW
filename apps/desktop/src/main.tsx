import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import { I18nProvider } from "./i18n";
import { installUiHealth } from "./uiHealth";
import "./styles.css";

// Install console/error capture before the app boots so startup errors are recorded.
installUiHealth();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <I18nProvider>
      <App />
    </I18nProvider>
  </StrictMode>,
);
