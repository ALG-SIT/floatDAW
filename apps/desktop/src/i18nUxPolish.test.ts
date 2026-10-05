import { describe, expect, it } from "vitest";
import { en } from "./locales/en";
import { ja } from "./locales/ja";

describe("UX polish locale keys", () => {
  it("localizes piano-roll snap options instead of hardcoding English", () => {
    expect(en["piano.snapBar"]).toBe("Bar");
    expect(ja["piano.snapBar"]).toBe("小節");
    expect(ja["piano.snapBeat"]).toBe("1/4（拍）");
  });

  it("gives AI stop and draft discard their own labels", () => {
    expect(ja["partner.stop"]).toBe("停止");
    expect(en["partner.stop"]).toBe("Stop");
    expect(ja["partner.discardDraft"]).toBe("破棄");
    expect(en["partner.discardDraft"]).toBe("Discard draft");
  });

  it("keeps the default input label short enough for the track header", () => {
    expect(en["track.defaultInput"].length).toBeLessThanOrEqual(16);
    expect(ja["track.defaultInput"]).toBe("入力: 既定");
  });

  it("uses one product name per built-in instrument in Japanese", () => {
    expect(ja["sampler.title"]).toBe("Float サンプラー");
    expect(ja["cmd.loadSynthPreset"]).toContain("Float シンセ");
    expect(ja["cmd.loadSynthPreset"]).not.toContain("Synth");
  });
});
