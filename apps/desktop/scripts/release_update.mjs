// Signs the packages of one release and writes `latest.json`, or checks a published one.
// See docs/app_updates.md. Never uploads anything.
import { spawnSync } from "node:child_process";
import { createHash, createPublicKey, verify as verifyEd25519 } from "node:crypto";
import { existsSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const desktop = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const REPOSITORY = "https://github.com/ALG-SIT/floatDAW";

/// Must match `asset_name` in src-tauri/src/app_update.rs.
export function assetNames(version) {
  return {
    "darwin-aarch64": `Float.DAW_${version}_aarch64.app.tar.gz`,
    "windows-x86_64": `Float.DAW_${version}_x64-setup.exe`,
    "linux-x86_64-deb": `Float.DAW_${version}_amd64.deb`,
    "linux-x86_64-portable": `float-daw-${version}-linux-amd64.tar.gz`,
  };
}

const envelope = (value) => Buffer.from(value.trim(), "base64").toString("utf8").trim().split(/\r?\n/);

/// Minisign verification of the prehashed format that the Tauri CLI writes.
export function verifySignature(bytes, signature, publicKey, name) {
  const key = Buffer.from(envelope(publicKey)[1] ?? "", "base64");
  const [, main = "", comment = "", global = ""] = envelope(signature);
  const signed = Buffer.from(main, "base64");
  const prefix = "trusted comment: ";
  if (key.length !== 42 || signed.length !== 74 || !comment.startsWith(prefix)) return false;
  if (signed.subarray(0, 2).toString() !== "ED" || !signed.subarray(2, 10).equals(key.subarray(2, 10))) return false;
  const spki = createPublicKey({
    key: Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), key.subarray(10)]),
    format: "der", type: "spki",
  });
  const trusted = comment.slice(prefix.length);
  const digest = createHash("blake2b512").update(bytes).digest();
  return verifyEd25519(null, digest, spki, signed.subarray(10))
    && verifyEd25519(null, Buffer.concat([signed.subarray(10), Buffer.from(trusted)]), spki, Buffer.from(global, "base64"))
    && trusted.split("\t").filter((field) => field.startsWith("file:")).join() === `file:${name}`;
}

export function buildManifest({ version, notes, signatures, base = REPOSITORY }) {
  return {
    version,
    notes,
    platforms: Object.fromEntries(Object.entries(assetNames(version)).filter(([target]) => signatures[target]).map(([target, name]) => [target, {
      url: `${base}/releases/download/v${version}/${name}`,
      signature: signatures[target],
    }])),
  };
}

const releaseKey = () => readFileSync(join(desktop, "src-tauri", "updater.pub"), "utf8");

/// `test` is set only for acceptance builds: another key, a loopback URL, some systems.
function sign(dir, version, { notesFile, test }) {
  if (/^90\./.test(version) !== Boolean(test)) {
    throw new Error(`Version ${version} cannot be signed here: 90.x is reserved for acceptance builds.`);
  }
  if (!process.env.TAURI_SIGNING_PRIVATE_KEY && !process.env.TAURI_SIGNING_PRIVATE_KEY_PATH) {
    throw new Error("Set TAURI_SIGNING_PRIVATE_KEY_PATH and TAURI_SIGNING_PRIVATE_KEY_PASSWORD.");
  }
  // GitHub replaces spaces in asset names. Sign the names that users will download.
  for (const name of readdirSync(dir)) {
    if (name.includes(" ")) renameSync(join(dir, name), join(dir, name.replaceAll(" ", ".")));
  }
  const present = Object.entries(assetNames(version)).filter(([, name]) => existsSync(join(dir, name)));
  const missing = Object.values(assetNames(version)).filter((name) => !existsSync(join(dir, name)));
  if (missing.length && !test) throw new Error(`Every supported system needs its package. Missing: ${missing.join(", ")}`);
  const key = test ? readFileSync(test.publicKeyFile, "utf8") : releaseKey();
  const signatures = {};
  for (const [target, name] of present) {
    const file = join(dir, name);
    rmSync(`${file}.sig`, { force: true });
    const cli = join(desktop, "node_modules/@tauri-apps/cli/tauri.js");
    const result = spawnSync(process.execPath, [cli, "signer", "sign", file], {
      cwd: desktop, stdio: ["ignore", "ignore", "inherit"],
    });
    if (result.status !== 0) throw new Error(`Signing failed: ${name}`);
    signatures[target] = readFileSync(`${file}.sig`, "utf8").trim();
    if (!verifySignature(readFileSync(file), signatures[target], key, name)) {
      rmSync(`${file}.sig`);
      throw new Error(`The signature of ${name} does not match the public key embedded in the app.`);
    }
    console.log(`signed ${name}`);
  }
  const notes = notesFile ? readFileSync(notesFile, "utf8").slice(0, 4000) : null;
  const manifest = buildManifest({ version, notes, signatures, base: test?.base });
  writeFileSync(join(dir, "latest.json"), `${JSON.stringify(manifest, null, 2)}\n`);
  console.log(`wrote ${join(dir, "latest.json")}`);
}

/// Reads the release exactly as an installed app does: anonymously, from `latest`.
async function checkPublished(version) {
  const get = async (url) => {
    const response = await fetch(url);
    if (!response.ok) throw new Error(`${response.status} ${url}`);
    return Buffer.from(await response.arrayBuffer());
  };
  const manifest = JSON.parse(await get(`${REPOSITORY}/releases/latest/download/latest.json`));
  if (manifest.version !== version) throw new Error(`latest.json offers ${manifest.version}, expected ${version}`);
  for (const [target, name] of Object.entries(assetNames(version))) {
    const asset = manifest.platforms[target];
    if (asset?.url !== `${REPOSITORY}/releases/download/v${version}/${name}`) throw new Error(`Unexpected URL for ${target}`);
    if (!verifySignature(await get(asset.url), asset.signature, releaseKey(), name)) {
      throw new Error(`Signature check failed: ${name}`);
    }
    console.log(`verified ${target}: ${name}`);
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  const [command, ...args] = process.argv.slice(2);
  try {
    const { version } = JSON.parse(readFileSync(join(desktop, "src-tauri", "tauri.conf.json"), "utf8"));
    if (command === "sign" && args[0]) sign(resolve(args[0]), version, { notesFile: args[1] });
    else if (command === "sign-test" && args.length === 4) {
      sign(resolve(args[0]), args[1], { test: { publicKeyFile: args[2], base: args[3] } });
    }
    else if (command === "check-published") await checkPublished(args[0] ?? version);
    else throw new Error("usage: release_update.mjs sign <directory> [notes.md] | check-published [version] | sign-test <directory> <90.x.y> <public key> <base URL>");
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
