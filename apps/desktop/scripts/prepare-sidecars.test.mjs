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
  stagedRuntimeNames,
  generateSidecarBundleConfig,
  writeSidecarBundleConfig,
  findMsvcRedistDir,
  MSVC_RUNTIME_DLLS,
  WINDOWS_APP_DLLS,
  queryScannerCapabilities,
  assertVst3BridgeForDistribution,
} from "./prepare-sidecars.mjs";
import {
  LAME_SOURCE,
  MACOS_DEPLOYMENT_TARGET,
  peImportedDlls,
  smokeMp3Encoder,
  validateDynamicDependencies,
  validateMacMinimumOs,
  writeLameSourcePackage,
} from "./prepare-mp3-encoder.mjs";

const productVersion = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8")).version;

function assertPlistVersion(plist, version) {
  for (const key of ["CFBundleVersion", "CFBundleShortVersionString"]) {
    assert.ok(plist.includes(`<key>${key}</key>\n    <string>${version}</string>`), `${key} must be ${version}`);
  }
}

for (const [label, options, expected] of [
  ["current product version by default", {}, productVersion],
  ["explicit version override", { version: "9.8.7" }, "9.8.7"],
]) {
  test(`generateMacInfoPlist uses ${label}`, () => {
    assertPlistVersion(generateMacInfoPlist(options), expected);
    if (label === "current product version by default") {
      assertPlistVersion(generateMacInfoPlist(), expected);
    }
  });

  test(`createMacHostBundle uses ${label}`, () => {
    const root = mkdtempSync(join(tmpdir(), "sidecar-version-test-"));
    try {
      const sourceBinaryPath = join(root, "float-plugin-host");
      writeFileSync(sourceBinaryPath, "host");
      const { plistPath } = createMacHostBundle({
        bundleTargetDir: join(root, "FloatPluginHost.app"),
        sourceBinaryPath,
        ...options,
      });
      assertPlistVersion(readFileSync(plistPath, "utf8"), expected);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
}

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
      externalBin: ["binaries/float-plugin-host", "binaries/float-vst3-scanner", "binaries/float-mp3-encoder"],
      resources: {
        "factory/": "factory/",
        "binaries/lame-source/": "third-party/lame/",
        "../../../crates/float-alac/LICENSE-MIT": "third-party/alac/LICENSE-MIT",
        "../../../crates/float-alac/LICENSE-APACHE": "third-party/alac/LICENSE-APACHE",
      },
      macOS: { files: { "Helpers/FloatPluginHost.app": "binaries/FloatPluginHost.app" } },
    },
  });
});

test("generateSidecarBundleConfig ships DirectML and the C++ runtime next to the Windows exe only", () => {
  const win = generateSidecarBundleConfig("win32").bundle.resources;
  for (const dll of ["DirectML.dll", "msvcp140.dll", "msvcp140_1.dll", "vcruntime140.dll", "vcruntime140_1.dll"]) {
    assert.equal(win[`binaries/${dll}`], dll);
    assert.equal(generateSidecarBundleConfig("darwin").bundle.resources[`binaries/${dll}`], undefined);
  }
});

test("findMsvcRedistDir picks the newest redist that has every runtime DLL", () => {
  const msvc = join("VS", "VC", "Redist", "MSVC");
  const files = new Set([
    join("PF", "Microsoft Visual Studio", "Installer", "vswhere.exe"),
    msvc,
    ...["14.38.1", "14.44.35112"].flatMap((v) => [join(msvc, v, "x64"), ...MSVC_RUNTIME_DLLS.map((d) => join(msvc, v, "x64", "Microsoft.VC143.CRT", d))]),
    join(msvc, "14.50.1", "x64"), // newest, but without the CRT folder
  ]);
  const dirs = {
    [msvc]: ["14.38.1", "14.44.35112", "14.50.1", "v143"],
    [join(msvc, "14.38.1", "x64")]: ["Microsoft.VC143.CRT"],
    [join(msvc, "14.44.35112", "x64")]: ["Microsoft.VC143.CRT", "Microsoft.VC143.OpenMP"],
    [join(msvc, "14.50.1", "x64")]: [],
  };
  const found = findMsvcRedistDir({
    env: { "ProgramFiles(x86)": "PF" },
    execute: () => "VS\r\n",
    exists: (path) => files.has(path),
    list: (path) => dirs[path] ?? [],
  });
  assert.equal(found, join(msvc, "14.44.35112", "x64", "Microsoft.VC143.CRT"));
  assert.throws(() => findMsvcRedistDir({ env: {}, exists: () => false, list: () => [] }), /redist DLLs not found/);
});

test("bundled third-party license sources exist", () => {
  const srcTauri = new URL("../src-tauri/", import.meta.url);
  for (const source of Object.keys(generateSidecarBundleConfig("darwin").bundle.resources)) {
    if (source.startsWith("binaries/")) continue; // generated during packaging
    assert.ok(existsSync(new URL(source, srcTauri)), `${source} is missing`);
  }
});

