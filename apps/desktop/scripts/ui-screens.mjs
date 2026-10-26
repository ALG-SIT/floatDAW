#!/usr/bin/env node
// Dev-only visual check: boots Vite, mocks the Tauri IPC with a realistic 8-track
// fixture in Chromium and writes screenshots. Not part of the production bundle.
//   PLAYWRIGHT_BROWSERS_PATH=/opt/pw-browsers node scripts/ui-screens.mjs \
//     [--out DIR] [--bottom PX] [--port 1433] [--sizes 1920x1200,1280x800] [--only name,name]
import { chromium } from "@playwright/test";
import { spawn } from "node:child_process";
import { mkdirSync, readdirSync } from "node:fs";
import { join } from "node:path";

const arg = (n, d) => { const i = process.argv.indexOf(`--${n}`); return i > 0 ? process.argv[i + 1] : d; };
const out = arg("out", "/tmp/float-ui-screens");
const port = Number(arg("port", 1433));
const sizes = arg("sizes", "1920x1200,1280x800").split(",").map(s => s.split("x").map(Number));
const bottomHeight = arg("bottom", "");
const only = arg("only", "").split(",").filter(Boolean);
mkdirSync(out, { recursive: true });

const Q = 960_000, BAR = Q * 4;
const fx = (id, plugin, params = {}) => ({ id, stable_slot_id: id, plugin_id: { backend: "built_in", id: plugin }, enabled: true, params, state_ref: null, latency_samples: 0 });
const note = (start, len, key, velocity = 100) => ({ start, len, key, velocity });
const audioClip = (id, bar, bars, media) => ({ clip_id: id, placement: { type: "musical", start: bar * BAR }, extent: { type: "musical", len: bars * BAR },
  content: { type: "audio", value: { media_id: media, source_start: 0, source_len: 48000 * 8 * bars, stretch: { type: "none" } } }, fades: { fade_in: null, fade_out: null }, gain_db: 0 });
const midiClip = (id, bar, bars, notes) => ({ clip_id: id, placement: { type: "musical", start: bar * BAR }, extent: { type: "musical", len: bars * BAR },
  content: { type: "midi", value: { notes, events: [], local_start: 0, local_len: bars * BAR } }, fades: { fade_in: null, fade_out: null }, gain_db: 0 });
