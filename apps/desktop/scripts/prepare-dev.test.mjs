import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { prepareDev } from "./prepare-dev.mjs";

test("Tauri development prepares both helpers before starting Vite", () => {
  const config = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url)));
  const pkg = JSON.parse(readFileSync(new URL("../package.json", import.meta.url)));
  assert.equal(config.build.beforeDevCommand, "bun run dev:tauri");
  assert.equal(pkg.scripts["dev:tauri"], "node scripts/prepare-dev.mjs && bun run dev");
  const calls = [];
  prepareDev({ workspace: "/workspace", env: {}, platform: "linux", execute: (...args) => calls.push(args) });
  assert.deepEqual(calls[0], ["cargo", ["build", "-p", "float-plugin-sandbox", "--bin",
    "float-plugin-host", "-p", "float-plugin", "--bin", "float-vst3-scanner"],
  { cwd: "/workspace", stdio: "inherit", env: {} }]);
});

test("helper builds follow the Tauri release setting", () => {
  let args;
  prepareDev({ workspace: "/workspace", env: { TAURI_ENV_DEBUG: "false" }, platform: "linux",
    execute: (_, value) => { args = value; } });
  assert.equal(args.at(-1), "--release");
});

test("a failed helper build aborts development startup", () => {
  const failure = new Error("compiler failed");
  assert.throws(() => prepareDev({ workspace: "/workspace", execute: () => { throw failure; } }), error => error === failure);
});

test("macOS development runs plug-in hosts from a signed helper bundle", () => {
  const bundles = [];
  const signatures = [];
  prepareDev({
    workspace: "/workspace",
    env: {},
    platform: "darwin",
    execute: () => {},
    createBundle: (options) => { bundles.push(options); return { bundleTargetDir: options.bundleTargetDir }; },
    signBundle: (options) => signatures.push(options),
  });
  assert.deepEqual(bundles, [{
    bundleTargetDir: path.normalize("/workspace/target/debug/FloatPluginHost.app"),
    sourceBinaryPath: path.normalize("/workspace/target/debug/float-plugin-host"),
  }]);
  assert.equal(signatures[0].bundleTargetDir, path.normalize("/workspace/target/debug/FloatPluginHost.app"));
  assert.equal(signatures[0].identity, "-");
  assert.equal(signatures[0].entitlementsPath, path.normalize("/workspace/apps/desktop/scripts/plugin-host.entitlements.plist"));
});

test("the helper bundle follows CARGO_TARGET_DIR and the release setting", () => {
  let bundle;
  prepareDev({
    workspace: "/workspace",
    env: { TAURI_ENV_DEBUG: "false", CARGO_TARGET_DIR: "/cache/target" },
    platform: "darwin",
    execute: () => {},
    createBundle: (options) => { bundle = options; return { bundleTargetDir: options.bundleTargetDir }; },
    signBundle: () => {},
  });
  assert.equal(bundle.bundleTargetDir, path.normalize("/cache/target/release/FloatPluginHost.app"));
});
