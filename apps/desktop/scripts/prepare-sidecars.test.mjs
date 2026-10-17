import { createHash } from "node:crypto";
import { assertFreshGuiBuild, createGuiBundle, recordGuiBuild, signGuiBundle } from "./launch-gui.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  createMacHostBundle,
  generateMacInfoPlist,
  generateSidecarBundleConfig,
  writeSidecarBundleConfig,
  queryScannerCapabilities,
  assertVst3BridgeForDistribution,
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
    assert.ok(binStat.isFile(), "bundle executable must be a regular file");
    // Windows stat does not expose POSIX executable bits. Keep this assertion on
    // the Unix hosts that build and execute macOS bundles.
    if (process.platform !== "win32") {
      assert.ok((binStat.mode & 0o111) > 0, "executable bits must be set");
    }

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

test("only the plugin helper receives the unsigned executable memory entitlement", () => {
  const helperEntitlementsPath = new URL("./plugin-host.entitlements.plist", import.meta.url);
  const helperEntitlements = readFileSync(helperEntitlementsPath, "utf8");
  assert.match(helperEntitlements, /<key>com\.apple\.security\.cs\.disable-library-validation<\/key>\s*<true\/>/);
  assert.match(helperEntitlements, /<key>com\.apple\.security\.cs\.allow-unsigned-executable-memory<\/key>\s*<true\/>/);

  const mainEntitlementsPath = new URL("./main-app.entitlements.plist", import.meta.url);
  const mainEntitlements = readFileSync(mainEntitlementsPath, "utf8");
  assert.match(mainEntitlements, /<key>com\.apple\.security\.cs\.disable-library-validation<\/key>\s*<true\/>/);
  assert.doesNotMatch(mainEntitlements, /com\.apple\.security\.cs\.allow-unsigned-executable-memory/);

  const tauriConfigPath = new URL("../src-tauri/tauri.conf.json", import.meta.url);
  const tauriConfig = JSON.parse(readFileSync(tauriConfigPath, "utf8"));
  const configuredEntitlements = new URL(
    tauriConfig.bundle.macOS.entitlements,
    tauriConfigPath,
  );
  assert.equal(configuredEntitlements.pathname, mainEntitlementsPath.pathname);
  assert.ok(existsSync(configuredEntitlements), "Tauri must use the main-app entitlement plist");

  const calls = [];
  signGuiBundle({
    bundle: "/tmp/FloatDAW.app",
    helper: "/tmp/FloatDAW.app/Contents/Helpers/FloatPluginHost.app",
    desktopDir: "/workspace/apps/desktop",
    execute: (command, args) => calls.push({ command, args }),
  });

  const helperSign = calls.find(({ args }) => args.includes("--entitlements"));
  assert.ok(helperSign, "the helper must be signed with its dedicated entitlements");
  assert.equal(helperSign.args[helperSign.args.indexOf("--entitlements") + 1], "/workspace/apps/desktop/scripts/plugin-host.entitlements.plist");
  const mainSign = calls.find(({ args }) => args.at(-1) === "/tmp/FloatDAW.app" && args.includes("--sign"));
  assert.ok(mainSign, "the main application must be signed");
  assert.equal(mainSign.args.includes("--entitlements"), false, "the main application must not receive helper entitlements");
});


