import { execFileSync, spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";

/// The LAME release vendored in crates/float-mp3-encoder/vendor, with the
/// checksum of the official archive it was taken from.
export const LAME_SOURCE = Object.freeze({
  version: "3.100",
  archive: "lame-3.100.tar.gz",
  url: "https://downloads.sourceforge.net/project/lame/lame/3.100/lame-3.100.tar.gz",
  sha256: "ddfe36cab873794038ae2c1210557ad34857a4b6bdc515785d1da9e175b1da1e",
});

export const MP3_ENCODER_NAME = "float-mp3-encoder";
export const MACOS_DEPLOYMENT_TARGET = "11.0";
const COMMAND_MAX_BUFFER_BYTES = 16 * 1024 * 1024;

function commandOutput(binary, args, { execute = execFileSync } = {}) {
  try {
    return String(execute(binary, args, {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
      maxBuffer: COMMAND_MAX_BUFFER_BYTES,
    }));
  } catch (error) {
    const detail = [error.stdout, error.stderr, error.message].filter(Boolean).join("\n");
    throw new Error(`${basename(binary)} ${args.join(" ")} failed: ${detail}`);
  }
}

const WINDOWS_SYSTEM_DLL = /^(?:api-ms-win-[a-z0-9-]+|ext-ms-win-[a-z0-9-]+|advapi32|bcrypt|bcryptprimitives|cfgmgr32|comctl32|comdlg32|crypt32|dnsapi|gdi32|imm32|iphlpapi|kernel32|msvcrt|ntdll|ole32|oleaut32|psapi|secur32|setupapi|shell32|shlwapi|user32|userenv|ucrtbase|version|winmm|winspool|wintrust|ws2_32|vcruntime[0-9]+)\.dll$/i;

/// Accepts only operating-system libraries, so the encoder runs on a machine
/// without developer tools or a separately installed LAME.
export function validateDynamicDependencies(report, platform, label = MP3_ENCODER_NAME) {
  const dependencies = platform === "darwin"
    ? [...report.matchAll(/^\s+(\S+)\s+\(compatibility version /gm)].map((match) => match[1])
    : [...report.matchAll(/^\s*DLL Name:\s*(\S+)\s*$/gim)].map((match) => match[1]);
  if (dependencies.length === 0) throw new Error(`could not read ${platform} ${label} dynamic dependencies`);
  const external = platform === "darwin"
    ? dependencies.filter((path) => !path.startsWith("/usr/lib/") && !path.startsWith("/System/Library/"))
    : dependencies.filter((name) => !WINDOWS_SYSTEM_DLL.test(name));
  if (external.length > 0) {
    throw new Error(`${label} has non-system dynamic dependencies: ${external.join(", ")}`);
  }
  return dependencies;
}

function compareVersions(left, right) {
  const a = left.split(".").map(Number);
  const b = right.split(".").map(Number);
  for (let index = 0; index < Math.max(a.length, b.length); index += 1) {
    const delta = (a[index] ?? 0) - (b[index] ?? 0);
    if (delta !== 0) return Math.sign(delta);
  }
  return 0;
}

export function validateMacMinimumOs(report, expectedVersion = MACOS_DEPLOYMENT_TARGET, label = MP3_ENCODER_NAME) {
  const versions = [...report.matchAll(/^\s*minos\s+([0-9]+(?:\.[0-9]+){1,2})\s*$/gm)].map((match) => match[1]);
  if (versions.length === 0) throw new Error(`could not read ${label} LC_BUILD_VERSION minos from otool -l`);
  const tooNew = versions.filter((version) => compareVersions(version, expectedVersion) > 0);
  if (tooNew.length > 0) {
    throw new Error(`${label} minimum macOS version ${tooNew.join(", ")} is newer than ${expectedVersion}`);
  }
  return versions;
}

/// Encodes one second of stereo float PCM and checks the MPEG frame header and LAME tag.
export function smokeMp3Encoder(binary, { tempDirectory = tmpdir(), spawn = spawnSync } = {}) {
  const work = join(tempDirectory, `float-mp3-smoke-${process.pid}`);
  mkdirSync(work, { recursive: true });
  const input = Buffer.alloc(48_000 * 2 * 4);
  for (let i = 0; i < input.length / 4; i += 1) input.writeFloatLE(Math.sin((i / 2) * 0.03) * 0.1, i * 4);
  const output = join(work, "smoke.mp3");
  try {
    const result = spawn(binary, ["--sample-rate", "48000", "--channels", "2", "--output", output], {
      input,
      encoding: "utf8",
      windowsHide: true,
    });
    if (result.error || result.status !== 0) {
      const detail = [result.error?.message, result.stderr].filter(Boolean).join("\n");
      throw new Error(`${MP3_ENCODER_NAME} smoke export failed: ${detail}`);
    }
    const bytes = readFileSync(output);
    // MPEG-1 Layer III sync word, 320 kbit/s (bitrate index 14).
    if (bytes.length < 4 || bytes[0] !== 0xff || (bytes[1] & 0xfe) !== 0xfa || bytes[2] >> 4 !== 14) {
      throw new Error(`${MP3_ENCODER_NAME} smoke export is not a 320 kbit/s MPEG-1 Layer III stream`);
    }
    const head = bytes.subarray(0, 1024).toString("latin1");
    if (!head.includes("Info") || !head.includes("LAME")) {
      throw new Error(`${MP3_ENCODER_NAME} smoke export lacks the LAME tag that records encoder delay`);
    }
    return { bytes: bytes.length };
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

/// Writes the LGPL corresponding source: a standalone copy of the encoder crate
/// with the vendored LAME sources, the licenses, and build instructions.
export function writeLameSourcePackage({ desktop, workspace, version, ccVersion, targetTriple }) {
  const crate = join(workspace, "crates", MP3_ENCODER_NAME);
  const packageDir = join(desktop, "src-tauri", "binaries", "lame-source");
  rmSync(packageDir, { recursive: true, force: true });
  const source = join(packageDir, MP3_ENCODER_NAME);
  mkdirSync(source, { recursive: true });
  for (const entry of ["build.rs", "csrc", "src", "vendor", "COPYING.LGPLv2.1"]) {
    cpSync(join(crate, entry), join(source, entry), { recursive: true });
  }
  // The workspace manifest inherits fields and declares workspace-only test
  // dependencies; the copy needs a manifest that builds on its own.
  writeFileSync(join(source, "Cargo.toml"), [
    "[package]",
    `name = "${MP3_ENCODER_NAME}"`,
    `version = "${version}"`,
    'edition = "2024"',
    'license = "LGPL-2.1-or-later"',
    'build = "build.rs"',
    "",
    "[[bin]]",
    `name = "${MP3_ENCODER_NAME}"`,
    'path = "src/main.rs"',
    "",
    "[build-dependencies]",
    `cc = "=${ccVersion}"`,
    "",
    "[workspace]",
    "",
  ].join("\n"), "utf8");
  copyFileSync(join(crate, "COPYING.LGPLv2.1"), join(packageDir, "COPYING.LGPLv2.1"));
  copyFileSync(join(crate, "vendor", "lame-3.100", "COPYING"), join(packageDir, "LAME-COPYING"));
  copyFileSync(join(crate, "vendor", "lame-3.100", "LICENSE"), join(packageDir, "LAME-LICENSE"));
  writeFileSync(join(packageDir, "BUILDING.txt"), [
    `LAME ${LAME_SOURCE.version} と float-mp3-encoder のソースとLGPLライセンス`,
    "",
    "Float DAWのMP3書き出しは、LAMEを静的リンクした実行ファイル float-mp3-encoder を別プロセスとして起動する。",
    "float-mp3-encoder/ はこの実行ファイルの完全なソースであり、LGPL-2.1-or-later で配布する。",
    `vendor/lame-3.100 は LAME の公式配布 ${LAME_SOURCE.archive}（SHA-256 ${LAME_SOURCE.sha256}）`,
    `${LAME_SOURCE.url} からエンコーダー部分を変更せずに取り出したものである。`,
    "",
    `梱包時の対象: ${targetTriple}`,
    "",
    "再ビルド手順:",
    "1. Rust（rustup）とCコンパイラ（macOSはXcode Command Line Tools、WindowsはVisual Studio Build Tools）を用意する。",
    "2. float-mp3-encoder ディレクトリで cargo build --release を実行する。",
    "   改変したLAMEを使う場合は vendor/lame-3.100 を置き換えてから実行する。",
    `3. target/release/${MP3_ENCODER_NAME}（Windowsでは .exe）を、Float DAWの本体と同じディレクトリの同名ファイルと置き換える。`,
    "   macOSではアプリの Contents/MacOS、Windowsではインストール先のディレクトリにある。",
    "",
  ].join("\n"), "utf8");
  return packageDir;
}

/// Lists the DLLs a PE executable imports, read from its import directory.
///
/// Reading the file directly avoids depending on dumpbin or objdump being on
/// PATH in the packaging environment.
export function peImportedDlls(bytes) {
  const fail = (reason) => { throw new Error(`not a readable PE executable: ${reason}`); };
  if (bytes.length < 0x40 || bytes.readUInt16LE(0) !== 0x5a4d) fail("missing MZ header");
  const pe = bytes.readUInt32LE(0x3c);
  if (pe + 24 > bytes.length || bytes.readUInt32LE(pe) !== 0x00004550) fail("missing PE signature");
  const sectionCount = bytes.readUInt16LE(pe + 6);
  const optionalSize = bytes.readUInt16LE(pe + 20);
  const optional = pe + 24;
  const magic = bytes.readUInt16LE(optional);
  const directories = magic === 0x20b ? optional + 112 : magic === 0x10b ? optional + 96 : fail("unknown optional header");
  const importRva = bytes.readUInt32LE(directories + 8);
  if (importRva === 0) return [];
  const sections = [];
  for (let index = 0; index < sectionCount; index += 1) {
    const header = optional + optionalSize + index * 40;
    sections.push({
      address: bytes.readUInt32LE(header + 12),
      size: Math.max(bytes.readUInt32LE(header + 8), bytes.readUInt32LE(header + 16)),
      offset: bytes.readUInt32LE(header + 20),
    });
  }
  const fileOffset = (rva) => {
    const section = sections.find(({ address, size }) => rva >= address && rva < address + size);
    return section ? rva - section.address + section.offset : fail(`RVA ${rva} outside sections`);
  };
  const names = [];
  for (let descriptor = fileOffset(importRva); ; descriptor += 20) {
    if (descriptor + 20 > bytes.length) fail("truncated import directory");
    const nameRva = bytes.readUInt32LE(descriptor + 12);
    if (nameRva === 0) break;
    const start = fileOffset(nameRva);
    const end = bytes.indexOf(0, start);
    names.push(bytes.toString("latin1", start, end));
  }
  return names;
}

function verifyDynamicDependencies(binary, platform, execute) {
  if (platform === "darwin") {
    return validateDynamicDependencies(commandOutput("otool", ["-L", binary], { execute }), platform);
  }
  if (platform === "win32") {
    const report = peImportedDlls(readFileSync(binary)).map((name) => `DLL Name: ${name}`).join("\n");
    return validateDynamicDependencies(report, platform);
  }
  return [];
}

/// Copies the release encoder into the Tauri sidecar directory after checking it.
export function prepareMp3Encoder({
  desktopDir,
  workspaceDir,
  releaseDir,
  platform = process.platform,
  targetTriple,
  version,
  execute = execFileSync,
}) {
  const extension = platform === "win32" ? ".exe" : "";
  const built = join(releaseDir, `${MP3_ENCODER_NAME}${extension}`);
  if (!existsSync(built)) throw new Error(`${MP3_ENCODER_NAME} missing at ${built}`);
  const dependencies = verifyDynamicDependencies(built, platform, execute);
  const minimumOsVersions = platform === "darwin"
    ? validateMacMinimumOs(commandOutput("otool", ["-l", built], { execute }))
    : [];
  const smoke = smokeMp3Encoder(built);

  const destination = join(desktopDir, "src-tauri", "binaries");
  mkdirSync(destination, { recursive: true });
  const sidecar = join(destination, `${MP3_ENCODER_NAME}-${targetTriple}${extension}`);
  copyFileSync(built, sidecar);
  chmodSync(sidecar, 0o755);

  const lock = readFileSync(join(workspaceDir, "Cargo.lock"), "utf8");
  const ccVersion = lock.match(/\[\[package\]\]\nname = "cc"\nversion = "([^"]+)"/)?.[1];
  if (!ccVersion) throw new Error("Cargo.lock does not pin the cc build dependency");
  writeLameSourcePackage({ desktop: desktopDir, workspace: workspaceDir, version, ccVersion, targetTriple });
  return { sidecar, dependencies, minimumOsVersions, smoke };
}
