import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile, readFile } from "node:fs/promises";
import { exhibitionMethodAllowed } from "./exhibition-policy.mjs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { ExhibitionRunner, verifyAnalysis, externalInstrumentTracks, verifyCapture, exhibitionPrompt } from "./exhibition-runner.mjs";
const catalog = { plugins: [{ id: "vst3:test-synth", backend: "vst3", role: "instrument", available: true }] };
const vstTrack = { track_id: "lead", name: "External Lead", effects: [{ id: "instance", enabled: true, plugin_id: { backend: "vst3", id: "test-synth" } }], clips: [{ content: { type: "midi", value: { notes: [{ key: 60 }] } } }], plugin_health: [{ instance_id: "instance", status: "available" }] };
const analysis = { revision: 3, fidelity: { status: "full" }, truncated: false, project_end_sample: 1000, range: { start_sample: 0, end_sample: 1000 }, analysis: { loudness: { true_peak_dbtp: -2 }, diagnostics: { clipping: [] } } };
test("visitor requests use the default when empty and reject invalid or oversized inputs", () => {
  assert.equal(exhibitionPrompt(), exhibitionPrompt(" \n "));
  assert.match(exhibitionPrompt(), /エレクトロポップ/);
  assert.equal(exhibitionPrompt("  落ち着いたジャズ  "), "落ち着いたジャズ");
  for (const value of [null, 3, {}, "曲".repeat(501)]) assert.throws(() => exhibitionPrompt(value));
});

test("rejects silence, clipping, partial/degraded/stale measurements", () => {
  verifyAnalysis(analysis, 3);
  verifyAnalysis({ ...analysis, fidelity: { status: "degraded", warnings: [{ code: "plugin_load_readiness_unverified" }] } }, 3);
  for (const patch of [
    { revision: 2 }, { fidelity: { status: "degraded" } }, { truncated: true },
    { range: { start_sample: 10, end_sample: 1000 } }, { range: { start_sample: 0, end_sample: 999 } },
    { analysis: { loudness: { true_peak_dbtp: -100 } } }, { analysis: { loudness: { true_peak_dbtp: 0 } } },
    { analysis: { loudness: { true_peak_dbtp: -2 }, diagnostics: { clipping: [{}] } } },
  ]) assert.throws(() => verifyAnalysis({ ...analysis, ...patch }, 3));
});
test("requires a VST instrument with MIDI, not an effect or an empty track", () => {
  assert.equal(externalInstrumentTracks({ tracks: [vstTrack] }, catalog).length, 1);
  assert.equal(externalInstrumentTracks({ tracks: [{ ...vstTrack, clips: [] }] }, catalog).length, 0);
  assert.equal(externalInstrumentTracks({ tracks: [vstTrack] }, { plugins: [{ ...catalog.plugins[0], role: "effect" }] }).length, 0);
});
test("live capture rejects silence, clipping, drops and nonfinite output", () => {
  const good = { frames: 1000, peak: 0.3, rms: 0.1, dropped_samples: 0, non_finite: 0 };
  verifyCapture(good);
  for (const patch of [{ rms: 0 }, { peak: 1 }, { dropped_samples: 1 }, { non_finite: 1 }]) assert.throws(() => verifyCapture({ ...good, ...patch }));
});