test("stage float-headless only for Linux and keep desktop platforms unchanged", () => {
  const common = ["float-plugin-host", "float-vst3-scanner"];
  for (const platform of ["linux", "darwin", "win32"]) {
    const expected = platform === "linux" ? [...common, "float-headless"] : common;
    assert.deepEqual(stagedRuntimeNames(platform), expected);
    assert.deepEqual(generateSidecarBundleConfig(platform).bundle.externalBin,
      [...expected, "float-mp3-encoder"].map((name) => `binaries/${name}`));
  }
});

test("generateSidecarBundleConfig excludes macOS code for non-darwin platforms", () => {
  for (const plat of ["win32", "linux", "freebsd", "openbsd"]) {
    const config = generateSidecarBundleConfig(plat);
    assert.deepEqual(config, {
      bundle: {
        externalBin: ["binaries/float-plugin-host", "binaries/float-vst3-scanner",
          ...(plat === "linux" ? ["binaries/float-headless"] : []), "binaries/float-mp3-encoder"],
        resources: {
          "factory/": "factory/",
          "binaries/lame-source/": "third-party/lame/",
        "../../../crates/float-alac/LICENSE-MIT": "third-party/alac/LICENSE-MIT",
        "../../../crates/float-alac/LICENSE-APACHE": "third-party/alac/LICENSE-APACHE",
          ...(plat === "win32" ? Object.fromEntries(WINDOWS_APP_DLLS.map((dll) => [`binaries/${dll}`, dll])) : {}),
        },
      },
    }, `platform ${plat} must exclude macOS bundles`);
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
        externalBin: ["binaries/float-plugin-host", "binaries/float-vst3-scanner", "binaries/float-mp3-encoder"],
        resources: {
          "factory/": "factory/",
          "binaries/lame-source/": "third-party/lame/",
        "../../../crates/float-alac/LICENSE-MIT": "third-party/alac/LICENSE-MIT",
        "../../../crates/float-alac/LICENSE-APACHE": "third-party/alac/LICENSE-APACHE",
        },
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
  // WindowsではNode.jsのjoinが区切りを`\`にするため、区切りを揃えて比較する。
  assert.equal(helperSign.args[helperSign.args.indexOf("--entitlements") + 1].replaceAll("\\", "/"), "/workspace/apps/desktop/scripts/plugin-host.entitlements.plist");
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

test("vendored LAME records the official archive it was taken from", () => {
  assert.equal(LAME_SOURCE.url, "https://downloads.sourceforge.net/project/lame/lame/3.100/lame-3.100.tar.gz");
  assert.equal(LAME_SOURCE.sha256, "ddfe36cab873794038ae2c1210557ad34857a4b6bdc515785d1da9e175b1da1e");
  const vendorNote = readFileSync(new URL("../../../crates/float-mp3-encoder/vendor/README.md", import.meta.url), "utf8");
  assert.ok(vendorNote.includes(LAME_SOURCE.sha256));
});

test("MP3 encoder dynamic dependencies are restricted to operating system libraries", () => {
  const mac = "binary:\n\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0, current version 1351.0.0)\n\t/System/Library/Frameworks/CoreFoundation.framework/Versions/A/CoreFoundation (compatibility version 150.0.0, current version 2420.0.0)";
  assert.equal(validateDynamicDependencies(mac, "darwin").length, 2);
  assert.throws(() => validateDynamicDependencies(`${mac}\n\t/opt/homebrew/lib/libmp3lame.dylib (compatibility version 1.0.0, current version 1.0.0)`, "darwin"), /non-system dynamic dependencies/);
  const windows = "DLL Name: KERNEL32.dll\nDLL Name: VCRUNTIME140.dll\nDLL Name: api-ms-win-crt-runtime-l1-1-0.dll";
  assert.equal(validateDynamicDependencies(windows, "win32").length, 3);
  assert.throws(() => validateDynamicDependencies(`${windows}\nDLL Name: libmp3lame-0.dll`, "win32"), /non-system dynamic dependencies/);
  assert.throws(() => validateDynamicDependencies("", "darwin"), /could not read/);
});

test("PE import reader lists the DLLs of a minimal PE32+ executable", () => {
  const bytes = Buffer.alloc(0x400);
  bytes.writeUInt16LE(0x5a4d, 0);
  bytes.writeUInt32LE(0x80, 0x3c);
  bytes.writeUInt32LE(0x00004550, 0x80);
  bytes.writeUInt16LE(1, 0x86); // one section
  bytes.writeUInt16LE(240, 0x94); // PE32+ optional header size
  const optional = 0x98;
  bytes.writeUInt16LE(0x20b, optional);
  bytes.writeUInt32LE(0x1000, optional + 112 + 8); // import directory RVA
  const section = optional + 240;
  bytes.writeUInt32LE(0x200, section + 8); // virtual size
  bytes.writeUInt32LE(0x1000, section + 12); // virtual address
  bytes.writeUInt32LE(0x200, section + 16); // raw size
  bytes.writeUInt32LE(0x200, section + 20); // raw offset
  bytes.writeUInt32LE(0x1100, 0x200 + 12);
  bytes.writeUInt32LE(0x1110, 0x200 + 20 + 12);
  bytes.write("KERNEL32.dll\0", 0x300, "latin1");
  bytes.write("VCRUNTIME140.dll\0", 0x310, "latin1");
  assert.deepEqual(peImportedDlls(bytes), ["KERNEL32.dll", "VCRUNTIME140.dll"]);
  assert.throws(() => peImportedDlls(Buffer.from("not a pe file at all, just text....................................")), /MZ header/);
});

test("macOS MP3 encoder minimum OS matches the app deployment target and rejects newer binaries", () => {
  assert.deepEqual(validateMacMinimumOs("cmd LC_BUILD_VERSION\n minos 11.0\n sdk 15.0"), ["11.0"]);
  assert.equal(MACOS_DEPLOYMENT_TARGET, "11.0");
  assert.throws(() => validateMacMinimumOs(" minos 14.0\n"), /newer than 11.0/);
  assert.throws(() => validateMacMinimumOs("no build version"), /could not read/);
});

test("MP3 smoke export requires a 320 kbit/s stream that starts with a LAME tag", () => {
  const root = mkdtempSync(join(tmpdir(), "float-mp3-smoke-test-"));
  const fakeSpawn = (bytes) => (_binary, args) => {
    writeFileSync(args[args.indexOf("--output") + 1], bytes);
    return { status: 0, stderr: "" };
  };
  const header = Buffer.from([0xff, 0xfb, 0xe4, 0x64]);
  const tag = Buffer.concat([header, Buffer.alloc(32), Buffer.from("Info"), Buffer.alloc(100), Buffer.from("LAME3.100")]);
  try {
    assert.deepEqual(smokeMp3Encoder("encoder", { tempDirectory: root, spawn: fakeSpawn(tag) }), { bytes: tag.length });
    const lowRate = Buffer.from(tag);
    lowRate[2] = 0x94;
    assert.throws(() => smokeMp3Encoder("encoder", { tempDirectory: root, spawn: fakeSpawn(lowRate) }), /320 kbit\/s/);
    const untagged = Buffer.concat([header, Buffer.alloc(200)]);
    assert.throws(() => smokeMp3Encoder("encoder", { tempDirectory: root, spawn: fakeSpawn(untagged) }), /LAME tag/);
    assert.throws(
      () => smokeMp3Encoder("encoder", { tempDirectory: root, spawn: () => ({ status: 1, stderr: "MP3 cannot encode" }) }),
      /smoke export failed: MP3 cannot encode/,
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("LAME source package holds a standalone encoder crate, both licenses, and build instructions", () => {
  const root = mkdtempSync(join(tmpdir(), "float-lame-source-package-"));
  try {
    const workspace = join(root, "workspace");
    const crate = join(workspace, "crates", "float-mp3-encoder");
    for (const [path, content] of [
      [join(crate, "build.rs"), "fn main() {}"],
      [join(crate, "csrc", "config.h"), "/* config */"],
      [join(crate, "src", "main.rs"), "fn main() {}"],
      [join(crate, "vendor", "lame-3.100", "COPYING"), "LAME LGPL"],
      [join(crate, "vendor", "lame-3.100", "LICENSE"), "LAME license"],
      [join(crate, "COPYING.LGPLv2.1"), "LGPL 2.1"],
    ]) {
      mkdirSync(join(path, ".."), { recursive: true });
      writeFileSync(path, content);
    }
    const desktop = join(root, "desktop");
    const stale = join(desktop, "src-tauri", "binaries", "lame-source", "stale.txt");
    mkdirSync(join(stale, ".."), { recursive: true });
    writeFileSync(stale, "stale");

    const packageDir = writeLameSourcePackage({
      desktop,
      workspace,
      version: "0.1.0",
      ccVersion: "1.2.63",
      targetTriple: "aarch64-apple-darwin",
    });

    assert.equal(existsSync(stale), false);
    assert.equal(readFileSync(join(packageDir, "LAME-COPYING"), "utf8"), "LAME LGPL");
    assert.equal(readFileSync(join(packageDir, "LAME-LICENSE"), "utf8"), "LAME license");
    assert.equal(readFileSync(join(packageDir, "COPYING.LGPLv2.1"), "utf8"), "LGPL 2.1");
    assert.equal(readFileSync(join(packageDir, "float-mp3-encoder", "vendor", "lame-3.100", "COPYING"), "utf8"), "LAME LGPL");
    const manifest = readFileSync(join(packageDir, "float-mp3-encoder", "Cargo.toml"), "utf8");
    assert.match(manifest, /^\[workspace\]$/m);
    assert.match(manifest, /cc = "=1\.2\.63"/);
    assert.doesNotMatch(manifest, /workspace = true|float-media/);
    const building = readFileSync(join(packageDir, "BUILDING.txt"), "utf8");
    assert.ok(building.includes(LAME_SOURCE.sha256));
    assert.ok(building.includes("cargo build --release"));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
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