test("GUI development bundle owns main and helper identities with source provenance", () => {
  const root = mkdtempSync(join(tmpdir(), "float-gui-bundle-"));
  try {
    const desktopDir = join(root, "desktop");
    const profileDir = join(root, "profile");
    mkdirSync(join(desktopDir, "src-tauri/icons"), { recursive: true });
    mkdirSync(profileDir);
    writeFileSync(join(desktopDir, "src-tauri/tauri.conf.json"), JSON.stringify({ version: "0.1.0" }));
    writeFileSync(join(desktopDir, "src-tauri/icons/icon.icns"), "icon");
    for (const name of ["float-desktop", "float-plugin-host", "float-vst3-scanner"]) writeFileSync(join(profileDir, name), name, { mode: 0o755 });
    const result = createGuiBundle({ profileDir, desktopDir });
    assert.equal(readFileSync(result.executable, "utf8"), "float-desktop");
    const main = readFileSync(join(result.bundle, "Contents/Info.plist"), "utf8");
    assert.ok(main.includes("com.floatdaw.desktop.development"));
    assert.ok(main.includes("<key>LSUIElement</key>\n    <false/>"));
    const helper = readFileSync(join(result.helper, "Contents/Info.plist"), "utf8");
    assert.ok(helper.includes("com.floatdaw.plugin-host"));
    assert.ok(helper.includes("<key>LSUIElement</key>\n    <true/>"));
    assert.ok(helper.includes(createHash("sha256").update("float-plugin-host").digest("hex")));
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("each GUI launch copies and signs a fresh generation without changing earlier executable inodes", () => {
  const workspace = mkdtempSync(join(tmpdir(), "float-gui-generation-"));
  try {
    const desktopDir = join(workspace, "desktop");
    const profileDir = join(workspace, "profile");
    mkdirSync(join(desktopDir, "src-tauri/icons"), { recursive: true });
    mkdirSync(profileDir);
    writeFileSync(join(desktopDir, "src-tauri/tauri.conf.json"), JSON.stringify({ version: "0.1.0" }));
    writeFileSync(join(desktopDir, "src-tauri/icons/icon.icns"), "icon");
    for (const name of ["float-desktop", "floatctl", "float-plugin-host", "float-vst3-scanner"]) writeFileSync(join(profileDir, name), name);
    const options = { workspace, profileDir };
    recordGuiBuild(options);
    const calls = [];
    const fakeCodesign = (command, args) => {
      assert.equal(command, "codesign");
      calls.push(args);
      if (args.includes("--sign")) {
        const bundle = args.at(-1);
        const executable = join(bundle, "Contents/MacOS", bundle.endsWith("FloatPluginHost.app") ? "float-plugin-host" : "float-desktop");
        writeFileSync(executable, `${readFileSync(executable, "utf8")} fake signature`);
      }
    };
    const first = createGuiBundle({ profileDir, desktopDir });
    signGuiBundle({ ...first, desktopDir, execute: fakeCodesign });
    const paths = [first.executable, join(first.helper, "Contents/MacOS/float-plugin-host"),
      join(first.bundle, "Contents/MacOS/float-vst3-scanner"), join(first.bundle, "Contents/Info.plist"),
      join(first.helper, "Contents/Info.plist")];
    const snapshot = () => paths.map(path => ({ inode: statSync(path).ino, bytes: readFileSync(path).toString("hex") }));
    const before = snapshot();
    // Same raw fingerprint, as on --no-build: still allocate a new generation.
    assertFreshGuiBuild(options);
    const second = createGuiBundle({ profileDir, desktopDir });
    signGuiBundle({ ...second, desktopDir, execute: fakeCodesign });
    assert.notEqual(first.bundle, second.bundle);
    assert.notEqual(first.helper, second.helper);
    assert.deepEqual(snapshot(), before);
    assertFreshGuiBuild(options);
    assert.equal(calls.length, 8);
    assert.deepEqual(calls.slice(4).map(args => args.at(-1)), [second.helper, second.helper, second.bundle, second.bundle]);
  } finally { rmSync(workspace, { recursive: true, force: true }); }
});


test("GUI no-build rejects missing fingerprints, mixed helpers and edited source", () => {
  const workspace = mkdtempSync(join(tmpdir(), "gui-freshness-"));
  const profileDir = join(workspace, "target/release");
  const options = { workspace, profileDir };
  try {
    mkdirSync(profileDir, { recursive: true });
    mkdirSync(join(workspace, "crates/plugin/src"), { recursive: true });
    writeFileSync(join(workspace, "crates/plugin/src/lib.rs"), "source-v1");
    for (const name of ["float-desktop", "floatctl", "float-plugin-host", "float-vst3-scanner"]) writeFileSync(join(profileDir, name), name);
    assert.throws(() => assertFreshGuiBuild(options), /without --no-build/);
    recordGuiBuild(options);
    assert.doesNotThrow(() => assertFreshGuiBuild(options));
    writeFileSync(join(profileDir, "float-plugin-host"), "old-helper");
    assert.throws(() => assertFreshGuiBuild(options), /stale/);
    writeFileSync(join(profileDir, "float-plugin-host"), "float-plugin-host");
    assert.doesNotThrow(() => assertFreshGuiBuild(options));
    writeFileSync(join(workspace, "crates/plugin/src/lib.rs"), "source-v2");
    assert.throws(() => assertFreshGuiBuild(options), /stale/);
    mkdirSync(join(workspace, "apps/desktop/public"), { recursive: true });
    for (const file of ["vite.config.ts", "index.html", "tsconfig.app.json", "public/icon.svg"]) {
      recordGuiBuild(options);
      writeFileSync(join(workspace, "apps/desktop", file), "changed frontend build input");
      assert.throws(() => assertFreshGuiBuild(options), /stale/, file);
    }
  } finally { rmSync(workspace, { recursive: true, force: true }); }
});

test("queryScannerCapabilities parses the actual scanner capability report", () => {
  const stub = (output) => () => output;
  assert.deepEqual(
    queryScannerCapabilities("/tmp/scanner", {
      execute: stub('{"schema_version":1,"vst3_sdk_bridge":true}'),
    }),
    { ok: true, vst3_sdk_bridge: true, raw: { schema_version: 1, vst3_sdk_bridge: true } },
  );
  const bridgeless = queryScannerCapabilities("/tmp/scanner", {
    execute: stub('{"schema_version":1,"vst3_sdk_bridge":false}'),
  });
  assert.equal(bridgeless.ok, true);
  assert.equal(bridgeless.vst3_sdk_bridge, false);
  assert.equal(
    queryScannerCapabilities("/tmp/scanner", { execute: stub("not json") }).ok,
    false,
  );
  assert.equal(
    queryScannerCapabilities("/tmp/scanner", { execute: stub('{"schema_version":1}') }).ok,
    false,
  );
  assert.equal(
    queryScannerCapabilities("/tmp/scanner", { execute: stub('{"vst3_sdk_bridge":"yes"}') }).ok,
    false,
  );
  const failed = queryScannerCapabilities("/tmp/scanner", {
    execute: () => { throw new Error("spawn ENOENT"); },
  });
  assert.equal(failed.ok, false);
  assert.ok(failed.reason.includes("ENOENT"));
});

test("assertVst3BridgeForDistribution requires the bridge unless explicitly allowed", () => {
  const bridged = { ok: true, vst3_sdk_bridge: true, raw: { schema_version: 1 } };
  assert.doesNotThrow(() => assertVst3BridgeForDistribution(bridged, { allowStub: false }));
  const stub = { ok: true, vst3_sdk_bridge: false, raw: { schema_version: 1 } };
  assert.throws(
    () => assertVst3BridgeForDistribution(stub, { allowStub: false }),
    /vst3_sdk_bridge=false/,
  );
  assert.doesNotThrow(() => assertVst3BridgeForDistribution(stub, { allowStub: true }));
  const unverifiable = { ok: false, reason: "scanner --capabilities failed: spawn ENOENT" };
  assert.throws(
    () => assertVst3BridgeForDistribution(unverifiable, { allowStub: false }),
    /unverifiable/,
  );
  assert.doesNotThrow(() => assertVst3BridgeForDistribution(unverifiable, { allowStub: true }));
});