async function fixture(t, overrides = {}) {
  const output = await mkdtemp(join(tmpdir(), "float-exhibition-test-"));
  const calls = [];
  const launches = [];
  let playing = false;
  const runner = new ExhibitionRunner({ output, sleep: async () => {
    await new Promise(resolve => setTimeout(resolve, 1));
    if (runner.state.status === "composing" && overrides.autoFinish !== false) {
      runner.progress({ runtimeId: runner.state.runtimeId, model: "GPT-6 Luna · Fast", finished: true });
    }
  }, launch: async directory => {
    launches.push(directory);
    return { close: async () => calls.push(["close"]), rpc: async (method, params) => {
      calls.push([method, params]);
      if (overrides.rpc) { const result = await overrides.rpc(method, params); if (result !== undefined) return result; }
      if (method === "agent_call") return catalog;
      if (method === "query_state") return { revision: 3, sample_rate: 48000, tracks: [vstTrack, { ...vstTrack, track_id: "bass" }, { ...vstTrack, track_id: "chords" }], transport: { playing, position_sample: playing ? 1000 : 0 } };
      if (method === "analyze_project") return analysis;
      if (method === "query_master_meter") return { true_peak_db: -2 };
      if (method === "query_track_meters") return ["lead", "bass", "chords"].map(track_id => ({ track_id, peak_l: 0.2, peak_r: 0.2 }));
      if (method === "capture_stop") return { frames: 1000, peak: 0.3, rms: 0.1, dropped_samples: 0, non_finite: 0 };
      if (method === "transport_control") playing = params.action.action === "play";
      return {};
    } };
  } });
  t.after(async () => { await runner.close(); await rm(output, { recursive: true, force: true }); });
  return { runner, calls, launches };
}

test("showcase edits affect only a disposable copy and reopening restores the source", async t => {
  const { runner, calls, launches } = await fixture(t);
  const source = join(runner.output, "source.floatproj");
  await writeFile(source, "original");
  assert.equal(runner.openDemo(source), true);
  assert.equal(runner.openDemo(source), false);
  await runner.task;
  const id = runner.state.runtimeId;
  assert.equal(runner.state.mode, "showcase");
  assert.equal(runner.canReplay, false);
  await writeFile(join(launches[0], "project.floatproj"), "visitor edits");
  await runner.home();
  assert.equal(runner.runtime, null);
  assert.equal(runner.state.status, "idle");
  runner.openDemo(source); await runner.task;
  assert.notEqual(runner.state.runtimeId, id);
  assert.equal(await readFile(join(launches[1], "project.floatproj"), "utf8"), "original");
  assert.equal(await readFile(source, "utf8"), "original");
  assert.equal(calls.some(([method]) => ["acp_request", "save_project"].includes(method)), false);
});

test("a missing showcase fails safely and host changes are blocked while editing stays available", async t => {
  const { runner } = await fixture(t);
  runner.openDemo(join(runner.output, "missing.floatproj")); await runner.task;
  assert.equal(runner.state.status, "error");
  assert.equal(runner.runtime, null);
  for (const method of ["set_app_settings", "set_plugin_preferences", "save_ai_secret", "return_to_startup_hub", "agent_call"]) {
    assert.equal(exhibitionMethodAllowed(method, "compose"), false);
  }
  assert.equal(exhibitionMethodAllowed("save_project", "showcase"), false);
  assert.equal(exhibitionMethodAllowed("acp_request", "showcase"), false);
  for (const method of ["apply_batch", "undo", "create_midi_clip", "transport_control", "query_state", "get_app_settings"]) {
    assert.equal(exhibitionMethodAllowed(method, "showcase"), true);
  }
  assert.equal(exhibitionMethodAllowed("acp_request", "compose"), true);
});
test("two visitor starts compose from separate empty projects and play from zero", async t => {
  const { runner, calls, launches } = await fixture(t);
  assert.equal(runner.start(), true);
  assert.equal(runner.start(), false);
  await runner.task;
  assert.equal(runner.state.status, "complete");
  assert.equal(runner.state.audioObserved, true);
  const play = calls.findIndex(([method, params]) => method === "transport_control" && params.action.action === "play");
  assert.deepEqual(calls[play - 2], ["transport_control", { action: { action: "seek", sample: 0 } }]);
  assert.ok(calls.findIndex(([method]) => method === "save_project") < play);
  runner.start(); await runner.task;
  assert.equal(runner.state.status, "complete");
  assert.equal(runner.state.cycle, 2);
  assert.notEqual(launches[0], launches[1]);
  assert.equal(calls.filter(([method]) => method === "close").length, 1);
});
test("coordinator leaves all ACP operations to the built-in Partner", async t => {
  const { runner, calls } = await fixture(t);
  runner.start(); await runner.task;
  assert.equal(calls.some(([method]) => method === "acp_request"), false);
  assert.equal(runner.progress({ runtimeId: "old-project", finished: true }), false);
});
test("the selected visitor request is fixed for each newly started demo", async t => {
  const { runner } = await fixture(t);
  runner.start("雨の日のピアノ曲");
  assert.equal(runner.visitorPrompt, "雨の日のピアノ曲");
  assert.equal(runner.start("別の曲"), false);
  assert.equal(runner.visitorPrompt, "雨の日のピアノ曲");
  const ticket = runner.claimToken;
  assert.equal(typeof ticket, "string");
  assert.equal(JSON.stringify(runner.state).includes(ticket), false);
  await runner.task;
  runner.start("次の曲");
  assert.notEqual(runner.claimToken, ticket);
  await runner.task;
});

