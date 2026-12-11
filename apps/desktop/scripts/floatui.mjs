#!/usr/bin/env node

import { existsSync, readFileSync, writeFileSync, unlinkSync, mkdirSync } from "node:fs";
import { resolve, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { spawn } from "node:child_process";
import net from "node:net";
import http from "node:http";
import { chromium } from "@playwright/test";
import { resolveTarget } from "./floatui-target.mjs";

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);
const DESKTOP_ROOT = resolve(__dirname, "..");

// ----------------------------------------------------------------------------
// Mock Tauri Fixture for --mock mode
// ----------------------------------------------------------------------------
const MOCK_FIXTURE_SCRIPT = `
(() => {
  const emptyProject = () => ({
    project_path: "/tmp/mock.floatproj",
    load_notice: null,
    revision: 0,
    has_unsaved_changes: false,
    sample_rate: 48000,
    tempo_bpm: 120,
    tempo_changes: [{ id: "tempo-0", start_beat: 0, start_sample: 0, bpm: 120, curve: "constant" }],
    tracks: [],
    sends: [],
    markers: [],
    history: [],
    can_undo: false,
    can_redo: false,
    transport: {
      playing: false,
      position_sample: 0,
      musical: { bar: 1, beat: 1, tick: 0 },
      loop_enabled: false,
      loop_start: 0,
      loop_end: 0,
      metronome_enabled: false,
      metronome_volume: 0.7,
    },
    backend: {
      state: "ready",
      detail: "Mock automation backend",
      events: [],
      sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 },
    },
    media_issues: [],
    recording: {
      recording: false,
      armed_track: null,
      input_source: null,
      input_level: 0,
      received_note: null,
      preview_frames: 0,
      dropped_samples: 0,
      count_in_bars: 0,
    },
  });

  let project = emptyProject();
  let redoTrack = null;
  const clone = () => structuredClone(project);
  const callbacks = new Map();
  let callbackId = 0;

  const settings = {
    general: { language: "en", terminology_mode: "friendly" },
    audio: { output_device: null, sample_rate: null, buffer_size: null, default_input_device: null, metronome_volume: 0.7 },
    library: { loop_folders: [] },
    ai: { provider: null, endpoint: null, model: null, timeout_seconds: null },
  };

  window.__TAURI_INTERNALS__ = {
    transformCallback(callback) {
      const id = ++callbackId;
      callbacks.set(id, callback);
      return id;
    },
    unregisterCallback(id) { callbacks.delete(id); },
    convertFileSrc(path) { return "asset://localhost/" + encodeURIComponent(path); },
    async invoke(command, args = {}) {
      if (command === "query_state") return clone();
      if (command === "list_drafts" || command === "list_loop_library" || command === "list_http_grants") return [];
      if (command === "wait_until_ready" || command === "subscribe_events" || command === "append_ui_health") return null;
      if (command === "semantic_summary") return null;
      if (command === "get_parameter_metadata" || command === "output_devices" || command === "recording_inputs") return [];
      if (command === "get_app_settings") return structuredClone(settings);
      if (command === "mcp_endpoint_info") return { url: null, executable_path: null, project_path: project.project_path };
      if (command === "plugin:event|listen") return 1;
      if (command === "plugin:event|unlisten") return null;
      if (command === "apply_batch") {
        const batch = args.batch || {};
        const commands = batch.commands || [];
        const add = commands.find((entry) => entry.kind === "add_track");
        if (add) {
          redoTrack = null;
          project.tracks.push({
            track_id: String(add.payload.id || ("track-" + (project.tracks.length + 1))),
            kind: "audio",
            name: String(add.payload.name || ("Track " + (project.tracks.length + 1))),
            gain_db: 0,
            pan: 0,
            mute: false,
            solo: false,
            effects: [],
            plugin_health: [],
            automation: [],
            clips: [],
          });
          project.revision += 1;
          project.has_unsaved_changes = true;
          project.can_undo = true;
        }
        return { revision: project.revision };
      }
      if (command === "undo") {
        redoTrack = project.tracks.pop() || null;
        project.revision += 1;
        project.can_undo = false;
        project.can_redo = true;
        return null;
      }
      if (command === "redo") {
        if (redoTrack) project.tracks.push(structuredClone(redoTrack));
        project.revision += 1;
        project.can_undo = true;
        project.can_redo = false;
        return null;
      }
      if (command === "save_project") {
        project.has_unsaved_changes = false;
        return null;
      }
      return null;
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
})();
`;

