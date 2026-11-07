import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { chmodSync, copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { LAME_SOURCE, MP3_ENCODER_NAME, prepareMp3Encoder } from "./prepare-mp3-encoder.mjs";

export function generateMacInfoPlist({
  bundleIdentifier = "com.floatdaw.plugin-host",
  executableName = "float-plugin-host",
  bundleName = "FloatPluginHost",
  bundleDisplayName = "Float Plugin Host",
  version = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8")).version,
  sourceBinaryHash,
} = {}) {
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>${bundleIdentifier}</string>
    <key>CFBundleName</key>
    <string>${bundleName}</string>
    <key>CFBundleDisplayName</key>
    <string>${bundleDisplayName}</string>
    <key>CFBundleExecutable</key>
    <string>${executableName}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleVersion</key>
    <string>${version}</string>
    <key>CFBundleShortVersionString</key>
    <string>${version}</string>
    ${sourceBinaryHash ? `<key>FloatSourceBinarySHA256</key>\n    <string>${sourceBinaryHash}</string>` : ""}
    <key>LSUIElement</key>
    <true/>
</dict>
</plist>
`;
}

export function createMacHostBundle({
  bundleTargetDir,
  sourceBinaryPath,
  bundleIdentifier = "com.floatdaw.plugin-host",
  version,
}) {
  const contentsDir = join(bundleTargetDir, "Contents");
  const macosDir = join(contentsDir, "MacOS");
  mkdirSync(macosDir, { recursive: true });

  const plistPath = join(contentsDir, "Info.plist");
  const sourceBinaryHash = createHash("sha256").update(readFileSync(sourceBinaryPath)).digest("hex");
  const plistContent = generateMacInfoPlist({ bundleIdentifier, version, sourceBinaryHash });
  writeFileSync(plistPath, plistContent, "utf8");

  const targetBinPath = join(macosDir, "float-plugin-host");
  copyFileSync(sourceBinaryPath, targetBinPath);
  chmodSync(targetBinPath, 0o755);

  return { bundleTargetDir, plistPath, targetBinPath };
}

export function signMacHostBundle({
  bundleTargetDir,
  entitlementsPath,
  identity = process.env.APPLE_SIGNING_IDENTITY || "-",
  execute = execFileSync,
}) {
  const args = ["--force", "--sign", identity, "--options", "runtime", "--entitlements", entitlementsPath];
  if (identity !== "-") args.push("--timestamp");
  args.push(bundleTargetDir);
  execute("codesign", args, { stdio: "inherit" });
  execute("codesign", ["--verify", "--deep", "--strict", bundleTargetDir], { stdio: "inherit" });
}

export function generateSidecarBundleConfig(platform = process.platform) {
  const bundle = {
    externalBin: ["binaries/float-plugin-host", "binaries/float-vst3-scanner", "binaries/float-mp3-encoder"],
    resources: {
      "factory/": "factory/",
      "binaries/lame-source/": "third-party/lame/",
      // float-alac is adapted from alac-encoder (MIT OR Apache-2.0); ship both texts.
      "../../../crates/float-alac/LICENSE-MIT": "third-party/alac/LICENSE-MIT",
      "../../../crates/float-alac/LICENSE-APACHE": "third-party/alac/LICENSE-APACHE",
    },
  };
  if (platform === "darwin") {
    // Nested code belongs in Helpers, not in the data-resource directory.
    bundle.macOS = {
      files: { "Helpers/FloatPluginHost.app": "binaries/FloatPluginHost.app" },
    };
  }
  return { bundle };
}

/// Set to `1` only to package an explicit development stub without the VST3
/// SDK bridge. Distribution builds require the bridge by default.
export const ALLOW_STUB_VST3_ENV = "FLOAT_ALLOW_STUB_VST3";

/// Runs the staged `float-vst3-scanner --capabilities` and parses its
/// machine-readable report (`{"schema_version":1,"vst3_sdk_bridge":bool}`).
///
/// Returns `{ ok: true, vst3_sdk_bridge, raw }`, or `{ ok: false, reason }`
/// when the binary cannot run or answers anything unparsable. Never throws:
/// callers fail closed through `assertVst3BridgeForDistribution`.
export function queryScannerCapabilities(scannerPath, { execute = execFileSync } = {}) {
  let output;
  try {
    output = execute(scannerPath, ["--capabilities"], { encoding: "utf8" });
  } catch (error) {
    return { ok: false, reason: `scanner --capabilities failed: ${error.message ?? error}` };
  }
  let parsed;
  try {
    parsed = JSON.parse(String(output));
  } catch {
    return {
      ok: false,
      reason: `scanner --capabilities returned invalid JSON: ${String(output).slice(0, 200)}`,
    };
  }
  if (typeof parsed?.vst3_sdk_bridge !== "boolean") {
    return { ok: false, reason: "scanner --capabilities lacks boolean vst3_sdk_bridge" };
  }
  return { ok: true, vst3_sdk_bridge: parsed.vst3_sdk_bridge, raw: parsed };
}

/// Fails packaging when the staged scanner is a stub or unverifiable, unless
/// an explicit development exception is set. The SDK bridge is required by
/// default: a stub reports every VST3 bundle as unloadable.
export function assertVst3BridgeForDistribution(
  result,
  { allowStub = process.env[ALLOW_STUB_VST3_ENV] === "1" } = {},
) {
  if (result.ok && result.vst3_sdk_bridge === true) {
    console.log("[prepare-sidecars] VST3 SDK bridge verified via staged scanner --capabilities.");
    return result;
  }
  const detail = result.ok
    ? "staged scanner reports vst3_sdk_bridge=false (stub: every VST3 bundle is unloadable)"
    : `staged scanner capabilities unverifiable (${result.reason})`;
  if (allowStub) {
    console.warn(`[prepare-sidecars] WARNING: ${detail}; packaging an explicit stub.`);
    return result;
  }
  throw new Error(
    `${detail}. Build with the VST3 SDK (docs/windows_build.md) or set ${ALLOW_STUB_VST3_ENV}=1 for an explicit development stub.`,
  );
}

export function writeSidecarBundleConfig({
  destinationDir,
  platform = process.platform,
}) {
  mkdirSync(destinationDir, { recursive: true });
  const configPath = join(destinationDir, "sidecars.bundle.conf.json");
  const config = generateSidecarBundleConfig(platform);
  writeFileSync(configPath, JSON.stringify(config, null, 2) + "\n", "utf8");
  return { configPath, config };
}

export async function prepareSidecars({
  desktopDir,
  workspaceDir,
  platform = process.platform,
} = {}) {
  const desktop = desktopDir ?? resolve(dirname(fileURLToPath(import.meta.url)), "..");
  const workspace = workspaceDir ?? resolve(desktop, "../..");

  const triple = execFileSync("rustc", ["--print", "host-tuple"], {
    cwd: workspace,
    encoding: "utf8",
  }).trim();
  if (!triple) throw new Error("rustc did not return a host target triple");

  execFileSync("cargo", [
    "build", "--release",
    "-p", "float-plugin-sandbox", "--bin", "float-plugin-host",
    "-p", "float-plugin", "--bin", "float-vst3-scanner",
    "-p", "float-desktop", "--bin", "floatctl",
    "-p", MP3_ENCODER_NAME, "--bin", MP3_ENCODER_NAME,
  ], { cwd: workspace, stdio: "inherit" });

  const metadata = JSON.parse(execFileSync("cargo", ["metadata", "--format-version", "1", "--no-deps"], {
    cwd: workspace,
    encoding: "utf8",
  }));
  const source = join(metadata.target_directory, "release");
  const destination = join(desktop, "src-tauri", "binaries");
  const version = JSON.parse(readFileSync(join(desktop, "src-tauri", "tauri.conf.json"), "utf8")).version;
  const extension = platform === "win32" ? ".exe" : "";
  const stagedFiles = [];
  mkdirSync(destination, { recursive: true });

  writeSidecarBundleConfig({ destinationDir: destination, platform });

  for (const name of ["float-plugin-host", "float-vst3-scanner"]) {
    copyFileSync(join(source, `${name}${extension}`), join(destination, `${name}-${triple}${extension}`));
    stagedFiles.push(`${name}-${triple}${extension}`);
  }
  const mp3Encoder = prepareMp3Encoder({
    desktopDir: desktop,
    workspaceDir: workspace,
    releaseDir: source,
    platform,
    targetTriple: triple,
    version,
  });
  stagedFiles.push(`${MP3_ENCODER_NAME}-${triple}${extension}`);

  // floatctl needs no sidecar or resource entry: Tauri bundles every cargo
  // bin target of the app package (observed: Contents/MacOS/floatctl in the
  // macOS .app, floatctl.exe in the Windows MSI File table). Building it here
  // guarantees the bundler picks up a fresh binary for headless agents.
  const floatctlSource = join(source, `floatctl${extension}`);
  if (!existsSync(floatctlSource)) {
    throw new Error(`floatctl missing at ${floatctlSource}; distribution has no headless CLI`);
  }

  // Verify the artifact actually shipped, not a stale build-script marker:
  // the staged scanner answers its own --capabilities report. Required by
  // default; only FLOAT_ALLOW_STUB_VST3=1 packages an explicit stub.
  const stagedScanner = join(destination, `float-vst3-scanner-${triple}${extension}`);
  const bridge = assertVst3BridgeForDistribution(queryScannerCapabilities(stagedScanner));

  const manifestPath = join(destination, "sidecars.manifest.json");
  writeFileSync(manifestPath, JSON.stringify({
    version,
    triple,
    profile: "release",
    vst3_sdk_bridge: bridge.ok && bridge.vst3_sdk_bridge === true,
    vst3_scanner: `binaries/float-vst3-scanner-${triple}${extension}`,
    mp3_encoder: {
      lame_version: LAME_SOURCE.version,
      lame_source_sha256: LAME_SOURCE.sha256,
      smoke_bytes: mp3Encoder.smoke.bytes,
      dynamic_dependencies: mp3Encoder.dependencies,
      macos_minimum_os_versions: mp3Encoder.minimumOsVersions,
      resources: "third-party/lame/",
    },
    floatctl_built: true,
    files: stagedFiles,
    generated_by: "prepare-sidecars.mjs",
  }, null, 2) + "\n", "utf8");

  if (platform === "darwin") {
    const hostBin = join(source, "float-plugin-host");
    // Bundle for Tauri resources (binaries/FloatPluginHost.app)
    createMacHostBundle({
      bundleTargetDir: join(destination, "FloatPluginHost.app"),
      sourceBinaryPath: hostBin,
      version,
    });
    // Bundle for local workspace / target discovery
    createMacHostBundle({
      bundleTargetDir: join(source, "FloatPluginHost.app"),
      sourceBinaryPath: hostBin,
      version,
    });
    for (const bundleTargetDir of [join(destination, "FloatPluginHost.app"), join(source, "FloatPluginHost.app")]) {
      signMacHostBundle({
        bundleTargetDir,
        entitlementsPath: join(desktop, "scripts", "plugin-host.entitlements.plist"),
      });
    }
  }
}

const isMain = process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1]);
if (isMain) {
  prepareSidecars().catch((error) => {
    console.error(`[prepare-sidecars] ${error.message}`);
    process.exitCode = 1;
  });
}
