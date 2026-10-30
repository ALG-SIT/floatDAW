#!/usr/bin/env node
import { spawn } from "node:child_process";
import { createWriteStream, existsSync } from "node:fs";
import { readFile, writeFile } from "node:fs/promises";
import { join, resolve, dirname } from "node:path";
import { homedir } from "node:os";
import { fileURLToPath } from "node:url";
import { createInterface } from "node:readline";
import { Readable } from "node:stream";
import { createServer } from "vite";
import { ExhibitionRunner, verifyCapture, externalInstrumentTracks, exhibitionPrompt } from "./exhibition-runner.mjs";
import { exhibitionMethodAllowed } from "./exhibition-policy.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const option = (name, fallback) => args.includes(name) ? args[args.indexOf(name) + 1] : fallback;
if (!args.includes("--cloud-consent")) {
  console.error("展示の制作依頼と曲の情報をCodexへ送信します。主催者の同意後、--cloud-consent を指定してください。");
  process.exit(2);
}
const binary = resolve(option("--runtime", join(root, "../../target/debug", process.platform === "win32" ? "float-desktop.exe" : "float-desktop")));
if (!existsSync(binary)) throw new Error("Runtimeがありません。先にdesktopとhelperをビルドしてください。");
const output = resolve(option("--output", join(process.env.LOCALAPPDATA ?? process.env.TMPDIR ?? process.env.TEMP ?? "/tmp", "FloatDAW", "exhibition")));
// Match the native application's library on Windows, including saved external VST states.
const config = option("--config", process.env.FLOAT_CONFIG_DIR ?? (process.platform === "win32" && process.env.APPDATA ? join(process.env.APPDATA, "com.floatdaw.desktop") : undefined));
const port = Number(option("--port", "1435"));
const nativeWorkers = args.includes("--native-workers");
const demoProject = resolve(option("--demo-project", join(homedir(), "Downloads", "ClaudeVoc.floatproj")));
if (!Number.isInteger(port) || port < 1024 || port > 65535) throw new Error("--port は1024〜65535にしてください。");

async function launch(directory, signal, fresh = true, projectFile = "project") {
  const log = createWriteStream(join(directory, "runtime.log"), { flags: "a" });
  const child = spawn(binary, [nativeWorkers ? "--exhibition-worker" : "--headless", ...(fresh ? ["--new-project"] : []), "--project", join(directory, projectFile), "--automation-http-port", "0"], {
    windowsHide: true, stdio: ["ignore", "pipe", "pipe"],
    env: { ...process.env, ...(nativeWorkers ? { FLOAT_EXHIBITION_ORIGIN: `http://127.0.0.1:${port}` } : {}), ...(config ? { FLOAT_CONFIG_DIR: resolve(config) } : {}) },
  });
  child.stderr.pipe(log);
  let exited = false;
  const exit = new Promise(resolveExit => child.once("exit", () => { exited = true; log.end(); resolveExit(); }));
  let discovery;
  try {
    discovery = await new Promise((resolveReady, reject) => {
      const lines = createInterface({ input: child.stdout });
      const fail = error => { clearTimeout(timer); lines.close(); reject(error); };
      const abort = () => fail(signal.reason);
      const timer = setTimeout(() => fail(new Error("DAWの起動が制限時間を超えました。")), 90_000);
      child.once("error", fail);
      child.once("exit", () => fail(new Error("DAWを起動できませんでした。主催者がruntime.logを確認してください。")));
      signal.addEventListener("abort", abort, { once: true });
      lines.once("line", line => {
        clearTimeout(timer); signal.removeEventListener("abort", abort); lines.close();
        try { resolveReady(JSON.parse(line)); } catch { reject(new Error("DAWの起動応答が不正です。")); }
      });
    });
    const url = new URL(discovery.http_url);
    if (url.hostname !== "127.0.0.1") throw new Error("DAWはloopbackで起動する必要があります。");
  } catch (error) { child.kill(); throw error; }
  const rpc = async (method, params = {}, requestSignal) => {
    const response = await fetch(`${discovery.http_url}/invoke/${method}`, {
      method: "POST", headers: { Authorization: `Bearer ${discovery.token}`, "Content-Type": "application/json" },
      body: JSON.stringify(params), signal: requestSignal ? AbortSignal.any([requestSignal, AbortSignal.timeout(300_000)]) : AbortSignal.timeout(15_000),
    });
    const result = await response.json();
    if (!response.ok || result.error) throw new Error(`DAW操作に失敗しました: ${method}`);
    return Object.hasOwn(result, "result") ? result.result : result;
  };
  return {
    rpc, discovery,
    async close() {
      if (exited) return;
      await rpc("shutdown").catch(() => {});
      let timer;
      await Promise.race([exit, new Promise(resolveTimeout => { timer = setTimeout(resolveTimeout, 5000); })]);
      clearTimeout(timer);
      if (!exited) { child.kill(); await exit; }
    },
  };
}

