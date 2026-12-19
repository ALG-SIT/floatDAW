// @vitest-environment jsdom
import { it, expect } from "vitest";
import { apiLevels, aiServices, DEFAULT_AI, saveApiChoice, selectApiService } from "./partnerProviders";
it("restores advertised API models per service and only offers supported effort levels", () => {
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
  expect(apiLevels(ai)).toEqual(["none", "low", "medium", "high"]);
  expect(apiLevels({ ...ai, provider: "ollama" })).toEqual(["none", "on"]);
  expect(apiLevels({ ...ai, provider: "gemini" })).toEqual([]);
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