// ----------------------------------------------------------------------------
// Helpers
// ----------------------------------------------------------------------------
function printHelp() {
  console.log(`
floatui - Float DAW UI Automation & Inspection CLI

USAGE:
  floatui [OPTIONS] <COMMAND> [ARGS...]

OPTIONS:
  --project <PATH>     Path to the project file or directory (default: current directory or /tmp/mock.floatproj)
  --mock               Run in mock backend mode (no running backend required)
  --headed             Run browser in headed mode (visible window)
  --port <PORT>        Vite dev server port (default: auto-allocated free port)
  --timeout <MS>       Operation timeout in milliseconds (default: 15000)
  -h, --help           Show this help message

COMMANDS:
  open                 Launch/connect to Vite server and browser, navigate to app, wait until ready
  screenshot <FILE>    Capture UI screenshot to PNG file (supports --full for full page)
  snapshot             Dump structured UI state JSON (via window.__FLOAT_AUTOMATION__.snapshot())
  actions              List interactive UI elements (data-testid, buttons)
  dom [SELECTOR]       Print outerHTML of selector (default: .app-shell or body)
  click <TARGET>       Click element by data-testid or CSS selector
  type <SELECTOR> <T>  Type text into input element
  press <KEY>          Send keyboard press (e.g. "Escape", "Enter", "Space")
  eval <JS>            Evaluate JavaScript expression in the browser context
  console              Print captured console logs and errors
  set-file <PATH>      Set next file path returned by the file pickers (pick_audio_file / pick_import_files)
  close                Terminate browser and Vite dev server sessions for this project

EXAMPLES:
  # Open with real backend
  floatui --project /path/to/my.floatproj open

  # Open in mock mode and take a snapshot
  floatui --mock open
  floatui --mock snapshot
  floatui --mock click add-track
  floatui --mock click add-track-audio-choice
  floatui --mock screenshot /tmp/ui.png
  floatui --mock close
`);
}

function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.listen(0, "127.0.0.1", () => {
      const port = srv.address().port;
      srv.close(() => resolve(port));
    });
    srv.on("error", reject);
  });
}

function isProcessAlive(pid) {
  if (!pid) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

async function waitForHttp(url, timeoutMs = 15000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    try {
      const res = await fetch(url);
      if (res.ok || res.status === 200 || res.status === 404) return true;
    } catch {
      // ignore
    }
    await new Promise((r) => setTimeout(r, 200));
  }
  throw new Error(`Timeout waiting for dev server at ${url}`);
}

function resolveProjectPaths(projectArg, mockMode) {
  let projectPath = projectArg || process.env.FLOAT_PROJECT;
  if (!projectPath) {
    projectPath = mockMode ? "/tmp/float-mock-project" : process.cwd();
  }
  projectPath = resolve(process.cwd(), projectPath);

  let floatdawDir;
  if (existsSync(projectPath) && !projectPath.endsWith(".floatproj") && !projectPath.endsWith(".json")) {
    floatdawDir = join(projectPath, ".floatdaw");
  } else {
    floatdawDir = join(projectPath, ".floatdaw");
    if (!existsSync(projectPath)) {
      try {
        mkdirSync(projectPath, { recursive: true });
      } catch {
        floatdawDir = join(dirname(projectPath), ".floatdaw");
      }
    }
  }

  mkdirSync(floatdawDir, { recursive: true });
  const automationJsonPath = join(floatdawDir, "automation.json");
  const floatuiStatePath = join(floatdawDir, "floatui.json");

  return { projectPath, floatdawDir, automationJsonPath, floatuiStatePath };
}

function loadSessionState(floatuiStatePath) {
  if (!existsSync(floatuiStatePath)) return null;
  try {
    return JSON.parse(readFileSync(floatuiStatePath, "utf-8"));
  } catch {
    return null;
  }
}

function saveSessionState(floatuiStatePath, state) {
  writeFileSync(floatuiStatePath, JSON.stringify(state, null, 2), "utf-8");
}