test("the selected language is validated and fixed for each session", async t => {
  const { runner, launches } = await fixture(t);
  assert.throws(() => runner.start("Idea", "invalid"));
  assert.equal(launches.length, 0);
  runner.start("Gentle jazz", "en");
  assert.equal(runner.visitorLanguage, "en");
  assert.equal(runner.start("Another idea", "ja"), false);
  assert.equal(runner.visitorLanguage, "en");
  await runner.task;
  runner.start("", "ja");
  assert.equal(runner.visitorLanguage, "ja");
  await runner.task;
});
test("replay restarts the completed song from zero without creating or composing another project", async t => {
  const { runner, calls, launches } = await fixture(t);
  assert.equal(runner.replay(), false);
  runner.start(); await runner.task;
  const id = runner.state.runtimeId;
  const count = calls.length;
  assert.equal(runner.replay(), true);
  assert.equal(runner.replay(), false);
  assert.equal(runner.start(), false);
  await runner.task;
  assert.equal(runner.state.status, "complete");
  assert.equal(runner.canReplay, true);
  assert.equal(runner.state.runtimeId, id);
  assert.equal(runner.state.cycle, 1);
  assert.equal(launches.length, 1);
  const replayCalls = calls.slice(count);
  assert.deepEqual(replayCalls.slice(0, 3), [
    ["transport_control", { action: { action: "stop" } }],
    ["transport_control", { action: { action: "seek", sample: 0 } }],
    ["transport_control", { action: { action: "play" } }],
  ]);
  assert.equal(replayCalls.some(([method]) => ["agent_call", "acp_request", "analyze_project", "capture_start"].includes(method)), false);
});
test("stopping a replay keeps the song available for another replay", async t => {
  const { runner, calls } = await fixture(t);
  runner.start(); await runner.task;
  const oldRuntime = runner.runtime;
  const count = calls.length;
  runner.replay();
  await runner.stop();
  assert.equal(runner.state.status, "complete");
  assert.equal(runner.runtime, oldRuntime);
  assert.equal(runner.canReplay, true);
  assert.equal(calls.slice(count).some(([method]) => method === "close"), false);
});
test("missing VST instruments fail before requesting any composition", async t => {
  const { runner } = await fixture(t, { rpc: async method => method === "agent_call" ? { plugins: [] } : undefined });
  runner.start(); await runner.task;
  assert.equal(runner.state.status, "error");
  assert.match(runner.state.description, /外部VST/);
  assert.equal(runner.runtime, null);
});
test("an unhealthy or silent VST cannot become a successful demo", async t => {
  const { runner } = await fixture(t, { rpc: async method => method === "query_track_meters" ? [] : undefined });
  runner.start(); await runner.task;
  assert.equal(runner.state.status, "error");
  assert.match(runner.state.description, /発音/);
  assert.equal(runner.runtime, null);
});
test("stop cancels an in-flight turn, fences restart until cleanup", async t => {
  const { runner, calls } = await fixture(t, { autoFinish: false });
  runner.start();
  while (runner.state.status !== "composing") await new Promise(resolve => setTimeout(resolve, 1));
  assert.equal(runner.start(), false);
  await runner.stop();
  assert.equal(runner.state.status, "cancelled");
  assert.equal(runner.task, null);
  assert.equal(runner.runtime, null);
  assert.ok(calls.some(([method]) => method === "close"));
});
