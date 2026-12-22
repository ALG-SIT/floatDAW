// Builds the distribution bundles for this host, with in-app updates enabled.
// Extra arguments go to `tauri build` (for example `--bundles deb`).
// Signing is a separate step on the release machine: scripts/release_update.mjs.
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const desktop = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const env = { ...process.env, FLOAT_RELEASE_BUNDLE: "1" };

let { version } = JSON.parse(readFileSync(join(desktop, "src-tauri", "tauri.conf.json"), "utf8"));
const versionConfig = [];
if (env.FLOAT_UPDATE_TEST_FEED === "1") {
  // Acceptance builds trust a loopback feed. The reserved 90.x versions keep them apart
  // from releases: release_update.mjs never signs those with the release key.
  version = env.FLOAT_UPDATE_TEST_VERSION ?? "";
  if (!/^90\.\d+\.\d+$/.test(version)) {
    console.error("Set FLOAT_UPDATE_TEST_VERSION to a 90.x.y version for a test-feed build.");
    process.exit(1);
  }
  versionConfig.push("--config", JSON.stringify({ version }));
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { cwd: desktop, env, stdio: "inherit", ...options });
  if (result.error) console.error(result.error.message);
  if (result.status !== 0) process.exit(result.status || 1);
}

let bundle;
if (process.platform === "darwin") {
  const metadata = spawnSync("cargo", ["metadata", "--format-version", "1", "--no-deps"], {
    cwd: desktop, env, encoding: "utf8", maxBuffer: 64 * 1024 * 1024,
  });
  if (metadata.status !== 0) process.exit(1);
  bundle = join(JSON.parse(metadata.stdout).target_directory, "release", "bundle");
  // Never package an app that an earlier build left behind.
  rmSync(join(bundle, "macos", "Float DAW.app"), { recursive: true, force: true });
}
run(process.execPath, ["scripts/prepare-sidecars.mjs"]);
run(process.execPath, [
  "node_modules/@tauri-apps/cli/tauri.js",
  "build", "--config", "src-tauri/binaries/sidecars.bundle.conf.json", ...versionConfig,
  ...process.argv.slice(2),
]);

if (process.platform === "darwin") {
  if (existsSync(join(bundle, "macos", "Float DAW.app"))) {
    const arch = process.arch === "arm64" ? "aarch64" : "x64";
    mkdirSync(join(bundle, "updater"), { recursive: true });
    // The updater accepts plain files and directories only, so leave out AppleDouble entries.
    run("tar", [
      "--no-mac-metadata", "-czf",
      join(bundle, "updater", `Float.DAW_${version}_${arch}.app.tar.gz`),
      "-C", join(bundle, "macos"), "Float DAW.app",
    ], { env: { ...env, COPYFILE_DISABLE: "1" } });
  }
}
