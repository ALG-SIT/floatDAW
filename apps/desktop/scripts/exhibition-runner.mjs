import { mkdir, writeFile, copyFile } from "node:fs/promises";
import { join } from "node:path";
import { randomUUID } from "node:crypto";

import steps from "../src/exhibitionSteps.json" with { type: "json" };
import promptConfig from "../src/exhibitionPrompt.json" with { type: "json" };
export const EXHIBITION_STEPS = steps;

export function exhibitionPrompt(value) {
  if (value === undefined) return promptConfig.defaultPrompt;
  if (typeof value !== "string" || value.length > promptConfig.maxLength) throw new Error("リクエストは500文字以内の文章にしてください。");
  return value.trim() || promptConfig.defaultPrompt;
}

export function verifyAnalysis(analysis, revision) {
  const peak = analysis?.analysis?.loudness?.true_peak_dbtp;
  // External VST offline loading has no readiness handshake. Retain that warning;
  // require live track meters and a lossless RT capture below before declaring completion.
  const fidelityOk = analysis?.fidelity?.status === "full" || (analysis?.fidelity?.status === "degraded" &&
    analysis.fidelity.warnings?.length > 0 && analysis.fidelity.warnings.every(warning => warning.code === "plugin_load_readiness_unverified"));
  if (analysis?.revision !== revision || !fidelityOk || analysis.truncated ||
      !Number.isSafeInteger(analysis.project_end_sample) || !(analysis.project_end_sample > 0) || analysis.range?.start_sample !== 0 ||
      !Number.isSafeInteger(analysis.range?.end_sample) || analysis.range.end_sample < analysis.project_end_sample || !Number.isFinite(peak) || peak < -70 || peak > -0.5 ||
      analysis.analysis?.diagnostics?.clipping?.length > 0) {
    throw new Error("完成音声の測定条件を満たしていません。主催者が音源・音量・解析結果を確認してください。");
  }
}

export function externalInstrumentTracks(project, catalog) {
  const ids = new Set(catalog.plugins.filter(plugin => plugin.backend === "vst3" && plugin.available && plugin.role === "instrument").map(plugin => plugin.id));
  return project.tracks.filter(track => track.clips.some(clip => clip.content?.type === "midi" && clip.content.value?.notes?.length > 0) &&
    track.effects.some(effect => effect.enabled && effect.plugin_id?.backend === "vst3" && ids.has(`vst3:${effect.plugin_id.id}`)));
}

export function verifyCapture(capture) {
  if (!(capture?.frames > 0) || !(capture.rms > 0.000001) || !Number.isFinite(capture.peak) || capture.peak >= 0.99 ||
      capture.dropped_samples !== 0 || capture.non_finite !== 0) throw new Error("実際の再生音声が無音・過大・欠落を含みます。出力とVST音源を確認してください。");
}

const pause = (ms, signal) => new Promise((resolve, reject) => {
  signal.throwIfAborted();
  const abort = () => { clearTimeout(timer); reject(signal.reason); };
  const timer = setTimeout(() => { signal.removeEventListener("abort", abort); resolve(); }, ms);
  signal.addEventListener("abort", abort, { once: true });
});

