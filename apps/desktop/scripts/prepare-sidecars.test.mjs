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
import {
  FFMPEG_SOURCES,
  assertSha256,
  downloadVerifiedArchive,
  validateFfmpegCapabilities,
  validateFfmpegDynamicDependencies,
  windowsMsysContext,
  queryAndValidateFfmpeg,
  validateMacMinimumOs,
  MACOS_DEPLOYMENT_TARGET,
  sourcePackage,
  extractVerifiedArchive,
} from "./prepare-ffmpeg.mjs";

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
      externalBin: ["binaries/float-plugin-host", "binaries/float-vst3-scanner", "binaries/ffmpeg"],
      resources: {
        "factory/": "factory/",
        "binaries/ffmpeg-source/": "third-party/ffmpeg/",
      },
      macOS: { files: { "Helpers/FloatPluginHost.app": "binaries/FloatPluginHost.app" } },
    },
  });
});

test("generateSidecarBundleConfig excludes macOS code for non-darwin platforms", () => {
  for (const plat of ["win32", "linux", "freebsd", "openbsd"]) {
    const config = generateSidecarBundleConfig(plat);
    assert.deepEqual(config, {
      bundle: {
        externalBin: ["binaries/float-plugin-host", "binaries/float-vst3-scanner", "binaries/ffmpeg"],
        resources: {
          "factory/": "factory/",
          "binaries/ffmpeg-source/": "third-party/ffmpeg/",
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
        externalBin: ["binaries/float-plugin-host", "binaries/float-vst3-scanner", "binaries/ffmpeg"],
        resources: {
          "factory/": "factory/",
          "binaries/ffmpeg-source/": "third-party/ffmpeg/",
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

test("FFmpeg sources are pinned to official HTTPS releases and known SHA-256 values", () => {
  assert.equal(FFMPEG_SOURCES.ffmpeg.url, "https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz");
  assert.equal(FFMPEG_SOURCES.ffmpeg.sha256, "8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e");
  assert.equal(FFMPEG_SOURCES.lame.url, "https://downloads.sourceforge.net/project/lame/lame/3.100/lame-3.100.tar.gz");
  assert.equal(FFMPEG_SOURCES.lame.sha256, "ddfe36cab873794038ae2c1210557ad34857a4b6bdc515785d1da9e175b1da1e");
  assert.throws(() => assertSha256(Buffer.from("wrong"), FFMPEG_SOURCES.ffmpeg.sha256, "fixture"), /SHA-256 mismatch/);
});

test("FFmpeg source download requires HTTPS and verifies bytes before writing cache", async () => {
  const root = mkdtempSync(join(tmpdir(), "float-ffmpeg-download-"));
  try {
    const archiveBytes = Buffer.from("verified fixture archive");
    const source = {
      archive: "fixture.tar.gz",
      url: "https://example.invalid/fixture.tar.gz",
      sha256: createHash("sha256").update(archiveBytes).digest("hex"),
    };
    const destination = join(root, "cache", source.archive);
    const result = await downloadVerifiedArchive(source, destination, {
      fetchImpl: async (url, options) => {
        assert.equal(url, source.url);
        assert.deepEqual(options, { redirect: "follow" });
        return { ok: true, arrayBuffer: async () => archiveBytes };
      },
    });
    assert.equal(result, destination);
    assert.deepEqual(readFileSync(destination), archiveBytes);
    await assert.rejects(downloadVerifiedArchive({ ...source, sha256: "0".repeat(64) }, destination), /SHA-256 mismatch/);
    await assert.rejects(downloadVerifiedArchive({ ...source, url: "http://example.invalid/archive" }, join(root, "plain.tar.gz")), /must use HTTPS/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("FFmpeg capability check fails closed unless required codecs, filters, muxers and LGPL flags are present", () => {
  const reports = {
    encoders: " A..... aac AAC (Advanced Audio Coding)\n A..... flac FLAC\n A..... libmp3lame libmp3lame MP3",
    filters: " .. aresample A->A resample audio\n .. aformat A->A format\n .. null ..",
    muxers: " E adts ADTS AAC\n E flac raw FLAC\n E ipod iPod H.264 MP4\n E mp3 MP3\n E mov QuickTime / MOV",
    decoders: " A..... pcm_f32le PCM 32-bit floating-point little-endian",
    buildconf: " --disable-gpl --disable-nonfree --disable-version3",
    license: "ffmpeg is free software; you can redistribute it and/or\nmodify it under the terms of the GNU Lesser General Public\nLicense as published by the Free Software Foundation; either\nversion 2.1 of the License, or (at your option) any later version.",
  };
  assert.equal(validateFfmpegCapabilities(reports), true);
  assert.throws(() => validateFfmpegCapabilities({ ...reports, filters: " ... anull null audio" }), /missing required filters: aresample/);
  assert.throws(() => validateFfmpegCapabilities({ ...reports, filters: `${reports.filters}\n .. drawtext V->V` }), /unexpected enabled filters: drawtext/);
  assert.throws(() => validateFfmpegCapabilities({ ...reports, muxers: `${reports.muxers}\n E matroska Matroska` }), /unexpected enabled muxers: matroska/);
  assert.throws(() => validateFfmpegCapabilities({ ...reports, buildconf: " --enable-gpl --disable-nonfree --disable-version3" }), /GPL is disabled/);
  assert.throws(() => validateFfmpegCapabilities({ ...reports, buildconf: " --disable-gpl --enable-nonfree --disable-version3" }), /nonfree components are disabled/);
  assert.throws(() => validateFfmpegCapabilities({ ...reports, license: "GPL version 3" }), /unexpected license/);
});

test("FFmpeg command output captures large Windows PE inspection reports", () => {
  const reports = {
    "-encoders": " A..... aac AAC\n A..... flac FLAC\n A..... libmp3lame MP3",
    "-filters": " .. aresample A->A",
    "-muxers": " E adts AAC\n E flac FLAC\n E ipod iPod\n E mp3 MP3",
    "-decoders": " A..... pcm_f32le PCM 32-bit float",
    "-buildconf": " --disable-gpl --disable-nonfree --disable-version3",
    "-L": "GNU Lesser General Public\nLicense; either\nversion 2.1 of the License, or any later version",
  };
  const calls = [];
  queryAndValidateFfmpeg("ffmpeg.exe", {
    execute: (_binary, args, options) => {
      calls.push({ args, options });
      return reports[args[1]];
    },
  });
  assert.equal(calls.length, 6);
  for (const { options } of calls) assert.equal(options.maxBuffer, 16 * 1024 * 1024);
});

test("FFmpeg dynamic dependencies are restricted to operating system libraries", () => {
  const mac = "\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0, current version 1.0.0)\n\t/System/Library/Frameworks/CoreFoundation.framework/Versions/A/CoreFoundation (compatibility version 1.0.0, current version 1.0.0)";
  assert.equal(validateFfmpegDynamicDependencies(mac, "darwin").length, 2);
  assert.throws(() => validateFfmpegDynamicDependencies(`${mac}\n\t/opt/homebrew/lib/libmp3lame.dylib (compatibility version 1.0.0, current version 1.0.0)`, "darwin"), /non-system dynamic dependencies/);
  const windows = "DLL Name: KERNEL32.dll\nDLL Name: bcrypt.dll\nDLL Name: api-ms-win-crt-runtime-l1-1-0.dll";
  assert.equal(validateFfmpegDynamicDependencies(windows, "win32").length, 3);
  assert.throws(() => validateFfmpegDynamicDependencies(`${windows}\nDLL Name: libwinpthread-1.dll`, "win32"), /non-system dynamic dependencies/);
});

test("Windows packaging selects MSYS2 UCRT64 tools and preserves the existing path", () => {
  const original = { PATH: "C:\\Windows\\System32", MSYS2_LOCATION: "C:\\msys64", KEEP: "value" };
  const context = windowsMsysContext({ platform: "win32", env: original, exists: () => true });
  const normalize = (path) => path.replaceAll("\\", "/");
  assert.equal(normalize(context.bash), "C:/msys64/usr/bin/bash.exe");
  assert.equal(normalize(context.cygpath), "C:/msys64/usr/bin/cygpath.exe");
  assert.ok(normalize(context.env.PATH).startsWith("C:/msys64/ucrt64/bin;C:/msys64/usr/bin;"));
  assert.ok(context.env.PATH.endsWith(original.PATH));
  assert.equal(context.env.MSYSTEM, "UCRT64");
  assert.equal(context.env.MINGW_PREFIX, "/ucrt64");
  assert.equal(original.PATH, "C:\\Windows\\System32", "the caller environment must remain unchanged");
  assert.throws(() => windowsMsysContext({ platform: "win32", env: { PATH: original.PATH } }), /MSYS2_LOCATION is required/);
  assert.throws(() => windowsMsysContext({ platform: "win32", env: original, exists: (path) => path.endsWith("gcc.exe") }), /MSYS2 UCRT64 is incomplete/);
  assert.deepEqual(windowsMsysContext({ platform: "darwin", env: original }), { bash: "bash", env: original, cygpath: "cygpath" });
});

test("macOS FFmpeg minimum OS matches the app deployment target and rejects newer binaries", () => {
  assert.equal(MACOS_DEPLOYMENT_TARGET, "11.0");
  assert.deepEqual(validateMacMinimumOs("Load command 1\n cmd LC_BUILD_VERSION\n minos 11.0\n sdk 15.0\n"), ["11.0"]);
  assert.deepEqual(validateMacMinimumOs("minos 10.15\nminos 11.0\n"), ["10.15", "11.0"]);
  assert.throws(() => validateMacMinimumOs("minos 26.2\n"), /newer than 11.0/);
  assert.throws(() => validateMacMinimumOs("no build version load command"), /could not read/);
});

test("FFmpeg source package is rebuilt cleanly with both licenses and reproducible build instructions", () => {
  const root = mkdtempSync(join(tmpdir(), "float-ffmpeg-source-package-"));
  try {
    const desktop = join(root, "desktop");
    const source = join(root, "sources");
    const ffmpeg = join(source, "ffmpeg-9.0.2");
    const lame = join(source, "lame-3.100");
    mkdirSync(ffmpeg, { recursive: true });
    mkdirSync(lame, { recursive: true });
    for (const [path, contents] of [
      [join(ffmpeg, "COPYING.LGPLv2.1"), "ffmpeg LGPL"],
      [join(ffmpeg, "LICENSE.md"), "ffmpeg license"],
      [join(lame, "COPYING"), "lame copyright"],
      [join(lame, "LICENSE"), "lame license"],
    ]) writeFileSync(path, contents);
    const archives = {
      ffmpeg: { path: join(root, "ffmpeg-9.0.2.tar.xz"), spec: FFMPEG_SOURCES.ffmpeg },
      lame: { path: join(root, "lame-3.100.tar.gz"), spec: FFMPEG_SOURCES.lame },
    };
    for (const archive of Object.values(archives)) writeFileSync(archive.path, "archive");
    const buildScript = join(root, "build-ffmpeg.sh");
    writeFileSync(buildScript, "#!/bin/sh\n");
    const packageDir = join(desktop, "src-tauri", "binaries", "ffmpeg-source");
    mkdirSync(packageDir, { recursive: true });
    writeFileSync(join(packageDir, "stale-from-older-version.txt"), "remove me");
    sourcePackage({
      desktop,
      sourceArchives: archives,
      ffmpegSource: ffmpeg,
      lameSource: lame,
      buildScript,
      targetTriple: "aarch64-apple-darwin",
      buildconf: "--disable-gpl --disable-version3 --disable-nonfree",
      compiler: "Apple clang 17",
      deploymentTarget: MACOS_DEPLOYMENT_TARGET,
    });
    assert.equal(existsSync(join(packageDir, "stale-from-older-version.txt")), false);
    assert.equal(readFileSync(join(packageDir, "FFMPEG-LICENSE.md"), "utf8"), "ffmpeg license");
    // NTFSにはPOSIXの実行ビットがない。MSYS2のbashへスクリプトを渡すため、Windowsでは検査しない。
    if (process.platform !== "win32") assert.ok((statSync(join(packageDir, "build-ffmpeg.sh")).mode & 0o111) > 0);
    const instructions = readFileSync(join(packageDir, "BUILDING.txt"), "utf8");
    assert.match(instructions, /shasum -a 256 -c SHA256SUMS/);
    assert.match(instructions, /sha256sum -c SHA256SUMS/);
    assert.match(instructions, /MSYS2 UCRT64/);
    assert.match(instructions, /MACOSX_DEPLOYMENT_TARGET=11\.0/);
    assert.match(instructions, /x86_64-apple-darwin/);
    assert.match(instructions, /aarch64-apple-darwin/);
    assert.match(instructions, /--host/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("Windows archive extraction uses the configured MSYS2 tar and converted paths", () => {
  const root = mkdtempSync(join(tmpdir(), "float-ffmpeg-extract-"));
  try {
    const sourceRoot = join(root, "sources");
    const archivePath = join(root, "ffmpeg-9.0.2.tar.xz");
    writeFileSync(archivePath, "archive fixture");
    const calls = [];
    const result = extractVerifiedArchive(archivePath, sourceRoot, { name: "ffmpeg", version: "9.0.2" }, {
      tar: "C:/msys64/usr/bin/tar.exe",
      env: { MSYSTEM: "UCRT64" },
      pathArg: (path) => `/converted/${path.split(/[\\/]/).at(-1)}`,
      execute: (tar, args, options) => {
        calls.push({ tar, args, options });
        mkdirSync(join(sourceRoot, "ffmpeg-9.0.2"), { recursive: true });
        writeFileSync(join(sourceRoot, "ffmpeg-9.0.2", "configure"), "fixture");
      },
    });
    assert.equal(result, join(sourceRoot, "ffmpeg-9.0.2"));
    assert.equal(calls[0].tar, "C:/msys64/usr/bin/tar.exe");
    assert.deepEqual(calls[0].args, ["-xf", `/converted/${archivePath.split(/[\\/]/).at(-1)}`, "-C", "/converted/sources"]);
    assert.equal(calls[0].options.env.MSYSTEM, "UCRT64");
  } finally { rmSync(root, { recursive: true, force: true }); }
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
