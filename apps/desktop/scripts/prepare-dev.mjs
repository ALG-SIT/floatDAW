// Tauri's cargo run builds only float-desktop, not its runtime helpers.
import { execFileSync } from "node:child_process";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export function prepareDev({ workspace, execute = execFileSync, env = process.env }) {
  const args = ["build", "-p", "float-plugin-sandbox", "--bin", "float-plugin-host",
    "-p", "float-plugin", "--bin", "float-vst3-scanner"];
  if (env.TAURI_ENV_DEBUG === "false") args.push("--release");
  execute("cargo", args, { cwd: workspace, stdio: "inherit", env });
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  prepareDev({ workspace: resolve(dirname(fileURLToPath(import.meta.url)), "../../..") });
}
