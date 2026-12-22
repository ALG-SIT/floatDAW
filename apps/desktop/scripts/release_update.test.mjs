import assert from "node:assert/strict";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";
import { assetNames, buildManifest, verifySignature } from "./release_update.mjs";

const encode = (lines) => Buffer.from(`${lines.join("\n")}\n`).toString("base64");

function signer() {
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  const id = Buffer.from("12345678");
  const raw = publicKey.export({ format: "der", type: "spki" }).subarray(-32);
  return {
    publicKey: encode(["untrusted comment: key", Buffer.concat([Buffer.from("Ed"), id, raw]).toString("base64")]),
    sign(bytes, name) {
      const main = sign(null, createHash("blake2b512").update(bytes).digest(), privateKey);
      const comment = `timestamp:1\tfile:${name}`;
      const global = sign(null, Buffer.concat([main, Buffer.from(comment)]), privateKey);
      return encode(["untrusted comment: signature", Buffer.concat([Buffer.from("ED"), id, main]).toString("base64"),
        `trusted comment: ${comment}`, global.toString("base64")]);
    },
  };
}

test("accepts only the signed bytes, name and key", () => {
  const key = signer();
  const bytes = Buffer.from("package");
  const signature = key.sign(bytes, "a.exe");
  assert.equal(verifySignature(bytes, signature, key.publicKey, "a.exe"), true);
  assert.equal(verifySignature(Buffer.from("Package"), signature, key.publicKey, "a.exe"), false);
  assert.equal(verifySignature(bytes, signature, key.publicKey, "b.exe"), false);
  assert.equal(verifySignature(bytes, signature, signer().publicKey, "a.exe"), false);
});

test("asset names match the names the app requires", () => {
  const source = readFileSync(new URL("../src-tauri/src/app_update.rs", import.meta.url), "utf8");
  for (const [target, name] of Object.entries(assetNames("{version}"))) {
    assert.ok(source.includes(`"${target}" => format!("${name}")`), target);
  }
});

test("the manifest lists every signed system under the release tag", () => {
  const signatures = Object.fromEntries(Object.keys(assetNames("1.2.3")).map((target) => [target, "sig"]));
  const { platforms } = buildManifest({ version: "1.2.3", notes: null, signatures });
  assert.deepEqual(Object.keys(platforms), Object.keys(signatures));
  assert.equal(platforms["windows-x86_64"].url,
    "https://github.com/ALG-SIT/floatDAW/releases/download/v1.2.3/Float.DAW_1.2.3_x64-setup.exe");
});