// ----------------------------------------------------------------------------
// Daemon Mode for Managing Browser Page & Executing Commands
// ----------------------------------------------------------------------------
async function runDaemon(headed, floatuiStatePath, mockMode, viteUrl) {
  const daemonPort = await getFreePort();

  // Headless Chromium disables GPU compositing by default, which makes WebGL2 unavailable and
  // silently breaks the timeline renderer. Force the software (SwiftShader/ANGLE) GL path so
  // the WebGL2 timeline renders in screenshots exactly like the real app.
  const browser = await chromium.launch({
    headless: !headed,
    // Avoid intermittent navigation stalls in Chromium Headless Shell on macOS.
    channel: process.platform === "darwin" && !headed ? "chromium" : undefined,
    args: [
      "--use-angle=swiftshader",
      "--use-gl=angle",
      "--enable-unsafe-swiftshader",
      "--ignore-gpu-blocklist",
      "--enable-webgl",
    ],
  });

  const context = await browser.newContext({
    viewport: { width: 1440, height: 900 },
  });

  if (mockMode) {
    await context.addInitScript({ content: MOCK_FIXTURE_SCRIPT });
  }

  const page = await context.newPage();
  await page.goto(viteUrl);
  await page.waitForSelector(".app-shell, [data-testid]", { timeout: 15000 });

  const rpcServer = http.createServer(async (req, res) => {
    const url = new URL(req.url, `http://127.0.0.1:${daemonPort}`);
    const pathname = url.pathname;

    let body = "";
    req.on("data", (chunk) => { body += chunk; });
    req.on("end", async () => {
      try {
        const params = body ? JSON.parse(body) : {};

        switch (pathname) {
          case "/open": {
            if (page.url() !== viteUrl) {
              await page.goto(viteUrl);
            }
            await page.waitForSelector(".app-shell, [data-testid]", { timeout: params.timeoutMs || 15000 });
            res.writeHead(200, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ ok: true, url: viteUrl }));
            break;
          }

          case "/snapshot": {
            const snapshot = await page.evaluate(() => {
              return window.__FLOAT_AUTOMATION__?.snapshot() ?? null;
            });
            res.writeHead(200, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ ok: true, snapshot }));
            break;
          }

          case "/actions": {
            const actions = await page.evaluate(() => {
              return window.__FLOAT_AUTOMATION__?.actions() ?? [];
            });
            res.writeHead(200, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ ok: true, actions }));
            break;
          }

          case "/screenshot": {
            const outFile = params.path;
            const fullPage = Boolean(params.fullPage);
            mkdirSync(dirname(outFile), { recursive: true });
            await page.screenshot({ path: outFile, fullPage });
            res.writeHead(200, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ ok: true, path: outFile }));
            break;
          }

          case "/click": {
            const target = params.target;
            const locator = await resolveTarget(page, target);
            const finalSelector = target;

            await locator.click({ timeout: params.timeoutMs || 15000 });
            res.writeHead(200, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ ok: true, clicked: finalSelector }));
            break;
          }

          case "/type": {
            const target = params.target;
            const text = params.text;
            const locator = await resolveTarget(page, target);
            const finalSelector = target;

            await locator.fill(text, { timeout: params.timeoutMs || 15000 });
            res.writeHead(200, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ ok: true, target: finalSelector, text }));
            break;
          }

          case "/press": {
            const key = params.key;
            await page.keyboard.press(key);
            res.writeHead(200, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ ok: true, key }));
            break;
          }

          case "/eval": {
            const js = params.code;
            const result = await page.evaluate((code) => {
              return window.eval(code);
            }, js);
            res.writeHead(200, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ ok: true, result }));
            break;
          }

          case "/dom": {
            const selector = params.selector;
            const html = await page.evaluate((sel) => {
              if (sel) {
                const el = document.querySelector(sel);
                return el ? el.outerHTML : null;
              }
              const appShell = document.querySelector(".app-shell");
              return appShell ? appShell.outerHTML : document.body.outerHTML;
            }, selector);
            res.writeHead(200, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ ok: true, html }));
            break;
          }

          case "/console": {
            const logs = await page.evaluate(() => {
              return window.__FLOAT_UI_HEALTH__?.snapshot()?.recentConsole ?? [];
            });
            res.writeHead(200, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ ok: true, logs }));
            break;
          }

          case "/set-file": {
            const filePath = params.path;
            await page.evaluate((p) => {
              if (window.__FLOAT_AUTOMATION__) {
                window.__FLOAT_AUTOMATION__.nextFilePath = p;
              }
            }, filePath);
            res.writeHead(200, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ ok: true, path: filePath }));
            break;
          }

          case "/close": {
            res.writeHead(200, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ ok: true }));
            rpcServer.close();
            await browser.close();
            process.exit(0);
            break;
          }

          default: {
            res.writeHead(404, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ error: "Unknown endpoint" }));
          }
        }
      } catch (err) {
        res.writeHead(500, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ error: err.message }));
      }
    });
  });

  rpcServer.listen(daemonPort, "127.0.0.1", () => {
    const state = loadSessionState(floatuiStatePath) || {};
    state.daemonPort = daemonPort;
    state.daemonPid = process.pid;
    saveSessionState(floatuiStatePath, state);
  });

  process.on("SIGTERM", async () => {
    rpcServer.close();
    await browser.close();
    process.exit(0);
  });
  process.on("SIGINT", async () => {
    rpcServer.close();
    await browser.close();
    process.exit(0);
  });
}

