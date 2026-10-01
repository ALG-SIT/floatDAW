import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const desktop = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const workspace = resolve(desktop, "../..");
const triple = execFileSync("rustc", ["--print", "host-tuple"], {
  cwd: workspace,
  encoding: "utf8",
}).trim();
if (!triple) throw new Error("rustc did not return a host target triple");

execFileSync("cargo", [
  "build", "--release",
  "-p", "float-plugin-sandbox", "--bin", "float-plugin-host",
  "-p", "float-plugin", "--bin", "float-vst3-scanner",
], { cwd: workspace, stdio: "inherit" });

const metadata = JSON.parse(execFileSync("cargo", ["metadata", "--format-version", "1", "--no-deps"], {
  cwd: workspace,
  encoding: "utf8",
}));
const source = join(metadata.target_directory, "release");
const destination = join(desktop, "src-tauri", "binaries");
const extension = process.platform === "win32" ? ".exe" : "";
mkdirSync(destination, { recursive: true });
for (const name of ["float-plugin-host", "float-vst3-scanner"]) {
  copyFileSync(join(source, `${name}${extension}`), join(destination, `${name}-${triple}${extension}`));
}
