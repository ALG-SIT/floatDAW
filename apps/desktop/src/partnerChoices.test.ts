// @vitest-environment jsdom
import { it,expect } from "vitest";
import { apiLevels, aiServices, DEFAULT_AI, saveApiChoice, selectApiService } from "./partnerProviders";
it("restores advertised API models per service and only offers supported effort levels",()=>{
  const ai={...DEFAULT_AI,provider:"lm_studio",model:"qwen3",partner_reasoning:true,partner_effort:"high"} as const;
  saveApiChoice(ai);
  const service=aiServices(ai).find(item=>item.id==="lm_studio")!;
  expect(selectApiService(DEFAULT_AI,service,[{id:"other"},{id:"qwen3"}])).toMatchObject({model:"qwen3",partner_effort:"high"});
  expect(selectApiService(DEFAULT_AI,service,[{id:"other"}]).partner_reasoning).toBe(false);
  expect(apiLevels(ai)).toEqual(["none","low","medium","high"]);
  expect(apiLevels({...ai,provider:"ollama"})).toEqual(["none","on"]);
  expect(apiLevels({...ai,provider:"gemini"})).toEqual([]);
});
