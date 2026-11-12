import type { MessageKey } from "./locales/en";

export const BUILTIN_INSTRUMENT_CATALOG = [
  { id: "float.synth", key: "synth" },
  { id: "float.drums", key: "drums" },
  { id: "float.sampler", key: "sampler" },
  { id: "float.piano", key: "piano" },
  { id: "float.epiano", key: "epiano" },
  { id: "float.pluck", key: "pluck" },
  { id: "float.strings", key: "strings" },
  { id: "float.winds", key: "winds" },
  { id: "float.brass", key: "brass" },
  { id: "float.mallets", key: "mallets" },
] as const;

/** Title of one built-in instrument, keyed by its provider-defined id. */
export const BUILTIN_INSTRUMENT_TITLES = {
  "float.synth": "synth.title",
  "float.drums": "drums.title",
  "float.sampler": "sampler.title",
  "float.piano": "physical.float.piano.name",
  "float.epiano": "physical.float.epiano.name",
  "float.pluck": "physical.float.pluck.name",
  "float.strings": "physical.float.strings.name",
  "float.winds": "physical.float.winds.name",
  "float.brass": "physical.float.brass.name",
  "float.mallets": "physical.float.mallets.name",
} as const;


/** Exact built-in title lookup shared by browser, tracks, editors and Partner. */
export function builtinInstrumentTitleKey(id: string): MessageKey | undefined {
  const raw = id.replace(/^builtin:/, "");
  return Object.hasOwn(BUILTIN_INSTRUMENT_TITLES, raw) ? BUILTIN_INSTRUMENT_TITLES[raw as keyof typeof BUILTIN_INSTRUMENT_TITLES] : undefined;
}