// ----------------------------------------------------------------------------
// Ensure Dev Server & Browser Daemon are running
// ----------------------------------------------------------------------------
async function ensureSession({
  projectPath,
  floatdawDir,
  automationJsonPath,
  floatuiStatePath,
  mockMode,
  headed,
  portArg,
  timeoutMs,
}) {
  let session = loadSessionState(floatuiStatePath);

  // 1. Check automation.json if not in mock mode
  let remoteBackendUrl = "";
  let remoteToken = "";
  if (!mockMode) {
    if (!existsSync(automationJsonPath)) {
      throw new Error(
        `Discovery file not found: ${automationJsonPath}.\n` +
          `Make sure the backend is running with: float-desktop --headless --automation-http-port 0\n` +
          `Or use --mock to run with the built-in mock backend.`,
      );
    }
    const autoJson = JSON.parse(readFileSync(automationJsonPath, "utf-8"));
    remoteBackendUrl = autoJson.http_url || "";
    remoteToken = autoJson.token || "";
    if (!remoteBackendUrl) {
      throw new Error(`http_url missing in ${automationJsonPath}`);
    }
  }

  // 2. Ensure Vite dev server
  let viteUrl = session?.viteUrl;
  let vitePid = session?.vitePid;
  const isViteAlive = isProcessAlive(vitePid);

  if (!isViteAlive || !viteUrl) {
    const port = portArg || (await getFreePort());
    viteUrl = `http://127.0.0.1:${port}`;

    const env = {
      ...process.env,
      VITE_FLOAT_REMOTE_BACKEND: remoteBackendUrl,
      VITE_FLOAT_REMOTE_TOKEN: remoteToken,
      ...(mockMode ? { VITE_FLOAT_TEST_HOOKS: "1" } : {}),
    };

    const viteBin = join(DESKTOP_ROOT, "node_modules", "vite", "bin", "vite.js");
    const child = spawn(
      process.execPath,
      [viteBin, "--host", "127.0.0.1", "--port", String(port)],
      {
        cwd: DESKTOP_ROOT,
        env,
        detached: true,
        stdio: "ignore",
      },
    );
    child.unref();
    vitePid = child.pid;

    await waitForHttp(viteUrl, timeoutMs);

    session = {
      ...(session || {}),
      projectPath,
      viteUrl,
      vitePid,
      mock: mockMode,
    };
    saveSessionState(floatuiStatePath, session);
  }

  // 3. Ensure Browser Server Daemon
  let daemonPort = session?.daemonPort;
  let daemonPid = session?.daemonPid;
  let isDaemonAlive = isProcessAlive(daemonPid);

  if (!isDaemonAlive || !daemonPort) {
    const daemonChild = spawn(
      process.execPath,
      [
        __filename,
        "__daemon",
        "--state",
        floatuiStatePath,
        "--vite-url",
        viteUrl,
        ...(mockMode ? ["--mock"] : []),
        ...(headed ? ["--headed"] : []),
      ],
      {
        cwd: DESKTOP_ROOT,
        detached: true,
        stdio: "ignore",
      },
    );
    daemonChild.unref();

    // Wait for daemon to write daemonPort to floatui.json
    const start = Date.now();
    while (Date.now() - start < timeoutMs) {
      const updated = loadSessionState(floatuiStatePath);
      if (updated?.daemonPort) {
        daemonPort = updated.daemonPort;
        daemonPid = updated.daemonPid;
        session = updated;
        break;
      }
      await new Promise((r) => setTimeout(r, 100));
    }

    if (!daemonPort) {
      throw new Error("Failed to start browser daemon server.");
    }
  }

  return { daemonPort, viteUrl, session };
}