const runner = new ExhibitionRunner({ launch, output });
let returningHome = false;
const resumeDirectory = option("--resume-completed");
if (resumeDirectory) {
  const directory = resolve(resumeDirectory);
  const verification = JSON.parse(await readFile(join(directory, "verification.json"), "utf8"));
  verifyCapture(verification.capture);
  const endSample = verification.analysis?.project_end_sample;
  if (!Number.isSafeInteger(endSample) || endSample <= 0) throw new Error("完成曲の長さを確認できません。");
  const controller = new AbortController();
  const runtime = await launch(directory, controller.signal, false);
  try {
    const project = await runtime.rpc("query_state");
    const catalog = await runtime.rpc("agent_call", { method: "get_plugin_catalog", params: { role: "instrument", usable_only: true, limit: 200 } });
    const external = externalInstrumentTracks(project, catalog);
    if (!external.length || endSample > project.sample_rate * 120) throw new Error("完成曲の外部VSTまたは再生範囲を確認できません。");
    runner.runtime = runtime;
    runner.completedPlayback = { endSample, externalInstances: external.flatMap(track => track.effects.filter(effect => effect.plugin_id.backend === "vst3").map(effect => effect.id)) };
    runner.update({ status: "complete", cycle: 1, runtimeId: directory.replace(/\\/g, "/").split("/").at(-1), model: verification.model,
      tracks: project.tracks.length, revision: project.revision, externalTracks: external.map(track => track.name),
      title: "もう一度聴く？ 新しい曲をつくる？", description: "完成した曲を先頭から再生するか、新しく作曲できます。", audioObserved: true });
  } catch (error) { await runtime.close(); throw error; }
}
const origin = `http://127.0.0.1:${port}`;
const server = await createServer({
  root, configFile: join(root, "vite.config.ts"),
  server: { host: "127.0.0.1", port, strictPort: true, open: args.includes("--no-open") ? false : "/exhibition", cors: false, hmr: false, watch: null },
  plugins: [{ name: "float-exhibition", configureServer(vite) {
    vite.middlewares.use(async (req, res, next) => {
      const path = req.url?.split("?")[0];
      if (!path?.startsWith("/exhibition")) return next();
      if (req.headers.host !== `127.0.0.1:${port}` || (req.headers.origin && req.headers.origin !== origin)) {
        res.writeHead(403).end(); return;
      }
      res.setHeader("Cache-Control", "no-store");
      res.setHeader("X-Content-Type-Options", "nosniff");
      try {
        if (req.method === "GET" && path === "/exhibition") {
          res.setHeader("Content-Type", "text/html; charset=utf-8"); res.end(await readFile(join(root, "scripts/exhibition.html"), "utf8")); return;
        }
        if (req.method === "GET" && path === "/exhibition/status") {
          res.setHeader("Content-Type", "application/json"); res.end(JSON.stringify({ ...runner.state, busy: returningHome || Boolean(runner.task), canReplay: runner.canReplay, demoAvailable: existsSync(demoProject) })); return;
        }
        if (req.method === "POST") {
          // Fetch supplies Origin for same-origin POST. Cross-site forms cannot start paid runs.
          if (req.headers.origin !== origin) { res.writeHead(403).end(); return; }
          if (path === "/exhibition/home") {
            if (returningHome) { res.writeHead(409).end(); return; }
            returningHome = true;
            try { await runner.home(); res.writeHead(204).end(); } finally { returningHome = false; }
            return;
          }
          if (path === "/exhibition/open-demo") {
            if (!existsSync(demoProject)) { res.writeHead(404).end(); return; }
            res.writeHead(!returningHome && runner.openDemo(demoProject) ? 202 : 409).end(); return;
          }
          if (path === "/exhibition/start") {
            const chunks = []; let bytes = 0;
            for await (const chunk of req) {
              bytes += chunk.length;
              if (bytes > 4096) { res.writeHead(413).end(); return; }
              chunks.push(chunk);
            }
            let prompt; let language;
            try {
              const value = JSON.parse(Buffer.concat(chunks).toString("utf8") || "{}");
              if (!value || typeof value !== "object" || Array.isArray(value) || Object.keys(value).some(key => !["prompt", "language"].includes(key))) throw new Error("invalid request");
              if (value.language !== undefined && !["ja", "en"].includes(value.language)) throw new Error("invalid language");
              language = value.language ?? "ja";
              prompt = exhibitionPrompt(value.prompt);
            } catch { res.writeHead(400).end(); return; }
            if (returningHome || !runner.start(prompt, language)) { res.writeHead(409).end(); return; }
            res.writeHead(202, { "Content-Type": "application/json" }).end(JSON.stringify({ ticket: runner.claimToken, cycle: runner.state.cycle })); return;
          }
          if (path === "/exhibition/replay") { res.writeHead(runner.replay() ? 202 : 409).end(); return; }
          if (path === "/exhibition/context") {
            if (!runner.claimToken || req.headers["x-exhibition-start"] !== runner.claimToken) { res.writeHead(403).end(); return; }
            if (!runner.task || runner.state.status !== "composing" || !runner.state.runtimeId || runner.partnerClaimed) { res.writeHead(409).end(); return; }
            runner.partnerClaimed = true;
            res.setHeader("Content-Type", "application/json"); res.end(JSON.stringify({ runtimeId: runner.state.runtimeId, cloudConsent: true, visitorPrompt: runner.visitorPrompt, language: runner.visitorLanguage })); return;
          }
          if (path === "/exhibition/stop") {
            const replaying = runner.state.replaying === true;
            // Closing the owned runtime closes its ACP host and fences all in-flight edits.
            await runner.stop();
            if (!replaying && runner.runtime) { await runner.runtime.close(); runner.runtime = null; }
            res.writeHead(204).end(); return;
          }
          if (path === "/exhibition/progress") {
            let body = "";
            for await (const chunk of req) { body += chunk; if (body.length > 4096) { res.writeHead(413).end(); return; } }
            res.writeHead(runner.progress(JSON.parse(body)) ? 204 : 409).end(); return;
          }
        }
        if (path.startsWith("/exhibition/backend/") && ["GET", "POST"].includes(req.method)) {
          const discovery = runner.runtime?.discovery;
          if (!discovery) { res.writeHead(503).end(); return; }
          const suffix = req.url.slice("/exhibition/backend".length);
          if (!/^\/invoke\/[a-z_]+$/.test(suffix) && suffix !== "/events") { res.writeHead(404).end(); return; }
          if (suffix.startsWith("/invoke/") && !exhibitionMethodAllowed(suffix.slice(8), runner.state.mode)) {
            res.writeHead(403, { "Content-Type": "application/json" }).end(JSON.stringify({ error: { message: "展示では設定変更や元のデモへの保存はできません。" } })); return;
          }
          // Only the local server holds the Automation bearer token.
          const headers = { Authorization: `Bearer ${discovery.token}`, "Content-Type": "application/json" };
          const abort = new AbortController();
          res.on("close", () => abort.abort());
          const response = await fetch(`${discovery.http_url}${suffix}`, {
            method: req.method, headers, signal: abort.signal,
            ...(req.method === "POST" ? { body: req, duplex: "half" } : {}),
          });
          res.writeHead(response.status, { "Content-Type": response.headers.get("content-type") ?? "application/json" });
          if (response.body) {
            const stream = Readable.fromWeb(response.body);
            stream.on("error", () => { if (!res.destroyed) res.end(); });
            stream.pipe(res);
          } else res.end();
          return;
        }
        res.writeHead(404).end();
      } catch { if (!res.headersSent) res.writeHead(500); res.end(); }
    });
  } }],
});
let closing = false;
async function close() {
  if (closing) return;
  closing = true;
  await runner.close().catch(() => {});
  await server.close();
}
process.once("SIGINT", () => void close());
process.once("SIGTERM", () => void close());
if (args.includes("--app-owned")) {
  process.stdin.resume();
  process.stdin.once("end", () => { process.stdin.pause(); void close(); });
}
await server.listen();
if (option("--ready-file")) await writeFile(resolve(option("--ready-file")), JSON.stringify({ origin, pid: process.pid }));
console.log(`芝浦祭展示: ${origin}/exhibition\n保存先: ${output}\n終了: Ctrl+C`);
