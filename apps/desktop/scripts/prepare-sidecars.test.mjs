import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  createMacHostBundle,
  generateMacInfoPlist,
  generateSidecarBundleConfig,
  writeSidecarBundleConfig,
} from "./prepare-sidecars.mjs";

test("generateMacInfoPlist produces valid Info.plist with LSUIElement=true and independent bundle identifier", () => {
  const plist = generateMacInfoPlist({
    bundleIdentifier: "com.floatdaw.plugin-host",
    executableName: "float-plugin-host",
    bundleName: "FloatPluginHost",
    bundleDisplayName: "Float Plugin Host",
    version: "0.1.0",
  });

  assert.ok(plist.includes("<key>LSUIElement</key>\n    <true/>"), "must contain LSUIElement true");
  assert.ok(
    plist.includes("<key>CFBundleIdentifier</key>\n    <string>com.floatdaw.plugin-host</string>"),
    "must contain independent CFBundleIdentifier"
  );
  assert.ok(
    plist.includes("<key>CFBundleExecutable</key>\n    <string>float-plugin-host</string>"),
    "must specify executable float-plugin-host"
  );
  assert.ok(
    plist.includes("<key>CFBundleName</key>\n    <string>FloatPluginHost</string>"),
    "must specify CFBundleName"
  );
  assert.ok(
    plist.includes("<key>CFBundleDisplayName</key>\n    <string>Float Plugin Host</string>"),
    "must specify CFBundleDisplayName"
  );
  assert.ok(
    plist.includes("<key>CFBundlePackageType</key>\n    <string>APPL</string>"),
    "package type must be APPL"
  );
});

test("createMacHostBundle creates executable bundle with permissions and valid Info.plist", () => {
  const tempDir = mkdtempSync(join(tmpdir(), "sidecar-test-"));
  try {
    const sourceBinPath = join(tempDir, "mock-float-plugin-host");
    writeFileSync(sourceBinPath, "#!/bin/sh\necho host\n", { mode: 0o755 });

    const bundleTargetDir = join(tempDir, "FloatPluginHost.app");
    const { plistPath, targetBinPath } = createMacHostBundle({
      bundleTargetDir,
      sourceBinaryPath: sourceBinPath,
      bundleIdentifier: "com.floatdaw.plugin-host",
      version: "0.1.0",
    });

    assert.equal(readFileSync(targetBinPath, "utf8"), "#!/bin/sh\necho host\n");
    const binStat = statSync(targetBinPath);
    // Verify executable bits are set (0o755 or at least 0o111)
    assert.ok((binStat.mode & 0o111) > 0, "executable bits must be set");

    const plistContent = readFileSync(plistPath, "utf8");
    assert.ok(plistContent.includes("<key>LSUIElement</key>\n    <true/>"));
    assert.ok(plistContent.includes("com.floatdaw.plugin-host"));

    // Verify idempotency (can be called repeatedly without throwing)
    assert.doesNotThrow(() => {
      createMacHostBundle({
        bundleTargetDir,
        sourceBinaryPath: sourceBinPath,
        bundleIdentifier: "com.floatdaw.plugin-host",
        version: "0.1.0",
      });
    });
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
});

test("generateSidecarBundleConfig generates sidecars and Helpers mapping for darwin", () => {
  const darwinConfig = generateSidecarBundleConfig("darwin");
  assert.deepEqual(darwinConfig, {
    bundle: {
      externalBin: ["binaries/float-plugin-host", "binaries/float-vst3-scanner"],
      macOS: { files: { "Helpers/FloatPluginHost.app": "binaries/FloatPluginHost.app" } },
    },
  });
});

test("generateSidecarBundleConfig excludes macOS code for non-darwin platforms", () => {
  for (const plat of ["win32", "linux", "freebsd", "openbsd"]) {
    const config = generateSidecarBundleConfig(plat);
    assert.deepEqual(config, { bundle: { externalBin: ["binaries/float-plugin-host", "binaries/float-vst3-scanner"] } }, `platform ${plat} must exclude macOS bundles`);
  }
});

test("writeSidecarBundleConfig creates valid sidecars.bundle.conf.json on disk for each platform", () => {
  const tempDir = mkdtempSync(join(tmpdir(), "bundle-config-test-"));
  try {
    // Darwin writes valid resources mapping
    const darwinResult = writeSidecarBundleConfig({
      destinationDir: join(tempDir, "darwin-binaries"),
      platform: "darwin",
    });
    const darwinParsed = JSON.parse(readFileSync(darwinResult.configPath, "utf8"));
    assert.deepEqual(darwinParsed, {
      bundle: {
        externalBin: ["binaries/float-plugin-host", "binaries/float-vst3-scanner"],
        macOS: { files: { "Helpers/FloatPluginHost.app": "binaries/FloatPluginHost.app" } },
      },
    });

    // Win32 writes empty config JSON
    const winResult = writeSidecarBundleConfig({
      destinationDir: join(tempDir, "win32-binaries"),
      platform: "win32",
    });
    const winParsed = JSON.parse(readFileSync(winResult.configPath, "utf8"));
    assert.deepEqual(winParsed, generateSidecarBundleConfig("win32"));

    // Linux writes empty config JSON
    const linuxResult = writeSidecarBundleConfig({
      destinationDir: join(tempDir, "linux-binaries"),
      platform: "linux",
    });
    const linuxParsed = JSON.parse(readFileSync(linuxResult.configPath, "utf8"));
    assert.deepEqual(linuxParsed, generateSidecarBundleConfig("linux"));
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
});

test("helper is signed before verification, with timestamp only for a signing identity", async () => {
  const { signMacHostBundle } = await import("./prepare-sidecars.mjs");
  for (const identity of ["-", "Developer ID Application: Test"]) {
    const calls = [];
    signMacHostBundle({ bundleTargetDir: "/tmp/FloatPluginHost.app", entitlementsPath: "/tmp/host.plist", identity, execute: (...args) => calls.push(args) });
    assert.equal(calls.length, 2);
    assert.equal(calls[0][0], "codesign");
    assert.ok(calls[0][1].includes("runtime"));
    assert.equal(calls[0][1].includes("--timestamp"), identity !== "-");
    assert.deepEqual(calls[1][1], ["--verify", "--deep", "--strict", "/tmp/FloatPluginHost.app"]);
  }
});
