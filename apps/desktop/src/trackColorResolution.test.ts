import { expect, it } from "vitest";
import { resolveTrackColor, resolveClipColor, TRACK_COLORS } from "./components/trackColors";

it("resolves the same ID independently of filtering, mixer sorting and reload", () => {
  const ids = ["master", "bus", "bass", "drums"];
  const colors = Object.fromEntries(ids.map(id => [id, resolveTrackColor(id)]));
  for (const id of ids.slice().reverse().filter(id => id !== "bus")) {
    expect(resolveTrackColor(id, JSON.parse("{}"))).toBe(colors[id]);
    expect(TRACK_COLORS).toContain(colors[id]);
  }
});
it("shares palette overrides without replacing explicit clip colors", () => {
  const saved = JSON.parse(JSON.stringify({ bass: "#91a38a" }));
  expect(resolveTrackColor("bass", saved)).toBe("#91a38a");
  expect(resolveClipColor(undefined, "bass", saved)).toBe("#91a38a");
  expect(resolveClipColor("#c48872", "bass", saved)).toBe("#c48872");
});
it("ignores malformed persisted and clip colors instead of passing them to renderers", () => {
  const fallback = resolveTrackColor("bass");
  const saved = JSON.parse(JSON.stringify({ bass: "red", keys: 42, pad: "#12345", lead: "#zzzzzz" }));
  for (const id of ["bass", "keys", "pad", "lead"]) expect(resolveTrackColor(id, saved)).toBe(resolveTrackColor(id));
  expect(resolveClipColor("rgb(1,2,3)", "bass", saved)).toBe(fallback);
  expect(resolveClipColor("#ABCDEF", "bass", saved)).toBe("#ABCDEF");
});
