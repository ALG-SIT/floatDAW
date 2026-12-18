// @vitest-environment jsdom
// 確定直後に編集前の状態が見えないこと。反映を100ms遅らせた疑似バックエンドで、
// rAFごとにDOM寸法を採取して検証する。
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Timeline from "./Timeline";
import { I18nProvider } from "./i18n";
import type { Batch, ClipDetail, MarkerDetail, TrackDetail } from "./types";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => null) }));
vi.mock("./WebGL2Renderer", () => ({ WebGL2Renderer: class {
  resize() {} draw() {} destroy() {} dispose() {}
} }));

const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
const LATENCY = 100;

const audioClip = (clipId: string, start = 0): ClipDetail => ({
  clip_id: clipId,
  placement: { type: "absolute", start },
  extent: { type: "samples", len: 48_000 },
  content: { type: "audio", value: { media_id: "media", source_start: start, source_len: 48_000, stretch: { type: "none" } } },
  fades: { fade_in: null, fade_out: null },
  gain_db: 0,
});
const audioTrack = (trackId: string, clips: ClipDetail[]): TrackDetail => ({
  track_id: trackId, kind: "audio", name: trackId, gain_db: 0, pan: 0,
  mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips,
});

/** 遅延付きで、トリム・移動・複製・マーカー移動・ループ設定を解釈する疑似バックエンド。 */
function Daw({ scope = "project-a", onReady }: { scope?: string; onReady?: (setScope: (scope: string) => void) => void }) {
  const [tracks, setTracks] = useState<TrackDetail[]>([audioTrack("track", [audioClip("a", 48_000)]), audioTrack("target", [])]);
  const [markers, setMarkers] = useState<MarkerDetail[]>([{ id: "m", name: "M", position: { type: "absolute", start: 24_000 } }]);
  const [loop, setLoop] = useState({ enabled: false, start: 0, end: 0 });
  const [currentScope, setCurrentScope] = useState(scope);
  onReady?.(setCurrentScope);
  const interpret = async (batch: Batch) => {
    await sleep(LATENCY);
    for (const command of batch.commands) {
      const payload = command.payload as Record<string, never> & { clip?: string; to?: ClipDetail["placement"]; track?: string;
        new_clip_id?: string; source_clip_id?: string; at?: ClipDetail["placement"]; target_track_id?: string;
        new_length?: { type: "samples"; value: number }; marker_id?: string; position?: MarkerDetail["position"];
        start_sample?: number; end_sample?: number; enabled?: boolean };
      if (command.kind === "move_clip") {
        setTracks(current => {
          const clip = current.flatMap(track => track.clips).find(item => item.clip_id === payload.clip)!;
          return current.map(track => ({ ...track, clips: [
            ...track.clips.filter(item => item.clip_id !== payload.clip),
            ...(track.track_id === payload.track ? [{ ...clip, placement: payload.to! }] : []),
          ] }));
        });
      } else if (command.kind === "duplicate_clip") {
        setTracks(current => {
          const clip = current.flatMap(track => track.clips).find(item => item.clip_id === payload.source_clip_id)!;
          return current.map(track => track.track_id === payload.target_track_id
            ? { ...track, clips: [...track.clips, { ...clip, clip_id: payload.new_clip_id!, placement: payload.at! }] } : track);
        });
      } else if (command.kind === "trim_clip") {
        setTracks(current => current.map(track => ({ ...track, clips: track.clips.map(item => item.clip_id === payload.clip
          ? { ...item, extent: { type: "samples" as const, len: payload.new_length!.value } } : item) })));
      } else if (command.kind === "move_marker") {
        setMarkers(current => current.map(marker => marker.id === payload.marker_id ? { ...marker, position: payload.position! } : marker));
      } else if (command.kind === "set_loop_region") {
        setLoop({ enabled: payload.enabled!, start: payload.start_sample!, end: payload.end_sample! });
      }
    }
    return true;
  };
  return (
    <I18nProvider>
      <Timeline
        tracks={tracks} markers={markers} sampleRate={48000} tempoBpm={120} revision={0} playheadSample={0} playing={false}
        selectedClipIds={new Set()} lastSelectedClipId={null} snapMode="off" onSnapModeChange={() => {}}
        onSelectionChange={() => {}} onApplyBatch={interpret} onApplyInternalBatch={interpret} onConsolidate={() => {}}
        loopEnabled={loop.enabled} loopStart={loop.start} loopEnd={loop.end} expandedTrackIds={new Set()} parameterMetadata={[]}
        projectScope={currentScope}
      />
    </I18nProvider>
  );
}

let root: ReturnType<typeof createRoot>;
let host: HTMLElement;
let container: HTMLElement;
let setScope: (scope: string) => void = () => {};

beforeEach(async () => {
  vi.spyOn(HTMLCanvasElement.prototype, "clientWidth", "get").mockReturnValue(1000);
  vi.spyOn(HTMLCanvasElement.prototype, "clientHeight", "get").mockReturnValue(200);
  HTMLElement.prototype.setPointerCapture = vi.fn();
  SVGElement.prototype.setPointerCapture = vi.fn();
  host = document.createElement("div"); document.body.append(host);
  root = createRoot(host);
  await act(async () => root.render(<Daw onReady={fn => { setScope = fn; }} />));
  container = host.querySelector<HTMLElement>(".timeline-container")!;
});
afterEach(async () => { await act(async () => root.unmount()); document.body.innerHTML = ""; vi.restoreAllMocks(); });

const send = (type: string, x: number, y: number, extra: MouseEventInit = {}, target: HTMLElement = container) =>
  target.dispatchEvent(new MouseEvent(type, { bubbles: true, clientX: x, clientY: y, ...extra }));
