// @vitest-environment jsdom
import { it, expect } from "vitest";
import { aiServices, DEFAULT_AI, reasoningCurrent, reasoningLevels, saveApiChoice, selectApiService, withReasoning } from "./partnerProviders";
it("restores advertised API models and the chosen reasoning level per service", () => {
  const ai = {
    ...DEFAULT_AI,
    provider: "lm_studio",
    model: "qwen3",
    partner_reasoning: true,
    partner_effort: "high",
  } as const;
  saveApiChoice(ai);
  const service = aiServices(ai).find((item) => item.id === "lm_studio")!;
  expect(selectApiService(DEFAULT_AI, service, [{ id: "other" }, { id: "qwen3" }])).toMatchObject({
    model: "qwen3",
    partner_effort: "high",
  });
  expect(selectApiService(DEFAULT_AI, service, [{ id: "other" }]).partner_reasoning).toBe(false);
  const previous = Object.freeze({ ...ai, model: null, partner_reasoning: false });
  expect(selectApiService(previous, service, [{ id: "qwen3" }]).partner_reasoning).toBe(true);
  expect(previous.partner_reasoning).toBe(false);
});
it("offers only the levels the model reports and maps slider positions to settings", () => {
  const info = { levels: ["low", "medium", "high", "xhigh", "max"], default: "medium" };
  const models = [{ id: "gpt-6.3-astra", reasoning: info }, { id: "plain" }];
  const ai = { ...DEFAULT_AI, provider: "open_ai", model: "gpt-6.3-astra" } as const;
  expect(reasoningLevels(models, ai)).toEqual(info.levels);
  expect(reasoningLevels(models, { ...ai, model: "plain" })).toEqual([]);
  expect(reasoningCurrent(ai, info)).toBe("medium");
  expect(withReasoning(ai, "xhigh")).toMatchObject({ partner_reasoning: true, partner_effort: "xhigh" });
  expect(reasoningCurrent(withReasoning(ai, "xhigh"), info)).toBe("xhigh");
  // A level this model does not list falls back to its default instead of being shown.
  expect(reasoningCurrent({ ...ai, partner_effort: "minimal" }, info)).toBe("medium");
  const local = { levels: ["off", "low", "medium", "high"], default: "off" };
  expect(withReasoning(ai, "off")).toMatchObject({ partner_reasoning: false, partner_effort: "off" });
  expect(reasoningCurrent(withReasoning(ai, "off"), local)).toBe("off");
  // Settings saved by older builds: the boolean alone runs at the model's default, as the backend resolves it.
  expect(reasoningCurrent({ ...ai, partner_reasoning: true }, { ...info, default: "high" })).toBe("high");
  expect(reasoningCurrent({ ...ai, partner_reasoning: false }, local)).toBe("off");
  expect(reasoningCurrent(withReasoning(ai, "on"), { levels: ["off", "on"], default: "off" })).toBe("on");
});
it("groups the 15 agy models and switches by exact advertised value", async () => {
  const { modelFamilies } = await import("./components/PartnerChoices");
  const model = {
    id: "model",
    current: "gemini-4-neon-high",
    options: [
      { name: "Gemini Neon (High)", value: "gemini-4-neon-high" },
      { name: "Gemini Neon (XHigh)", value: "gemini-4-neon-xhigh" },
      { name: "Gemini Neon (Medium)", value: "gemini-4-neon-medium" },
      { name: "Gemini Neon (Low)", value: "gemini-4-neon-low" },
      { name: "Gemini Carbon (Medium)", value: "gemini-4-carbon-medium" },
      { name: "Gemini Carbon (High)", value: "gemini-4-carbon-high" },
      { name: "Gemini Carbon (Low)", value: "gemini-4-carbon-low" },
      { name: "Gemini Helium (High)", value: "gemini-helium-high" },
      { name: "Gemini Helium (XHigh)", value: "gemini-helium-xhigh" },
      { name: "Gemini Helium (Medium)", value: "gemini-helium-medium" },
      { name: "Gemini Helium (Low)", value: "gemini-helium-low" },
      { name: "Gemini Hydrogen (High)", value: "gemini-4-hydrogen-high" },
      { name: "Gemini Hydrogen (XHigh)", value: "gemini-4-hydrogen-xhigh" },
      { name: "Gemini Hydrogen (Medium)", value: "gemini-4-hydrogen-medium" },
      { name: "Gemini Hydrogen (Low)", value: "gemini-4-hydrogen-low" },
    ],
  };
  const { options, effort } = modelFamilies(model);
  expect(options.filter((o) => o.name === "Gemini Neon")).toHaveLength(1);
  expect(effort?.options.map((o) => o.value)).toEqual([
    "gemini-4-neon-low",
    "gemini-4-neon-medium",
    "gemini-4-neon-high",
    "gemini-4-neon-xhigh",
  ]);
});
