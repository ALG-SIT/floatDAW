// Launch a local macOS GUI build with independent main/helper app identities.
// Generated bundles stay inside Cargo's target directory.
import { execFileSync, spawn } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createMacHostBundle, generateMacInfoPlist, signMacHostBundle } from "./prepare-sidecars.mjs";

export function createGuiBundle({ profileDir, desktopDir }) {
  const version = JSON.parse(readFileSync(join(desktopDir, "src-tauri/tauri.conf.json"), "utf8")).version;
  const bundle = join(profileDir, "gui/Float DAW Development.app");
  const contents = join(bundle, "Contents");
  const macos = join(contents, "MacOS");
  const resources = join(contents, "Resources");
  mkdirSync(macos, { recursive: true });
  mkdirSync(resources, { recursive: true });
  copyFileSync(join(profileDir, "float-desktop"), join(macos, "float-desktop"));
  copyFileSync(join(profileDir, "float-vst3-scanner"), join(macos, "float-vst3-scanner"));
  copyFileSync(join(desktopDir, "src-tauri/icons/icon.icns"), join(resources, "icon.icns"));
  const plist = generateMacInfoPlist({
    bundleIdentifier: "com.floatdaw.desktop.development",
    executableName: "float-desktop", bundleName: "Float DAW Development",
    bundleDisplayName: "Float DAW Development", version,
  }).replace("<key>LSUIElement</key>\n    <true/>", "<key>LSUIElement</key>\n    <false/>\n    <key>CFBundleIconFile</key>\n    <string>icon.icns</string>");
  writeFileSync(join(contents, "Info.plist"), plist);
  const helper = createMacHostBundle({
    bundleTargetDir: join(contents, "Helpers/FloatPluginHost.app"),
    sourceBinaryPath: join(profileDir, "float-plugin-host"), version,
  });
  return { bundle, helper: helper.bundleTargetDir, executable: join(macos, "float-desktop") };
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  if (process.platform !== "darwin") throw new Error("gui:launch currently supports macOS");
  const desktopDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
  const workspace = resolve(desktopDir, "../..");
  let args = process.argv.slice(2);
  const noBuild = args.includes("--no-build");
  args = args.filter(arg => arg !== "--no-build");
  if (!noBuild) {
    execFileSync("npm", ["run", "build"], { cwd: desktopDir, stdio: "inherit" });
    execFileSync("cargo", ["build", "--release", "-p", "float-desktop", "--bins", "--features", "custom-protocol"], { cwd: workspace, stdio: "inherit" });
    execFileSync("cargo", ["build", "--release", "-p", "float-plugin-sandbox", "--bin", "float-plugin-host", "-p", "float-plugin", "--bin", "float-vst3-scanner"], { cwd: workspace, stdio: "inherit" });
  }
  const metadata = JSON.parse(execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], { cwd: workspace, encoding: "utf8" }));
  const result = createGuiBundle({ profileDir: join(metadata.target_directory, "release"), desktopDir });
  signMacHostBundle({ bundleTargetDir: result.helper, entitlementsPath: join(desktopDir, "scripts/plugin-host.entitlements.plist"), identity: "-" });
  execFileSync("codesign", ["--force", "--sign", "-", result.bundle], { stdio: "inherit" });
  execFileSync("codesign", ["--verify", "--deep", "--strict", result.bundle], { stdio: "inherit" });
  // Explicit raw-helper overrides would defeat the identity guarantee of this launcher.
  const env = { ...process.env };
  delete env.FLOAT_PLUGIN_HOST_PATH;
  delete env.FLOAT_PLUGIN_HOST;
  const child = spawn(result.executable, args, { cwd: workspace, stdio: "inherit", env });
  for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, () => child.kill(signal));
  child.on("exit", (code, signal) => { process.exitCode = code ?? (signal ? 1 : 0); });
}
