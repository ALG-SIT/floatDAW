import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { prepareDev } from "./prepare-dev.mjs";

test("Tauri development prepares both helpers before starting Vite", () => {
  const config = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url)));
  const pkg = JSON.parse(readFileSync(new URL("../package.json", import.meta.url)));
  assert.equal(config.build.beforeDevCommand, "npm run dev:tauri");
  assert.equal(pkg.scripts["dev:tauri"], "node scripts/prepare-dev.mjs && npm run dev");
  const calls = [];
  prepareDev({ workspace: "/workspace", env: {}, execute: (...args) => calls.push(args) });
  assert.deepEqual(calls[0], ["cargo", ["build", "-p", "float-plugin-sandbox", "--bin",
    "float-plugin-host", "-p", "float-plugin", "--bin", "float-vst3-scanner"],
  { cwd: "/workspace", stdio: "inherit", env: {} }]);
});

test("helper builds follow the Tauri release setting", () => {
  let args;
  prepareDev({ workspace: "/workspace", env: { TAURI_ENV_DEBUG: "false" },
    execute: (_, value) => { args = value; } });
  assert.equal(args.at(-1), "--release");
});

test("a failed helper build aborts development startup", () => {
  const failure = new Error("compiler failed");
  assert.throws(() => prepareDev({ workspace: "/workspace", execute: () => { throw failure; } }), error => error === failure);
});
