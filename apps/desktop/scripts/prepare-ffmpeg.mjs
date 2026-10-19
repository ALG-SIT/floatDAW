import { createHash } from "node:crypto";
import { execFileSync, spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const FFMPEG_SOURCES = Object.freeze({
  ffmpeg: Object.freeze({
    version: "9.0.2",
    archive: "ffmpeg-9.0.2.tar.xz",
    url: "https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz",
    sha256: "8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e",
  }),
  lame: Object.freeze({
    version: "3.100",
    archive: "lame-3.100.tar.gz",
    url: "https://downloads.sourceforge.net/project/lame/lame/3.100/lame-3.100.tar.gz",
    sha256: "ddfe36cab873794038ae2c1210557ad34857a4b6bdc515785d1da9e175b1da1e",
  }),
});

export const FFMPEG_REQUIRED_CAPABILITIES = Object.freeze({
  encoders: Object.freeze(["aac", "flac", "libmp3lame"]),
  filters: Object.freeze(["aresample"]),
  muxers: Object.freeze(["adts", "flac", "ipod", "mp3"]),
  decoders: Object.freeze(["pcm_f32le"]),
});
export const FFMPEG_ALLOWED_FILTERS = Object.freeze([
  "aformat", "anull", "aresample", "atrim", "crop", "format", "hflip", "null", "rotate",
  "transpose", "trim", "vflip", "abuffer", "buffer", "abuffersink", "buffersink",
]);
export const FFMPEG_ALLOWED_MUXERS = Object.freeze(["adts", "flac", "ipod", "mp3", "mov"]);

const BUILD_CONFIG_REVISION = 2;
const SCRIPT_PATH = fileURLToPath(import.meta.url);
const COMMAND_MAX_BUFFER_BYTES = 16 * 1024 * 1024;
export const MACOS_DEPLOYMENT_TARGET = "11.0";

export function sha256(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

export function assertSha256(bytes, expected, label) {
  if (!/^[a-f0-9]{64}$/.test(expected ?? "")) {
    throw new Error(`${label} SHA-256 pin is missing or invalid`);
  }
  const actual = sha256(bytes);
  if (actual !== expected) {
    throw new Error(`${label} SHA-256 mismatch: expected ${expected}, got ${actual}`);
  }
  return actual;
}

export async function downloadVerifiedArchive(source, destination, { fetchImpl = fetch } = {}) {
  if (!source.url.startsWith("https://")) throw new Error(`${source.archive} must use HTTPS`);
  mkdirSync(dirname(destination), { recursive: true });
  if (existsSync(destination)) {
    assertSha256(readFileSync(destination), source.sha256, source.archive);
    return destination;
  }

  const response = await fetchImpl(source.url, { redirect: "follow" });
  if (!response.ok) throw new Error(`download failed for ${source.archive}: HTTP ${response.status}`);
  const bytes = Buffer.from(await response.arrayBuffer());
  assertSha256(bytes, source.sha256, source.archive);
  const pending = `${destination}.pending-${process.pid}`;
  writeFileSync(pending, bytes, { flag: "wx" });
  renameSync(pending, destination);
  return destination;
}

export function extractVerifiedArchive(archivePath, sourceRoot, source, { tar = "tar", env = process.env, pathArg = (value) => value, execute = execFileSync } = {}) {
  const sourceDir = join(sourceRoot, `${source.name}-${source.version}`);
  const marker = join(sourceDir, "configure");
  rmSync(sourceDir, { recursive: true, force: true });
  mkdirSync(sourceRoot, { recursive: true });
  execute(tar, ["-xf", pathArg(archivePath), "-C", pathArg(sourceRoot)], { stdio: "inherit", env });
  if (!existsSync(marker)) throw new Error(`${source.name} source archive did not contain ${basename(sourceDir)}/configure`);
  return sourceDir;
}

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

function capabilityNames(output, kind) {
  const names = new Set();
  for (const line of output.split(/\r?\n/)) {
    const row = line.trimStart();
    const pattern = kind === "filters"
      ? /^[TSC.]{2,3}\s+([A-Za-z0-9_]+)\s/
      : kind === "muxers"
        ? /^[D.]?E\s+([A-Za-z0-9_]+)\s/
        : /^[A-Z.]{6}\s+([A-Za-z0-9_]+)\s/;
    const match = row.match(pattern);
    if (match) names.add(match[1]);
  }
  return names;
}

export function validateFfmpegCapabilities({ encoders, filters, muxers, decoders, buildconf, license }) {
  const reports = { encoders, filters, muxers, decoders };
  for (const [kind, required] of Object.entries(FFMPEG_REQUIRED_CAPABILITIES)) {
    const names = capabilityNames(reports[kind], kind);
    const missing = required.filter((name) => !names.has(name));
    if (missing.length > 0) throw new Error(`FFmpeg is missing required ${kind}: ${missing.join(", ")}`);
  }
  for (const [kind, allowed] of Object.entries({
    encoders: FFMPEG_REQUIRED_CAPABILITIES.encoders,
    filters: FFMPEG_ALLOWED_FILTERS,
    muxers: FFMPEG_ALLOWED_MUXERS,
    decoders: FFMPEG_REQUIRED_CAPABILITIES.decoders,
  })) {
    const unexpected = [...capabilityNames(reports[kind], kind)].filter((name) => !allowed.includes(name));
    if (unexpected.length > 0) throw new Error(`FFmpeg has unexpected enabled ${kind}: ${unexpected.join(", ")}`);
  }
  if (!/--disable-gpl\b/.test(buildconf) || /--enable-gpl\b/.test(buildconf)) {
    throw new Error("FFmpeg build configuration does not prove GPL is disabled");
  }
  if (!/--disable-nonfree\b/.test(buildconf) || /--enable-nonfree\b/.test(buildconf)) {
    throw new Error("FFmpeg build configuration does not prove nonfree components are disabled");
  }
  if (!/--disable-version3\b/.test(buildconf) || /--enable-version3\b/.test(buildconf)) {
    throw new Error("FFmpeg build configuration does not prove LGPLv3/GPLv3 components are disabled");
  }
  if (!/GNU Lesser General Public\s+License[\s\S]*?either\s+version 2\.1 of the License,[\s\S]*?any later version/i.test(license)) {
    throw new Error("FFmpeg reports an unexpected license; expected LGPL version 2.1 or later");
  }
  return true;
}

const WINDOWS_SYSTEM_DLL = /^(?:api-ms-win-[a-z0-9-]+|ext-ms-win-[a-z0-9-]+|advapi32|bcrypt|cfgmgr32|comctl32|comdlg32|crypt32|dnsapi|gdi32|imm32|iphlpapi|kernel32|msvcrt|ntdll|ole32|oleaut32|psapi|secur32|setupapi|shell32|shlwapi|user32|ucrtbase|version|winmm|winspool|wintrust|ws2_32|vcruntime[0-9]+)\.dll$/i;

export function validateFfmpegDynamicDependencies(report, platform) {
  const dependencies = platform === "darwin"
    ? [...report.matchAll(/^\s+(\S+)\s+\(compatibility version /gm)].map((match) => match[1])
    : [...report.matchAll(/^\s*DLL Name:\s*(\S+)\s*$/gim)].map((match) => match[1]);
  if (dependencies.length === 0) throw new Error(`could not read ${platform} FFmpeg dynamic dependencies`);
  const external = platform === "darwin"
    ? dependencies.filter((path) => !path.startsWith("/usr/lib/") && !path.startsWith("/System/Library/"))
    : dependencies.filter((name) => !WINDOWS_SYSTEM_DLL.test(name));
  if (external.length > 0) {
    throw new Error(`FFmpeg has non-system dynamic dependencies: ${external.join(", ")}`);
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

export function validateMacMinimumOs(report, expectedVersion = MACOS_DEPLOYMENT_TARGET) {
  const versions = [...report.matchAll(/^\s*minos\s+([0-9]+(?:\.[0-9]+){1,2})\s*$/gm)].map((match) => match[1]);
  if (versions.length === 0) throw new Error("could not read FFmpeg LC_BUILD_VERSION minos from otool -l");
  const tooNew = versions.filter((version) => compareVersions(version, expectedVersion) > 0);
  if (tooNew.length > 0) {
    throw new Error(`FFmpeg minimum macOS version ${tooNew.join(", ")} is newer than ${expectedVersion}`);
  }
  return versions;
}

export function queryAndValidateFfmpeg(binary, { execute = execFileSync } = {}) {
  const reports = {
    encoders: commandOutput(binary, ["-hide_banner", "-encoders"], { execute }),
    filters: commandOutput(binary, ["-hide_banner", "-filters"], { execute }),
    muxers: commandOutput(binary, ["-hide_banner", "-muxers"], { execute }),
    decoders: commandOutput(binary, ["-hide_banner", "-decoders"], { execute }),
    buildconf: commandOutput(binary, ["-hide_banner", "-buildconf"], { execute }),
    license: commandOutput(binary, ["-hide_banner", "-L"], { execute }),
  };
  validateFfmpegCapabilities(reports);
  return reports;
}

export function smokeFfmpegExports(binary, { tempDirectory = tmpdir(), spawn = spawnSync } = {}) {
  const work = join(tempDirectory, `float-ffmpeg-smoke-${process.pid}`);
  mkdirSync(work, { recursive: true });
  const input = Buffer.alloc(48_000 * 2 * 4);
  for (let i = 0; i < input.length / 4; i += 1) input.writeFloatLE(Math.sin((i / 2) * 0.03) * 0.1, i * 4);
  const targets = [
    { name: "flac", args: ["-c:a", "flac", "-af", "aresample=dither_method=triangular:output_sample_bits=16", "-f", "flac"] },
    { name: "mp3", args: ["-c:a", "libmp3lame", "-b:a", "192k", "-f", "mp3"] },
    { name: "m4a", args: ["-c:a", "aac", "-b:a", "192k", "-f", "ipod"] },
    { name: "aac", args: ["-c:a", "aac", "-b:a", "192k", "-f", "adts"] },
  ];
  try {
    for (const target of targets) {
      const output = join(work, `smoke.${target.name}`);
      const result = spawn(binary, [
        "-hide_banner", "-loglevel", "error", "-nostdin",
        "-f", "f32le", "-ar", "48000", "-ac", "2", "-i", "pipe:0",
        "-vn", "-map_metadata", "-1", ...target.args, "-y", output,
      ], { input, encoding: "utf8", windowsHide: true });
      if (result.error || result.status !== 0) {
        const detail = [result.error?.message, result.stderr].filter(Boolean).join("\n");
        throw new Error(`FFmpeg ${target.name} pipe smoke failed: ${detail}`);
      }
      const bytes = readFileSync(output);
      if (bytes.length === 0) throw new Error(`FFmpeg ${target.name} pipe smoke produced an empty file`);
    }
    return targets.map(({ name }) => name);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

function buildCacheIsValid(buildDir, buildKey, platform) {
  const manifestPath = join(buildDir, "build.json");
  const binary = join(buildDir, platform === "win32" ? "ffmpeg.exe" : "ffmpeg");
  if (!existsSync(manifestPath) || !existsSync(binary)) return false;
  try {
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
    return manifest.build_key === buildKey && manifest.binary_sha256 === sha256(readFileSync(binary));
  } catch {
    return false;
  }
}

export function sourcePackage({ desktop, sourceArchives, ffmpegSource, lameSource, buildScript, targetTriple, buildconf, compiler, deploymentTarget }) {
  const packageDir = join(desktop, "src-tauri", "binaries", "ffmpeg-source");
  rmSync(packageDir, { recursive: true, force: true });
  mkdirSync(packageDir, { recursive: true });
  for (const archive of Object.values(sourceArchives)) copyFileSync(archive.path, join(packageDir, archive.spec.archive));
  copyFileSync(join(ffmpegSource, "COPYING.LGPLv2.1"), join(packageDir, "COPYING.LGPLv2.1"));
  copyFileSync(join(ffmpegSource, "LICENSE.md"), join(packageDir, "FFMPEG-LICENSE.md"));
  copyFileSync(join(lameSource, "COPYING"), join(packageDir, "LAME-COPYING"));
  copyFileSync(join(lameSource, "LICENSE"), join(packageDir, "LAME-LICENSE"));
  copyFileSync(buildScript, join(packageDir, "build-ffmpeg.sh"));
  chmodSync(join(packageDir, "build-ffmpeg.sh"), 0o755);
  writeFileSync(join(packageDir, "SHA256SUMS"), [
    `${FFMPEG_SOURCES.ffmpeg.sha256}  ${FFMPEG_SOURCES.ffmpeg.archive}`,
    `${FFMPEG_SOURCES.lame.sha256}  ${FFMPEG_SOURCES.lame.archive}`,
    "",
  ].join("\n"), "utf8");
  writeFileSync(join(packageDir, "BUILDING.txt"), [
    "FFmpeg 9.0.2 / LAME 3.100 のソースとLGPLライセンス",
    "",
    `対象: ${targetTriple}`,
    `コンパイラ: ${compiler}`,
    `macOS最低対応バージョン: ${deploymentTarget ?? "対象外"}`,
    "ビルドスクリプト: build-ffmpeg.sh <source-root> <build-root> <target-triple> <platform>",
    "1. ソースアーカイブのSHA-256を確認する。macOSは shasum -a 256 -c SHA256SUMS、MSYS2は sha256sum -c SHA256SUMS を実行する。",
    "2. 2つのアーカイブを同じsource rootへ展開する。ディレクトリ名は ffmpeg-9.0.2 と lame-3.100 にする。",
    "   例: mkdir -p ../sources && tar -xf ffmpeg-9.0.2.tar.xz -C ../sources && tar -xf lame-3.100.tar.gz -C ../sources",
    "3. 必要なツールは bash、make、Cコンパイラ、pkgconf/pkg-config、tar、xz対応である。",
    "   WindowsではMSYS2 UCRT64を使い、MSYSTEM=UCRT64、UCRT64とusr/binを含むPATH、CC=gcc、PKG_CONFIG=pkgconfを設定する。",
    "LAMEのconfigureには --disable-shared --enable-static --disable-frontend --disable-decoder を渡す。Windowsクロスビルドではコンパイラprefixから --host も設定する。",
    "FFmpegは ffmpeg、pcm_f32le decoder/demuxer、aac/flac/libmp3lame encoder、adts/flac/ipod/mp3 muxer、aresample、file/pipe protocolを明示的に有効にする。",
    "ffmpeg CLIが内部処理に必要なfilterと、ipod出力用のmov muxerも選択する。",
    "GPL、version 3、nonfree componentは無効にする。",
    "macOSではMACOSX_DEPLOYMENT_TARGET=11.0を設定し、LAMEとFFmpegのcompile/linkへ -mmacosx-version-min=11.0 を渡す。",
    "",
    "再ビルド例（手順2の後、ソースパッケージのディレクトリで実行する）:",
    "Apple Silicon: FLOAT_MACOS_DEPLOYMENT_TARGET=11.0 bash ./build-ffmpeg.sh ../sources ../build aarch64-apple-darwin darwin",
    "Intel Mac: FLOAT_MACOS_DEPLOYMENT_TARGET=11.0 bash ./build-ffmpeg.sh ../sources ../build x86_64-apple-darwin darwin",
    "Windows MSYS2 UCRT64: CC=gcc PKG_CONFIG=pkgconf bash ./build-ffmpeg.sh ../sources ../build x86_64-pc-windows-msvc win32",
    "",
    "実際のFFmpeg build configuration:",
    buildconf.trim(),
    "",
    "ソースアーカイブとライセンス文書はこのディレクトリに含まれる。",
    "",
  ].join("\n"), "utf8");
  return packageDir;
}

export function windowsMsysContext({ platform = process.platform, env = process.env, exists = existsSync } = {}) {
  const root = env.MSYS2_LOCATION;
  if (platform !== "win32") return { bash: "bash", env, cygpath: "cygpath" };
  if (!root) throw new Error("MSYS2_LOCATION is required for Windows FFmpeg packaging (MSYS2 UCRT64)");
  const required = [
    join(root, "usr", "bin", "bash.exe"),
    join(root, "usr", "bin", "cygpath.exe"),
    join(root, "usr", "bin", "tar.exe"),
    join(root, "usr", "bin", "make.exe"),
    join(root, "ucrt64", "bin", "gcc.exe"),
    join(root, "ucrt64", "bin", "pkgconf.exe"),
  ];
  const missing = required.filter((path) => !exists(path));
  if (missing.length > 0) throw new Error(`MSYS2 UCRT64 is incomplete; missing: ${missing.join(", ")}`);
  const binPath = [join(root, "ucrt64", "bin"), join(root, "usr", "bin"), env.PATH].filter(Boolean).join(";");
  return {
    bash: join(root, "usr", "bin", "bash.exe"),
    cygpath: join(root, "usr", "bin", "cygpath.exe"),
    env: { ...env, PATH: binPath, MSYSTEM: "UCRT64", MINGW_PREFIX: "/ucrt64", MSYSTEM_PREFIX: "/ucrt64" },
  };
}

function msysPath(path, context, execute) {
  return String(execute(context.cygpath, ["-u", path], { encoding: "utf8", env: context.env })).trim();
}

function compilerCommand(platform) {
  if (platform === "win32" && process.platform === "win32" && process.env.MSYS2_LOCATION) {
    if (!process.env.CC || process.env.CC === "gcc") {
      return join(process.env.MSYS2_LOCATION, "ucrt64", "bin", "gcc.exe");
    }
    return process.env.CC;
  }
  if (process.env.CC) return process.env.CC;
  return platform === "darwin" ? "cc" : "gcc";
}

function verifyDynamicDependencies(binary, platform, execute = execFileSync) {
  if (platform === "darwin") {
    return validateFfmpegDynamicDependencies(commandOutput("otool", ["-L", binary], { execute }), platform);
  }
  let objdump = process.env.OBJDUMP;
  if (!objdump && process.platform === "win32" && process.env.MSYS2_LOCATION) {
    objdump = join(process.env.MSYS2_LOCATION, "ucrt64", "bin", "objdump.exe");
  }
  if (!objdump && process.env.CC?.endsWith("-gcc")) objdump = `${process.env.CC.slice(0, -3)}objdump`;
  objdump ??= "objdump";
  return validateFfmpegDynamicDependencies(commandOutput(objdump, ["-p", binary], { execute }), platform);
}

export async function prepareFfmpeg({
  desktopDir,
  workspaceDir,
  platform = process.platform,
  targetTriple,
  cacheRoot,
  execute = execFileSync,
  fetchImpl = fetch,
} = {}) {
  if (!desktopDir || !workspaceDir || !targetTriple) {
    throw new Error("prepareFfmpeg requires desktopDir, workspaceDir, and rust targetTriple");
  }
  if (!(["darwin", "win32"].includes(platform))) {
    throw new Error(`FFmpeg bundling supports macOS and Windows targets, received ${platform}`);
  }

  const hostWindowsBuild = platform === "win32" && process.platform === "win32";
  const msys = hostWindowsBuild ? windowsMsysContext() : { bash: "bash", env: process.env, cygpath: "cygpath" };
  const pathArg = (path) => hostWindowsBuild ? msysPath(path, msys, execute) : path;
  const tar = hostWindowsBuild ? join(process.env.MSYS2_LOCATION, "usr", "bin", "tar.exe") : "tar";
  const compiler = compilerCommand(platform);
  const compilerInfo = commandOutput(compiler, ["--version"], { execute }).split(/\r?\n/, 1)[0];
  const deploymentTarget = platform === "darwin" ? MACOS_DEPLOYMENT_TARGET : "not applicable";

  const cache = resolve(cacheRoot ?? join(workspaceDir, "target", "ffmpeg-build-cache"));
  const downloadsDir = join(cache, "downloads");
  const sourceRoot = join(cache, "sources");
  const sourceArchives = {};
  for (const [name, spec] of Object.entries(FFMPEG_SOURCES)) {
    const path = await downloadVerifiedArchive(spec, join(downloadsDir, spec.archive), { fetchImpl });
    sourceArchives[name] = { path, spec };
  }

  const extractionOptions = { tar, env: msys.env, pathArg, execute };
  const ffmpegSource = extractVerifiedArchive(sourceArchives.ffmpeg.path, sourceRoot, { name: "ffmpeg", version: FFMPEG_SOURCES.ffmpeg.version }, extractionOptions);
  const lameSource = extractVerifiedArchive(sourceArchives.lame.path, sourceRoot, { name: "lame", version: FFMPEG_SOURCES.lame.version }, extractionOptions);
  const targetBuildDir = join(cache, "build", targetTriple);
  const buildScript = join(dirname(SCRIPT_PATH), "build-ffmpeg.sh");
  const buildKey = sha256(JSON.stringify({
    revision: BUILD_CONFIG_REVISION,
    ffmpeg: FFMPEG_SOURCES.ffmpeg.sha256,
    lame: FFMPEG_SOURCES.lame.sha256,
    targetTriple,
    platform,
    deploymentTarget,
    compilerCommand: compiler,
    compiler: compilerInfo,
    buildScript: sha256(readFileSync(buildScript)),
  }));
  if (!buildCacheIsValid(targetBuildDir, buildKey, platform)) {
    mkdirSync(targetBuildDir, { recursive: true });
    const buildEnv = platform === "darwin"
      ? { ...msys.env, FLOAT_MACOS_DEPLOYMENT_TARGET: deploymentTarget }
      : msys.env;
    execute(msys.bash, [
      pathArg(buildScript), pathArg(sourceRoot), pathArg(join(cache, "build")), targetTriple, platform,
    ], { cwd: workspaceDir, stdio: "inherit", env: buildEnv });
    const builtBinary = join(targetBuildDir, platform === "win32" ? "ffmpeg.exe" : "ffmpeg");
    if (!existsSync(builtBinary)) throw new Error(`FFmpeg build did not produce ${builtBinary}`);
    chmodSync(builtBinary, 0o755);
    writeFileSync(join(targetBuildDir, "build.json"), JSON.stringify({
      build_key: buildKey,
      binary_sha256: sha256(readFileSync(builtBinary)),
      target_triple: targetTriple,
      platform,
      compiler_command: compiler,
    }, null, 2) + "\n", "utf8");
  }

  const builtBinary = join(targetBuildDir, platform === "win32" ? "ffmpeg.exe" : "ffmpeg");
  if (platform !== process.platform) {
    throw new Error(`cannot run ${platform} FFmpeg on ${process.platform}; build and validate on the target platform`);
  }
  const reports = queryAndValidateFfmpeg(builtBinary, { execute });
  const dependencies = verifyDynamicDependencies(builtBinary, platform, execute);
  const minimumOsVersions = platform === "darwin"
    ? validateMacMinimumOs(commandOutput("otool", ["-l", builtBinary], { execute }), deploymentTarget)
    : [];
  const smokeExports = smokeFfmpegExports(builtBinary);
  const buildManifestPath = join(targetBuildDir, "build.json");
  const buildManifest = JSON.parse(readFileSync(buildManifestPath, "utf8"));
  Object.assign(buildManifest, {
    compiler: compilerInfo,
    compilerCommand: compiler,
    buildconf: reports.buildconf,
    dynamic_dependencies: dependencies,
    macos_minimum_os_versions: minimumOsVersions,
    verified_exports: smokeExports,
  });
  writeFileSync(buildManifestPath, JSON.stringify(buildManifest, null, 2) + "\n", "utf8");

  const destinationDir = join(desktopDir, "src-tauri", "binaries");
  mkdirSync(destinationDir, { recursive: true });
  const sidecar = join(destinationDir, `ffmpeg-${targetTriple}${platform === "win32" ? ".exe" : ""}`);
  copyFileSync(builtBinary, sidecar);
  chmodSync(sidecar, 0o755);
  sourcePackage({
    desktop: desktopDir,
    sourceArchives,
    ffmpegSource,
    lameSource,
    buildScript,
    targetTriple,
    buildconf: reports.buildconf,
    compiler: compilerInfo,
    deploymentTarget,
  });
  return { sidecar, targetTriple, smokeExports };
}

const isMain = process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1]);
if (isMain) {
  const desktopDir = resolve(dirname(SCRIPT_PATH), "..");
  const workspaceDir = resolve(desktopDir, "../..");
  const targetTriple = execFileSync("rustc", ["--print", "host-tuple"], { encoding: "utf8" }).trim();
  prepareFfmpeg({ desktopDir, workspaceDir, targetTriple }).then((result) => {
    console.log(`[prepare-ffmpeg] ${result.sidecar}`);
    console.log(`[prepare-ffmpeg] verified pipe exports: ${result.smokeExports.join(", ")}`);
  }).catch((error) => {
    console.error(`[prepare-ffmpeg] ${error.message}`);
    process.exitCode = 1;
  });
}
