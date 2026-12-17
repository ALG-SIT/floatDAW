// Explicit opt-in. Builds signed updater artifacts locally; never publishes them.
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

function fail(message) {
  console.error(message);
  process.exit(1);
}
if (process.platform !== "darwin" || !["arm64", "x64"].includes(process.arch)) {
  fail("Signed in-app update builds require a supported macOS host.");
}
const endpoint = process.env.FLOAT_UPDATE_ENDPOINT?.trim();
const pubkey = process.env.FLOAT_UPDATE_PUBLIC_KEY?.trim();
if (!endpoint || !/^https:\/\/github\.com\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+\/releases\/latest\/download\/latest\.json$/.test(endpoint)
    || !pubkey || !process.env.TAURI_SIGNING_PRIVATE_KEY?.trim()) {
  fail("Set FLOAT_UPDATE_ENDPOINT, FLOAT_UPDATE_PUBLIC_KEY, and TAURI_SIGNING_PRIVATE_KEY. No bundle was built.");
}
// A .pub export is an outer Base64 envelope around a Minisign public key.
const publicKeyLines = Buffer.from(pubkey, "base64").toString("utf8").trim().split(/\r?\n/);
if (!publicKeyLines[0]?.startsWith("untrusted comment: ") || publicKeyLines.length !== 2
    || !/^[A-Za-z0-9+/]{56}$/.test(publicKeyLines[1])
    || Buffer.from(publicKeyLines[1], "base64").subarray(0, 2).toString() !== "Ed") {
  fail("FLOAT_UPDATE_PUBLIC_KEY is not a Tauri updater .pub export.");
}
const cwd = fileURLToPath(new URL("..", import.meta.url));
const run = (command, args, env) => {
  const result = spawnSync(command, args, { cwd, env, stdio: "inherit" });
  if (result.status !== 0) fail(`Update bundle build failed (${command}). Do not distribute its output.`);
};
// Don't request a signing-enabled application while preparing helper binaries.
const { FLOAT_UPDATE_SIGNED_BUILD: _unused, TAURI_SIGNING_PRIVATE_KEY: _key,
  TAURI_SIGNING_PRIVATE_KEY_PASSWORD: _password, ...helperEnv } = process.env;
run(process.execPath, ["scripts/prepare-sidecars.mjs"], helperEnv);
const config = ["--config", "src-tauri/binaries/sidecars.bundle.conf.json",
  "--config", JSON.stringify({ bundle: { createUpdaterArtifacts: true }, plugins: { updater: { pubkey } } })];
run("bun", ["run", "tauri", "build", "--ci", "--no-bundle", ...config], {
  ...helperEnv, FLOAT_UPDATE_ENDPOINT: endpoint, FLOAT_UPDATE_PUBLIC_KEY: pubkey, FLOAT_UPDATE_SIGNED_BUILD: "1",
});
run("bun", ["run", "tauri", "bundle", "--ci", ...config], process.env);
