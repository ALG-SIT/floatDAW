// Tauri's cargo run builds only float-desktop, not its runtime helpers.
import { execFileSync } from "node:child_process";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createMacHostBundle, signMacHostBundle } from "./prepare-sidecars.mjs";

export function prepareDev({
  workspace,
  execute = execFileSync,
  env = process.env,
  platform = process.platform,
  createBundle = createMacHostBundle,
  signBundle = signMacHostBundle,
}) {
  const release = env.TAURI_ENV_DEBUG === "false";
  const args = ["build", "-p", "float-plugin-sandbox", "--bin", "float-plugin-host",
    "-p", "float-plugin", "--bin", "float-vst3-scanner"];
  if (release) args.push("--release");
  execute("cargo", args, { cwd: workspace, stdio: "inherit", env });
  if (platform !== "darwin") return;
  // replayd identifies a bare executable by its path, so ScreenCaptureKit
  // answers only the first of several plug-in hosts launched from one raw
  // binary. A helper bundle gives each host process its own capture client.
  // Host discovery prefers this bundle while its source hash matches the build.
  const profile = join(env.CARGO_TARGET_DIR || join(workspace, "target"), release ? "release" : "debug");
  const helper = createBundle({
    bundleTargetDir: join(profile, "FloatPluginHost.app"),
    sourceBinaryPath: join(profile, "float-plugin-host"),
  });
  signBundle({
    bundleTargetDir: helper.bundleTargetDir,
    entitlementsPath: join(workspace, "apps/desktop/scripts/plugin-host.entitlements.plist"),
    identity: "-",
    execute,
  });
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  prepareDev({ workspace: resolve(dirname(fileURLToPath(import.meta.url)), "../../..") });
}
