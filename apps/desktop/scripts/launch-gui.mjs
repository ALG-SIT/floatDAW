// Launch a local macOS GUI build with independent main/helper app identities.
// Generated bundles stay inside Cargo's target directory.
import { execFileSync, spawn } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createMacHostBundle, generateMacInfoPlist, signMacHostBundle } from "./prepare-sidecars.mjs";

const GUI_BINARIES = ["float-desktop", "floatctl", "float-plugin-host", "float-vst3-scanner"];

// A copied/codesigned helper's timestamp cannot prove that Cargo rebuilt it.
// Keep content fingerprints of the source tree and all raw executables instead.
export function guiSourceFingerprint(workspace) {
  const hash = createHash("sha256");
  function add(relative) {
    const path = join(workspace, relative);
    if (!existsSync(path)) return;
    const entries = readdirSync(path, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      const child = join(relative, entry.name);
      if (entry.isDirectory()) {
        if (!["target", "node_modules", "dist", "binaries"].includes(entry.name)) add(child);
      } else if (entry.isFile()) {
        hash.update(child).update("\0").update(readFileSync(join(workspace, child))).update("\0");
      }
    }
  }
  for (const file of ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "apps/desktop/package.json", "apps/desktop/bun.lock", "apps/desktop/vite.config.ts", "apps/desktop/index.html", "apps/desktop/tsconfig.json", "apps/desktop/tsconfig.app.json", "apps/desktop/tsconfig.node.json"]) {
    if (existsSync(join(workspace, file))) hash.update(file).update("\0").update(readFileSync(join(workspace, file)));
  }
  for (const dir of [".cargo", "crates", "apps/desktop/src", "apps/desktop/src-tauri", "apps/desktop/scripts", "apps/desktop/public"]) add(dir);
  return hash.digest("hex");
}

function guiBuildFingerprint({ workspace, profileDir }) {
  return {
    source: guiSourceFingerprint(workspace),
    binaries: Object.fromEntries(GUI_BINARIES.map(name => [name,
      createHash("sha256").update(readFileSync(join(profileDir, name))).digest("hex")])),
  };
}

export function recordGuiBuild(options) {
  mkdirSync(join(options.profileDir, "gui"), { recursive: true });
  writeFileSync(join(options.profileDir, "gui/build-fingerprint.json"), JSON.stringify(guiBuildFingerprint(options)));
}

export function assertFreshGuiBuild(options) {
  try {
    const recorded = JSON.parse(readFileSync(join(options.profileDir, "gui/build-fingerprint.json"), "utf8"));
    const current = guiBuildFingerprint(options);
    if (JSON.stringify(recorded) === JSON.stringify(current)) return;
  } catch { /* Missing/invalid stamp or executable requires a complete build. */ }
  throw new Error("GUI build is missing or stale (desktop/helper/scanner may differ). Run bun run gui:launch without --no-build to rebuild all binaries.");
}

export function createGuiBundle({ profileDir, desktopDir }) {
  const version = JSON.parse(readFileSync(join(desktopDir, "src-tauri/tauri.conf.json"), "utf8")).version;
  // Never copy or re-sign code pages belonging to an earlier running launch.
  const generationRoot = join(profileDir, "gui");
  mkdirSync(generationRoot, { recursive: true });
  const generation = mkdtempSync(join(generationRoot, "generation-"));
  const bundle = join(generation, "Float DAW Development.app");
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

export function signGuiBundle({ bundle, helper, desktopDir, execute = execFileSync }) {
  signMacHostBundle({ bundleTargetDir: helper, entitlementsPath: join(desktopDir, "scripts/plugin-host.entitlements.plist"), identity: "-", execute });
  execute("codesign", ["--force", "--sign", "-", bundle], { stdio: "inherit" });
  execute("codesign", ["--verify", "--deep", "--strict", bundle], { stdio: "inherit" });
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  if (process.platform !== "darwin") throw new Error("gui:launch currently supports macOS");
  const desktopDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
  const workspace = resolve(desktopDir, "../..");
  let args = process.argv.slice(2);
  const noBuild = args.includes("--no-build");
  args = args.filter(arg => arg !== "--no-build");
  const sourceBeforeBuild = guiSourceFingerprint(workspace);
  if (!noBuild) {
    execFileSync(process.platform === "win32" ? "bun.exe" : "bun", ["run", "build"], { cwd: desktopDir, stdio: "inherit" });
    execFileSync("cargo", ["build", "--release", "-p", "float-desktop", "--bins", "--features", "custom-protocol"], { cwd: workspace, stdio: "inherit" });
    execFileSync("cargo", ["build", "--release", "-p", "float-plugin-sandbox", "--bin", "float-plugin-host", "-p", "float-plugin", "--bin", "float-vst3-scanner"], { cwd: workspace, stdio: "inherit" });
  }
  const metadata = JSON.parse(execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], { cwd: workspace, encoding: "utf8" }));
  const buildOptions = { workspace, profileDir: join(metadata.target_directory, "release") };
  if (!noBuild) {
    if (sourceBeforeBuild !== guiSourceFingerprint(workspace)) throw new Error("Source changed during GUI build. Retry after edits finish.");
    recordGuiBuild(buildOptions);
  }
  assertFreshGuiBuild(buildOptions);
  const result = createGuiBundle({ profileDir: buildOptions.profileDir, desktopDir });
  signGuiBundle({ ...result, desktopDir });
  console.log(`GUI bundle: ${result.bundle}`);
  // Explicit raw-helper overrides would defeat the identity guarantee of this launcher.
  const env = { ...process.env };
  delete env.FLOAT_PLUGIN_HOST_PATH;
  delete env.FLOAT_PLUGIN_HOST;
  const child = spawn(result.executable, args, { cwd: workspace, stdio: "inherit", env });
  for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, () => child.kill(signal));
  child.on("exit", (code, signal) => { process.exitCode = code ?? (signal ? 1 : 0); });
}