const chordNotes = (bars) => { const n = []; for (let b = 0; b < bars * 4; b++) for (const k of [48 + (b % 4) * 2, 55, 60 + (b % 3) * 4]) n.push(note(b * Q, Q * 0.9, k, 70 + (b * 7) % 50)); return n; };
const mk = (track_id, name, kind, effects, clips, gain_db = 0, pan = 0) => ({ track_id, kind, name, gain_db, pan, mute: false, solo: false, effects, plugin_health: [], automation: [], clips });
const tracks = [
  mk("t-drums", "Drums", "audio", [fx("fx-d1", "float.eq"), fx("fx-d2", "float.comp")], [audioClip("c-drums1", 0, 8, "m1"), audioClip("c-drums2", 8, 8, "m1")], -3),
  mk("t-bass", "Bass", "midi", [fx("syn-b", "float.synth"), fx("fx-b1", "float.comp")], [midiClip("c-bass", 0, 8, chordNotes(8).filter(n => n.key < 56))], -4, -0.1),
  mk("t-keys", "Keys", "midi", [fx("syn-k", "float.synth"), fx("fx-k1", "float.eq"), fx("fx-k2", "float.reverb")], [midiClip("c-keys", 2, 6, chordNotes(6)), midiClip("c-keys2", 16, 4, chordNotes(4))], -6, 0.2),
  mk("t-lead", "Lead Synth", "midi", [fx("syn-l", "float.synth"), fx("fx-l1", "float.chorus")], [midiClip("c-lead", 8, 8, chordNotes(8).map(n => ({ ...n, key: n.key + 12 })))], -7, 0.35),
  mk("t-vox", "Vocal", "audio", [fx("fx-v1", "float.eq"), fx("fx-v2", "float.comp"), fx("fx-v3", "float.reverb")], [audioClip("c-vox", 4, 12, "m2")], -2),
  mk("t-gtr", "Guitar", "audio", [fx("fx-g1", "float.eq")], [audioClip("c-gtr", 8, 8, "m3")], -5, -0.4),
  mk("t-bus", "Reverb Bus", "bus", [fx("fx-r1", "float.reverb")], [], -8),
  mk("t-fx", "FX Hits", "audio", [], [audioClip("c-fx", 16, 2, "m4")], -9),
  mk("t-master", "Master", "master", [fx("fx-m1", "float.limiter")], [], 0),
];
const sections = ["Intro", "Verse", "Chorus", "Bridge", "Outro"].map((name, i) => ({ id: `mk-${i}`, name, position: { type: "musical", start: [0, 4, 12, 20, 28][i] * BAR } }));
const project = {
  project_path: "/tmp/ui-screens.floatproj", load_notice: null, revision: 12, has_unsaved_changes: true, sample_rate: 48000, tempo_bpm: 124,
  tempo_changes: [{ id: "tempo-0", start_beat: 0, start_sample: 0, bpm: 124, curve: "constant" }, { id: "tempo-1", start_beat: 61_440_000, start_sample: 1486452, bpm: 132, curve: "constant" }],
  meter_segments: [{ id: "m0", start_beat: 0, time_signature: { numerator: 4, denominator: 4 } }],
  tracks, sends: [{ source: "t-keys", destination: "t-bus", gain: 0.5, enabled: true, pre_fader: false }, { source: "t-vox", destination: "t-bus", gain: 0.35, enabled: true, pre_fader: false }],
  markers: sections, prior_history: [], prior_history_truncated: false,
  history: [0, 1, 2, 3].map(i => ({ history_entry_id: i, actor: i === 2 ? { type: "ai", session_id: "s1" } : { type: "user" }, label: ["Add track Drums", "Move clip", "AI: tighten bass", "Set tempo 124"][i], timestamp: Date.now() - i * 60000,
    diff_summary: { change_count: 1, affected_entities: 1, destructive_effects: 0, operations: ["add"] }, diff: { changes: [], impact: { affected_entities: 1, destructive_effects: 0 } }, source: "ui", action_id: "a", undo_label: "x", base_snapshot_id: "a", resulting_snapshot_id: "b" })),
  can_undo: true, can_redo: false,
  transport: { playing: false, position_sample: 0, musical: { bar: 1, beat: 1, tick: 0 }, loop_enabled: false, loop_start: 0, loop_end: 0, metronome_enabled: false, metronome_volume: 0.7 },
  backend: { state: "ready", detail: "mock", events: [], sr_mode: { is_resampled: false, device_sr: 48000, project_sr: 48000 } },
  media_issues: [], recording: { recording: false, armed_track: null, input_source: null, input_level: 0, received_note: null, preview_frames: 0, dropped_samples: 0, count_in_bars: 0 },
};
const editorState = { instance_id: "syn-k", name: "Float Synth", plugin_id: { backend: "built_in", id: "float.synth" }, enabled: true, revision: 1, graph_generation: 1, parameters: [], media_slots: [] };

