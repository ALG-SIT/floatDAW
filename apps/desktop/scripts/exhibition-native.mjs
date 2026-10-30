import { spawn } from "node:child_process";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
const runtime = process.env.FLOAT_EXHIBITION_RUNTIME ?? resolve(fileURLToPath(new URL("../../../target/debug/", import.meta.url)), process.platform === "win32" ? "float-desktop.exe" : "float-desktop");
const child = spawn(runtime, ["--exhibition"], { windowsHide: true, stdio: "inherit" });
child.once("error", () => { console.error("Build float-desktop before starting the exhibition app."); process.exitCode = 1; });
child.once("exit", code => { process.exitCode = code ?? 1; });