/** Exhibition orchestration uses the existing authenticated Automation/ACP APIs only. */
export class ExhibitionRunner {
  constructor({ launch, output, timeoutMs = 300_000, sleep = pause }) {
    this.launch = launch;
    this.output = output;
    this.timeoutMs = timeoutMs;
    this.sleep = sleep;
    this.runtime = null;
    this.task = null;
    this.state = { status: "idle", title: "AIと、音楽ができる瞬間へ。", description: "ボタンを押すと、Codexが空のプロジェクトから作曲します。", cycle: 0, tracks: 0, revision: 0, events: [] };
  }
  update(patch) { this.state = { ...this.state, ...patch }; }
  get canReplay() { return Boolean(!this.task && this.runtime && this.completedPlayback && this.state.status === "complete"); }
  /** Open a disposable copy. The native runtime never receives the source path. */
  openDemo(source) {
    if (this.task) return false;
    this.abort = new AbortController();
    this.claimToken = null;
    this.completedPlayback = null;
    this.update({ status: "starting", mode: "showcase", runtimeId: null, tracks: 0, step: 0, model: "Claude Opus 5.5", cycle: this.state.cycle + 1,
      replaying: false, events: [], analysis: null, capture: null, externalTracks: [], audioObserved: false, error: null,
      title: "完成済みデモを開いています", description: "元の曲から、今回だけの編集用コピーを準備します。" });
    this.task = this.loadDemo(source, this.abort.signal).finally(() => { this.task = null; });
    return true;
  }
  async loadDemo(source, signal) {
    try {
      if (this.runtime) { await this.runtime.close(); this.runtime = null; }
      signal.throwIfAborted();
      const id = randomUUID();
      const directory = join(this.output, id);
      await mkdir(directory, { recursive: true });
      await copyFile(source, join(directory, "project.floatproj"));
      signal.throwIfAborted();
      this.runtime = await this.launch(directory, signal, false, "project.floatproj");
      signal.throwIfAborted();
      const project = await this.runtime.rpc("query_state", {}, signal);
      this.update({ status: "complete", runtimeId: id, tracks: project.tracks.length, revision: project.revision,
        title: "AIが制作した完成済みデモ", description: "再生や編集を自由にお試しください。ホームに戻って開き直すと、元の状態に戻ります。" });
    } catch {
      if (this.runtime) { await this.runtime.close(); this.runtime = null; }
      this.update({ status: "error", runtimeId: null, title: "デモを開けませんでした", description: "主催者がデモのファイルと音源の状態を確認してください。" });
    }
  }
  async home() {
    await this.close();
    this.completedPlayback = null;
    this.claimToken = null;
    this.update({ status: "idle", mode: null, runtimeId: null, tracks: 0, step: 0, model: null, replaying: false,
      events: [], analysis: null, capture: null, externalTracks: [], audioObserved: false, error: null,
      title: "音楽が生まれる、その瞬間を。", description: "作曲するか、完成済みデモを開いて体験できます。" });
  }
  replay() {
    if (!this.canReplay) return false;
    this.abort = new AbortController();
    this.update({ status: "playing", replaying: true, title: "完成した曲を、もう一度。", description: "できあがった曲を先頭から再生しています。" });
    this.task = this.playAgain(this.abort.signal).finally(() => { this.task = null; });
    return true;
  }
  async playAgain(signal) {
    const runtime = this.runtime;
    const song = this.completedPlayback;
    const rpc = (method, params = {}) => runtime.rpc(method, params, signal);
    let failed = false;
    try {
      await rpc("transport_control", { action: { action: "stop" } });
      await rpc("transport_control", { action: { action: "seek", sample: 0 } });
      await rpc("transport_control", { action: { action: "play" } });
      const deadline = Date.now() + 120_000;
      while (true) {
        signal.throwIfAborted();
        await this.sleep(250, signal);
        const current = await rpc("query_state");
        if (current.tracks.some(track => track.plugin_health?.some(health => song.externalInstances.includes(health.instance_id) && health.status !== "available"))) throw new Error("外部VSTの応答を確認できませんでした。");
        if (current.transport.position_sample >= song.endSample) break;
        if (!current.transport.playing || Date.now() > deadline) throw new Error("再生が途中で停止しました。");
      }
      await rpc("transport_control", { action: { action: "stop" } });
    } catch (error) {
      if (!signal.aborted || signal.reason?.message !== "展示デモを停止しました。") {
        failed = true;
        this.update({ status: "error", title: "再生を停止しました", description: error.message });
      }
    } finally {
      await runtime.rpc("transport_control", { action: { action: "stop" } }).catch(() => {});
      this.update({ replaying: false });
      if (failed) { this.completedPlayback = null; await runtime.close(); this.runtime = null; }
      else this.update({ status: "complete", title: "できあがった曲を、もう一度。", description: "もう一度再生するか、ホームに戻って別の体験を選べます。" });
    }
  }
  /** Accept lifecycle notifications from the mounted AI Partner, never a claim of audio quality. */
  progress(value) {
    if (!this.task || value?.runtimeId !== this.state.runtimeId || this.state.status !== "composing") return false;
    if (value.failed === true) this.abort.abort(new Error("AIパートナーの制作を継続できません。接続・ログイン・モデル設定を確認してください。"));
    if (typeof value.model === "string") this.update({ model: value.model.slice(0, 120) });
    if (Number.isInteger(value.step) && value.step >= 1 && value.step <= EXHIBITION_STEPS.length) {
      const [title, description] = EXHIBITION_STEPS[value.step - 1];
      this.update({ step: value.step, title, description });
    }
    if (value.finished === true) this.partnerFinished = true;
    return true;
  }
  start(prompt, language = "ja") {
    if (this.task) return false;
    if (!["ja", "en"].includes(language)) throw new Error("Unsupported exhibition language");
    this.visitorLanguage = language;
    this.visitorPrompt = exhibitionPrompt(prompt);
    this.claimToken = randomUUID();
    this.completedPlayback = null;
    this.abort = new AbortController();
    this.partnerFinished = false;
    this.partnerClaimed = false;
    this.update({ status: "starting", mode: "compose", replaying: false, title: "新しい曲を準備しています", description: "今回だけの空のプロジェクトを開きます。", cycle: this.state.cycle + 1, step: 0, tracks: 0, revision: 0, events: [], error: null, model: null, runtimeId: null, analysis: null, externalTracks: [], capture: null, audioObserved: false });
    this.task = this.run(this.abort.signal).finally(() => { this.task = null; });
    return true;
  }
  async stop() {
    if (this.task) { this.abort.abort(new Error("展示デモを停止しました。")); await this.task; }
    if (this.runtime) await this.runtime.rpc("transport_control", { action: { action: "stop" } });
  }
  async close() {
    await this.stop();
    if (this.runtime) { await this.runtime.close(); this.runtime = null; }
  }
  async run(signal) {
    let finishingDeadline;
    const deadline = setTimeout(() => this.abort.abort(new Error("制作の制限時間を超えました。もう一度開始できます。")), this.timeoutMs);
    try {
      if (this.runtime) { await this.runtime.close(); this.runtime = null; }
      signal.throwIfAborted();
      const id = randomUUID();
      const directory = join(this.output, id);
      await mkdir(directory, { recursive: true });
      this.runtime = await this.launch(directory, signal);
      const runtime = this.runtime;
      const rpc = (method, params = {}) => runtime.rpc(method, params, signal);
      const catalog = await rpc("agent_call", { method: "get_plugin_catalog", params: { role: "instrument", usable_only: true, limit: 200 } });
      if (!catalog.plugins?.some(plugin => plugin.backend === "vst3" && plugin.available)) throw new Error("利用可能な外部VST音源がありません。主催者がスキャンとライセンスを確認してください。");
      this.update({ status: "composing", runtimeId: id, title: "AIパートナーへ接続しています", description: "Float DAWのAIパートナーでCodexを起動します。" });
      // The existing ExternalPartnerPanel owns ACP, settings, prompts, polling and conversation.
      // This coordinator only owns project lifecycle, independent measurement and playback.
      while (!this.partnerFinished) {
        signal.throwIfAborted();
        await this.sleep(350, signal);
        const project = await rpc("query_state");
        this.update({ tracks: project.tracks.length, revision: project.revision });
      }
      signal.throwIfAborted();
      if (!this.state.model) throw new Error("AIパートナーのモデル設定が確認できませんでした。");
      clearTimeout(deadline);
      finishingDeadline = setTimeout(() => this.abort.abort(new Error("音声の測定・再生が制限時間を超えました。")), 120_000);
      this.update({ status: "analyzing", title: "できた曲を測定しています", description: "音が入っているか、音量が大きすぎないかを実際のレンダーで確認します。" });
      await rpc("transport_control", { action: { action: "stop" } });
      const project = await rpc("query_state");
      const externalTracks = externalInstrumentTracks(project, catalog);
      if (!externalTracks.length) throw new Error("音符を持つ外部VST音源トラックがありません。AIパートナーの制作結果を確認してください。");
      const externalInstances = externalTracks.flatMap(track => track.effects.filter(effect => effect.plugin_id?.backend === "vst3").map(effect => effect.id));
      if (externalInstances.some(id => !project.tracks.some(track => track.plugin_health?.some(health => health.instance_id === id && health.status === "available")))) {
        throw new Error("外部VSTの起動を確認できませんでした。プラグインホストを確認してください。");
      }
      const analysis = await rpc("analyze_project", { range: null });
      verifyAnalysis(analysis, project.revision);
      if (project.tracks.length < 3) throw new Error("必要なパートがまだ完成していません。もう一度開始できます。");
      await rpc("save_project");
      const verification = { model: this.state.model, revision: project.revision, tracks: project.tracks.length, externalTracks: externalTracks.map(track => ({ id: track.track_id, name: track.name })), analysis };
      await writeFile(join(directory, "verification.json"), JSON.stringify(verification, null, 2));
      await rpc("transport_control", { action: { action: "seek", sample: 0 } });
      await rpc("capture_start", { path: join(directory, "playback.wav"), sample_rate: project.sample_rate });
      await rpc("transport_control", { action: { action: "play" } });
      this.update({ status: "playing", title: "たった今、生まれた音楽です。", description: "外部VSTの実際の発音を確認しながら再生しています。人とAIが同じプロジェクトを編集できる。それがFloat DAWです。", analysis: { peak: analysis.analysis.loudness.true_peak_dbtp, fidelity: analysis.fidelity.status }, externalTracks: externalTracks.map(track => track.name) });
      const audibleTracks = new Set();
      const playbackDeadline = Date.now() + 120_000;
      while (true) {
        await this.sleep(250, signal);
        const current = await rpc("query_state");
        const meter = await rpc("query_master_meter");
        const trackMeters = await rpc("query_track_meters");
        for (const track of externalTracks) {
          const meter = trackMeters.find(meter => meter.track_id === track.track_id);
          if (meter && Math.max(meter.peak_l, meter.peak_r) > 0.0003) audibleTracks.add(track.track_id);
        }
        if (current.tracks.some(track => track.plugin_health?.some(health => externalInstances.includes(health.instance_id) && health.status !== "available"))) throw new Error("再生中に外部VSTの応答が不安定になりました。");
        if (Number.isFinite(meter.true_peak_db) && meter.true_peak_db > -70) this.update({ audioObserved: true });
        if (current.transport.position_sample >= analysis.project_end_sample) break;
        if (!current.transport.playing || Date.now() > playbackDeadline) throw new Error("再生が途中で停止しました。音声出力を確認してください。");
      }
      await rpc("transport_control", { action: { action: "stop" } });
      const capture = await rpc("capture_stop");
      verifyCapture(capture);
      if (!externalTracks.every(track => audibleTracks.has(track.track_id))) throw new Error("外部VSTトラックの発音を確認できませんでした。");
      // Playback can defer external state capture. Save once more with transport stopped.
      await rpc("save_project");
      const saved = await rpc("query_state");
      await writeFile(join(directory, "verification.json"), JSON.stringify({ ...verification, saved_revision: saved.revision,
        plugin_state_capture_deferred: saved.plugin_state_capture_deferred, plugin_state_capture_incomplete: saved.plugin_state_capture_incomplete,
        capture, audibleExternalTracks: [...audibleTracks] }, null, 2));
      if (!this.state.audioObserved) throw new Error("実時間の音声出力を確認できませんでした。出力デバイスを確認してください。");
      this.completedPlayback = { endSample: analysis.project_end_sample, externalInstances };
      this.update({ status: "complete", revision: saved.revision, title: "あなたとAIの一曲が、完成しました。", description: "もう一度再生するか、ホームに戻って別の体験を選べます。", capture: { peak: capture.peak, rms: capture.rms, dropped: capture.dropped_samples } });
    } catch (error) {
      this.update({ status: signal.aborted && signal.reason?.message === "展示デモを停止しました。" ? "cancelled" : "error", title: "デモを停止しました", description: signal.reason?.message ?? error.message });
    } finally {
      clearTimeout(deadline);
      clearTimeout(finishingDeadline);
      if (this.runtime) await this.runtime.rpc("transport_control", { action: { action: "stop" } }).catch(() => {});
      if (this.state.status !== "complete" && this.runtime) { await this.runtime.close(); this.runtime = null; }
    }
  }
}
