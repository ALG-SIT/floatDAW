/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    strictPort: true,
  },
  envPrefix: ["VITE_", "TAURI_"],
  test: {
    // Exclude tauri-driver E2E specs which use a different runner (wdio).
    exclude: ["e2e/**"],
  },
});