const sendInAct = (type: string, x: number, y: number, extra: MouseEventInit = {}, target: HTMLElement = container) =>
  act(async () => { send(type, x, y, extra, target); });

const shape = (clipId: string) => {
  const region = document.querySelector<HTMLElement>(`[data-clip-id="${clipId}"]`);
  return region ? `${region.style.left}|${region.style.width}|${region.style.top}` : null;
};

/** actの外でReactを自然に描画させ、rAFごとに`read`の値を採取する。 */
async function releaseAndSample<T>(release: () => void, read: () => T, durationMs = 320) {
  const env = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
  const previous = env.IS_REACT_ACT_ENVIRONMENT;
  env.IS_REACT_ACT_ENVIRONMENT = false;
  const samples: T[] = [];
  try {
    release();
    const end = performance.now() + durationMs;
    // 負荷で rAF が間引かれても検証フレーム数を確保するため、時間と最低フレーム数の両方を満たすまで採る。
    while (performance.now() < end || samples.length < 9) { await frame(); samples.push(read()); }
  } finally { env.IS_REACT_ACT_ENVIRONMENT = previous; }
  return samples;
}

describe("タイムラインの確定直後表示（IPC遅延100ms）", () => {
  it("リージョンの長さ変更を確定してから反映まで、編集前の幅が1フレームも出ない", async () => {
    const before = shape("a")!;
    const region = document.querySelector<HTMLElement>('[data-clip-id="a"]')!;
    const right = parseFloat(region.style.left) + parseFloat(region.style.width) - 2;
    await sendInAct("pointermove", right, 60);
    await sendInAct("pointerdown", right, 60);
    await sendInAct("pointermove", right + 40, 60);
    const dragged = shape("a")!;
    expect(dragged).not.toBe(before);
    const samples = await releaseAndSample(() => send("pointerup", right + 40, 60), () => shape("a"));
    expect(samples.length).toBeGreaterThan(8);
    expect(samples.filter(value => value === before)).toHaveLength(0);
    expect(new Set(samples).size).toBe(1);
  });

  it("リージョンの移動を確定してから反映まで、編集前の位置が1フレームも出ない", async () => {
    const before = shape("a")!;
    const region = document.querySelector<HTMLElement>('[data-clip-id="a"]')!;
    const middle = parseFloat(region.style.left) + parseFloat(region.style.width) / 2;
    await sendInAct("pointerdown", middle, 60);
    await sendInAct("pointermove", middle + 80, 60);
    await sendInAct("pointermove", middle + 90, 60);
    const samples = await releaseAndSample(() => send("pointerup", middle + 90, 60), () => shape("a"));
    expect(samples.length).toBeGreaterThan(8);
    expect(samples.filter(value => value === before)).toHaveLength(0);
    expect(new Set(samples).size).toBe(1);
  });

  it("Option複製を確定すると、反映待ちの間も元と複製の2つが毎フレーム見える", async () => {
    const region = document.querySelector<HTMLElement>('[data-clip-id="a"]')!;
    const middle = parseFloat(region.style.left) + parseFloat(region.style.width) / 2;
    await sendInAct("pointerdown", middle, 60, { altKey: true });
    await sendInAct("pointermove", middle + 120, 60, { altKey: true });
    const samples = await releaseAndSample(() => send("pointerup", middle + 120, 60, { altKey: true }),
      () => document.querySelectorAll("[data-clip-id]").length);
    expect(samples.length).toBeGreaterThan(8);
    expect(samples.every(count => count === 2)).toBe(true);
  });

  it("マーカーの移動を確定してから反映まで、編集前の位置が1フレームも出ない", async () => {
    const marker = () => document.querySelector<HTMLElement>(".timeline-marker")!;
    const read = () => marker().style.left;
    const before = read();
    const x = parseFloat(before) + 2;
    await sendInAct("pointerdown", x, 10, {}, marker());
    await sendInAct("pointermove", x + 40, 10);
    const samples = await releaseAndSample(() => send("pointerup", x + 40, 10), read);
    expect(samples.length).toBeGreaterThan(8);
    expect(samples.filter(value => value === before)).toHaveLength(0);
    expect(new Set(samples).size).toBe(1);
  });

  it("ループ範囲の設定を確定してから反映まで、ハイライトが消えない", async () => {
    const lane = document.querySelector<HTMLElement>(".timeline-marker-lane")!;
    await sendInAct("pointerdown", 100, 10, { shiftKey: true }, lane);
    await sendInAct("pointermove", 300, 10, { shiftKey: true });
    expect(document.querySelector(".timeline-loop-highlight")).not.toBeNull();
    const samples = await releaseAndSample(() => send("pointerup", 300, 10, { shiftKey: true }),
      () => document.querySelector(".timeline-loop-highlight") !== null);
    expect(samples.length).toBeGreaterThan(8);
    expect(samples.every(Boolean)).toBe(true);
  });

  it("プロジェクト切替（projectScope変更）で保持を破棄して実際の状態へ戻る", async () => {
    const before = shape("a")!;
    const region = document.querySelector<HTMLElement>('[data-clip-id="a"]')!;
    const middle = parseFloat(region.style.left) + parseFloat(region.style.width) / 2;
    await sendInAct("pointerdown", middle, 60);
    await sendInAct("pointermove", middle + 80, 60);
    await sendInAct("pointermove", middle + 90, 60);
    await sendInAct("pointerup", middle + 90, 60);
    expect(shape("a")).not.toBe(before);
    await act(async () => setScope("project-b"));
    expect(shape("a")).toBe(before);
    await act(async () => { await sleep(LATENCY + 60); });
  });
});