const initScript = ({ project, editorState }) => {
  const cbs = new Map(); let cid = 0;
  const settings = { general: { language: "en", terminology_mode: "friendly" }, audio: { output_device: null, sample_rate: null, buffer_size: null, default_input_device: null, metronome_volume: 0.7 }, library: { loop_folders: [] },
    ai: { provider: "ollama", endpoint: "http://127.0.0.1:11434", model: "llama3", timeout_seconds: null, cloud_consent: false, jev_enabled: false, jev_endpoint: "", jev_model: "", jev_cloud_consent: false } };
  window.__TAURI_INTERNALS__ = {
    transformCallback(cb) { const id = ++cid; cbs.set(id, cb); return id; }, unregisterCallback(id) { cbs.delete(id); }, convertFileSrc: (p) => `asset://localhost/${p}`,
    async invoke(cmd) {
      switch (cmd) {
        case "get_startup_state": return { phase: "ready", error: null };
        case "query_state": return structuredClone(project);
        case "get_app_settings": return structuredClone(settings);
        case "get_plugin_editor_state": return structuredClone(editorState);
        case "mcp_endpoint_info": return { url: null, executable_path: null, project_path: project.project_path };
        case "plugin:event|listen": return 1;
        case "list_drafts": case "list_loop_library": case "list_http_grants": case "get_parameter_metadata": case "get_plugin_bus_layouts": case "output_devices": case "recording_inputs": return [];
        default: return null;
      }
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
};

const vite = spawn(process.platform === "win32" ? "bun.exe" : "bun", ["run", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { stdio: "ignore" });
const base = `http://127.0.0.1:${port}`;
for (let i = 0; i < 60; i++) { try { if ((await fetch(base)).ok) break; } catch { /* not up yet */ } await new Promise(r => setTimeout(r, 500)); }

const exe = (() => { const root = process.env.PLAYWRIGHT_BROWSERS_PATH; if (!root) return undefined;
  const d = readdirSync(root).find(n => n.startsWith("chromium-")); return d ? join(root, d, "chrome-linux", "chrome") : undefined; })();
const browser = await chromium.launch({ executablePath: exe, args: ["--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader"] });
const log = [];
try {
  for (const [w, h] of sizes) {
    const ctx = await browser.newContext({ viewport: { width: w, height: h } });
    ctx.setDefaultTimeout(4000);
    await ctx.addInitScript(initScript, { project, editorState });
    if (bottomHeight) await ctx.addInitScript((v) => { try { localStorage.setItem("float-bottom-height", v); } catch {} }, bottomHeight);
    const open = async (url = "/") => { const p = await ctx.newPage(); p.on("pageerror", e => log.push(`${w}: pageerror ${e.message}`));
      p.on("console", m => m.type() === "error" && log.push(`${w}: console ${m.text().slice(0, 200)}`)); await p.goto(base + url); return p; };
    const shot = async (p, name) => { if (only.length && !only.includes(name)) return; await p.waitForTimeout(300); await p.screenshot({ path: join(out, `${name}-${w}x${h}.png`) }); };
    const tab = (p, n) => p.getByRole("tab", { name: n, exact: true }).first();
    const clickTrack = (p, n) => p.locator(".track-header-title").getByText(n, { exact: true }).click();
    const clickClip = async (p, id) => { const b = await p.locator(`[data-clip-id="${id}"]`).first().boundingBox(); await p.mouse.click(b.x + 30, b.y + 14); };
    const step = async (name, fn) => { console.error(`${w}: ${name}`); try { await fn(); } catch (e) { log.push(`${w}: step ${name} failed: ${String(e.message).split("\n")[0]}`); } };

    const p = await open();
    await p.waitForSelector(".track-header-title");
    await step("nosel", () => shot(p, "01-no-selection"));
    if (arg("probe", "")) await step("probe", async () => console.error(JSON.stringify(await p.evaluate(arg("probe", "")), null, 1)));
    await step("mixer", async () => { await tab(p, "Mixer").click(); await shot(p, "02-mixer"); });
    await step("device", async () => { await clickTrack(p, "Keys"); await tab(p, "Mixer").click(); await shot(p, "03-device-chain"); });
    await step("piano", async () => { await clickClip(p, "c-keys"); await tab(p, "Piano Roll").click(); await shot(p, "04-piano-roll"); });
    await step("inspector", async () => { if (!(await tab(p, "Inspector").isVisible())) await p.locator(".details-toggle").click(); await tab(p, "Inspector").click(); await shot(p, "05-inspector-clip"); });
    await step("partner", async () => { if (!await tab(p, "Partner").isVisible()) await p.locator(".context-toggle").click(); await tab(p, "Partner").click(); await shot(p, "06-partner"); });
    await step("analysis", async () => { await tab(p, "Analysis").click(); await shot(p, "07-analysis"); });
    await step("history", async () => { await tab(p, "History").click(); await shot(p, "08-history"); });
    await step("tempo", async () => { await p.locator(".tempo-map-popover summary").click(); await shot(p, "09-tempo-map"); await p.keyboard.press("Escape"); });
    await step("export", async () => { await p.getByRole("button", { name: "Commands", exact: true }).click(); await p.getByTestId("command-palette").getByRole("combobox").fill("Export WAV"); await p.getByTestId("command-palette").getByRole("combobox").press("Enter"); await shot(p, "10-export"); await p.keyboard.press("Escape"); });
    await step("settings", async () => { await p.getByRole("button", { name: "Commands", exact: true }).click(); await p.getByTestId("command-palette").getByRole("combobox").fill("Settings"); await p.getByTestId("command-palette").getByRole("combobox").press("Enter"); await p.waitForSelector('[role="dialog"]', { timeout: 2000 }); await shot(p, "11-settings"); });
    await p.close();
    await step("plugin-editor", async () => { const q = await open("/index.html?plugin-editor=syn-k"); await q.waitForTimeout(800); await shot(q, "12-plugin-editor"); await q.close(); });
    await ctx.close();
  }
} finally { await browser.close(); vite.kill(); }
console.log(log.length ? log.join("\n") : "no errors");
console.log(`screenshots in ${out}`);
