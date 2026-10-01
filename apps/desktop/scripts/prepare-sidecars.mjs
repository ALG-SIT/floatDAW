import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export function generateMacInfoPlist({
  bundleIdentifier = "com.floatdaw.plugin-host",
  executableName = "float-plugin-host",
  bundleName = "FloatPluginHost",
  bundleDisplayName = "Float Plugin Host",
  version = "0.1.0",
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
  version = "0.1.0",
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
    externalBin: ["binaries/float-plugin-host", "binaries/float-vst3-scanner"],
  };
  if (platform === "darwin") {
    // Nested code belongs in Helpers, not in the data-resource directory.
    bundle.macOS = {
      files: { "Helpers/FloatPluginHost.app": "binaries/FloatPluginHost.app" },
    };
  }
  return { bundle };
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

export function prepareSidecars({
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
  ], { cwd: workspace, stdio: "inherit" });

  const metadata = JSON.parse(execFileSync("cargo", ["metadata", "--format-version", "1", "--no-deps"], {
    cwd: workspace,
    encoding: "utf8",
  }));
  const source = join(metadata.target_directory, "release");
  const destination = join(desktop, "src-tauri", "binaries");
  const version = JSON.parse(readFileSync(join(desktop, "src-tauri", "tauri.conf.json"), "utf8")).version;
  const extension = platform === "win32" ? ".exe" : "";
  mkdirSync(destination, { recursive: true });

  writeSidecarBundleConfig({ destinationDir: destination, platform });

  for (const name of ["float-plugin-host", "float-vst3-scanner"]) {
    copyFileSync(join(source, `${name}${extension}`), join(destination, `${name}-${triple}${extension}`));
  }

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
  prepareSidecars();
}
