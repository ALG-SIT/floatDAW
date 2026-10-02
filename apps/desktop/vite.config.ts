/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// `vite build --mode test` enables the deterministic test hooks (event-loss
// gate). Injected as a compile-time boolean so production (`--mode production`,
// the default) folds `if (__FLOAT_TEST_HOOKS__)` to `if (false)` and the
// minifier strips the whole test-hook branch — no test surface in the shipped
// bundle.
export default defineConfig(({ mode }) => ({
  plugins: [react()],
  clearScreen: false,
  server: {
    strictPort: true,
    watch: {
      // The desktop Tauri config symlinks its target directory to the
      // repository Cargo target. Chokidar follows symlinks by default, so
      // watching the app root would recursively scan/build-watch Rust output.
      ignored: ["**/src-tauri/target/**"],
    },
  },
  envPrefix: ["VITE_", "TAURI_"],
  define: {
    __FLOAT_TEST_HOOKS__: JSON.stringify(mode === "test"),
  },
  test: {
    // Exclude tauri-driver E2E specs which use a different runner (wdio).
    exclude: ["e2e/**"],
  },
}));