async function callDaemonRpc(daemonPort, endpoint, params = {}) {
  const resp = await fetch(`http://127.0.0.1:${daemonPort}/${endpoint}`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(params),
  });
  if (!resp.ok) {
    const errorText = await resp.text();
    throw new Error(`Daemon error [${resp.status}]: ${errorText}`);
  }
  const data = await resp.json();
  if (data.error) {
    throw new Error(data.error);
  }
  return data;
}

// ----------------------------------------------------------------------------
// CLI Entry Point
// ----------------------------------------------------------------------------
async function main() {
  const args = process.argv.slice(2);
  if (args.length === 0 || args.includes("-h") || args.includes("--help")) {
    printHelp();
    return;
  }

  // Internal daemon invocation
  if (args[0] === "__daemon") {
    let statePath = "";
    let viteUrl = "";
    let isMock = false;
    let isHeaded = false;
    for (let i = 1; i < args.length; i++) {
      if (args[i] === "--state" && args[i + 1]) {
        statePath = args[++i];
      } else if (args[i] === "--vite-url" && args[i + 1]) {
        viteUrl = args[++i];
      } else if (args[i] === "--mock") {
        isMock = true;
      } else if (args[i] === "--headed") {
        isHeaded = true;
      }
    }
    if (!statePath || !viteUrl) {
      process.exitCode = 1;
      return;
    }
    await runDaemon(isHeaded, statePath, isMock, viteUrl);
    return;
  }

  // Parse options
  let projectArg = "";
  let mockMode = false;
  let headed = false;
  let portArg = 0;
  let timeoutMs = 15000;
  const commandArgs = [];

  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "--project" && args[i + 1]) {
      projectArg = args[++i];
    } else if (arg === "--mock") {
      mockMode = true;
    } else if (arg === "--headed") {
      headed = true;
    } else if (arg === "--port" && args[i + 1]) {
      portArg = parseInt(args[++i], 10);
    } else if (arg === "--timeout" && args[i + 1]) {
      timeoutMs = parseInt(args[++i], 10);
    } else if (arg.startsWith("-")) {
      console.error(`Unknown option: ${arg}`);
      printHelp();
      process.exitCode = 1;
      return;
    } else {
      commandArgs.push(arg);
    }
  }

  if (commandArgs.length === 0) {
    console.error("No command specified.");
    printHelp();
    process.exitCode = 1;
    return;
  }

  const command = commandArgs[0];
  const subArgs = commandArgs.slice(1);

  const paths = resolveProjectPaths(projectArg, mockMode);

  // Handle 'close' command directly
  if (command === "close") {
    const session = loadSessionState(paths.floatuiStatePath);
    if (session) {
      if (session.daemonPort) {
        try {
          await callDaemonRpc(session.daemonPort, "close");
        } catch {}
      }
      if (session.daemonPid && isProcessAlive(session.daemonPid)) {
        try { process.kill(session.daemonPid, "SIGTERM"); } catch {}
      }
      if (session.vitePid && isProcessAlive(session.vitePid)) {
        try { process.kill(session.vitePid, "SIGTERM"); } catch {}
      }
      try { unlinkSync(paths.floatuiStatePath); } catch {}
      console.log(`Closed Float DAW UI session for ${paths.projectPath}`);
    } else {
      console.log(`No active Float DAW UI session found for ${paths.projectPath}`);
    }
    return;
  }

  // Connect to session
  const { daemonPort, viteUrl } = await ensureSession({
    ...paths,
    mockMode,
    headed,
    portArg,
    timeoutMs,
  });

  try {
    switch (command) {
      case "open": {
        await callDaemonRpc(daemonPort, "open", { timeoutMs });
        console.log(`Float DAW UI ready at ${viteUrl} (project: ${paths.projectPath}, mock: ${mockMode})`);
        break;
      }

      case "screenshot": {
        const outFile = subArgs[0];
        if (!outFile) {
          console.error("Usage: floatui screenshot <file.png> [--full]");
          process.exitCode = 1;
          return;
        }
        const fullPage = subArgs.includes("--full");
        const resolvedOut = resolve(process.cwd(), outFile);
        await callDaemonRpc(daemonPort, "screenshot", { path: resolvedOut, fullPage });
        console.log(`Saved screenshot to ${resolvedOut}`);
        break;
      }

      case "snapshot": {
        const data = await callDaemonRpc(daemonPort, "snapshot");
        if (!data.snapshot) {
          console.error("window.__FLOAT_AUTOMATION__.snapshot() returned null or is unavailable.");
          process.exitCode = 1;
          return;
        }
        console.log(JSON.stringify(data.snapshot, null, 2));
        break;
      }

      case "actions": {
        const data = await callDaemonRpc(daemonPort, "actions");
        console.log(JSON.stringify(data.actions ?? [], null, 2));
        break;
      }

      case "dom": {
        const selector = subArgs[0];
        const data = await callDaemonRpc(daemonPort, "dom", { selector });
        if (data.html === null) {
          console.error(`Selector not found: ${selector}`);
          process.exitCode = 1;
          return;
        }
        console.log(data.html);
        break;
      }

      case "click": {
        const target = subArgs[0];
        if (!target) {
          console.error("Usage: floatui click <data-testid | selector>");
          process.exitCode = 1;
          return;
        }
        const data = await callDaemonRpc(daemonPort, "click", { target, timeoutMs });
        console.log(`Clicked ${data.clicked}`);
        break;
      }

      case "type": {
        const target = subArgs[0];
        const text = subArgs.slice(1).join(" ");
        if (!target || text === undefined) {
          console.error("Usage: floatui type <selector> <text>");
          process.exitCode = 1;
          return;
        }
        const data = await callDaemonRpc(daemonPort, "type", { target, text, timeoutMs });
        console.log(`Typed into ${data.target}: ${data.text}`);
        break;
      }

      case "press": {
        const key = subArgs[0];
        if (!key) {
          console.error("Usage: floatui press <key>");
          process.exitCode = 1;
          return;
        }
        const data = await callDaemonRpc(daemonPort, "press", { key });
        console.log(`Pressed key: ${data.key}`);
        break;
      }

      case "eval": {
        const code = subArgs.join(" ");
        if (!code) {
          console.error("Usage: floatui eval <javascript>");
          process.exitCode = 1;
          return;
        }
        const data = await callDaemonRpc(daemonPort, "eval", { code });
        console.log(typeof data.result === "object" ? JSON.stringify(data.result, null, 2) : String(data.result));
        break;
      }

      case "console": {
        const data = await callDaemonRpc(daemonPort, "console");
        for (const line of data.logs ?? []) {
          console.log(line);
        }
        break;
      }

      case "set-file": {
        const filePath = subArgs[0];
        if (!filePath) {
          console.error("Usage: floatui set-file <path>");
          process.exitCode = 1;
          return;
        }
        const data = await callDaemonRpc(daemonPort, "set-file", { path: filePath });
        console.log(`Set nextFilePath to: ${data.path}`);
        break;
      }

      default:
        console.error(`Unknown command: ${command}`);
        printHelp();
        process.exitCode = 1;
        return;
    }
  } catch (err) {
    console.error(`Error executing '${command}':`, err.message);
    process.exitCode = 1;
    return;
  }

  // Let detached child handles and HTTP requests finish closing before Node exits.
  // Forced process.exit() can abort libuv on Windows after a fresh open.
}

main().catch((err) => {
  console.error("Fatal floatui error:", err);
  process.exitCode = 1;
});
