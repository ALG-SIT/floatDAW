import { useId, useState, type ReactNode } from "react";
import { Icon } from "./Icon";
import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import {
  BPM_FILTER_MAX, BPM_FILTER_MIN, GENRE_CANDIDATES, KEY_NAMES, MOOD_CANDIDATES,
  candidateLabel, type SampleFilters, type SampleKind,
} from "../sampleMetadata";

/** Raw, editable filter values. Text inputs stay strings until they validate. */
export interface LoopFilterDraft {
  kind: SampleKind | "";
  bpmMin: string;
  bpmMax: string;
  keyTonic: string;
  keyMode: "" | "major" | "minor";
  genre: string;
  mood: string;
}

export const EMPTY_LOOP_FILTERS: LoopFilterDraft = { kind: "", bpmMin: "", bpmMax: "", keyTonic: "", keyMode: "", genre: "", mood: "" };

function parseBpm(raw: string): number | null | "invalid" {
  const text = raw.trim();
  if (!text) return null;
  const value = Number(text);
  return Number.isFinite(value) && value >= BPM_FILTER_MIN && value <= BPM_FILTER_MAX ? value : "invalid";
}

/**
 * Converts the draft into the IPC filter contract. An invalid or reversed BPM range is
 * reported here and left out of the request, so the backend never has to reject it.
 */
export function buildSampleFilters(draft: LoopFilterDraft): { filters: SampleFilters; bpmError: boolean } {
  const min = parseBpm(draft.bpmMin);
  const max = parseBpm(draft.bpmMax);
  const bpmError = min === "invalid" || max === "invalid" || (min !== null && max !== null && min > max);
  return {
    bpmError,
    filters: {
      ...(draft.genre ? { genre: draft.genre } : {}),
      ...(draft.mood ? { mood: draft.mood } : {}),
      ...(draft.kind ? { sample_kind: draft.kind } : {}),
      ...(!bpmError && typeof min === "number" ? { bpm_min: min } : {}),
      ...(!bpmError && typeof max === "number" ? { bpm_max: max } : {}),
      ...(draft.keyTonic ? { key_tonic: Number(draft.keyTonic) } : {}),
      ...(draft.keyMode ? { key_mode: draft.keyMode } : {}),
    },
  };
}

interface Chip { id: string; label: string }

function activeChips(draft: LoopFilterDraft, t: (key: MessageKey, vars?: Record<string, string | number>) => string): Chip[] {
  const chips: Chip[] = [];
  if (draft.kind) {
    const label = draft.kind === "loop" ? t("loopFilter.kindLoop") : draft.kind === "oneshot" ? t("loopFilter.kindOneshot") : t("loopFilter.chipKindUnknown");
    chips.push({ id: "kind", label });
  }
  const min = draft.bpmMin.trim();
  const max = draft.bpmMax.trim();
  if (min || max) {
    const label = min && max ? t("loopFilter.chipTempoRange", { min, max })
      : min ? t("loopFilter.chipTempoMin", { min }) : t("loopFilter.chipTempoMax", { max });
    chips.push({ id: "bpm", label });
  }
  if (draft.keyTonic || draft.keyMode) {
    const tonic = draft.keyTonic ? KEY_NAMES[Number(draft.keyTonic)] : "";
    const label = draft.keyMode === "major" ? (tonic ? t("loopMeta.keyMajor", { tonic }) : t("loopFilter.major"))
      : draft.keyMode === "minor" ? (tonic ? t("loopMeta.keyMinor", { tonic }) : t("loopFilter.minor"))
        : tonic;
    chips.push({ id: "key", label });
  }
  if (draft.genre) {
    const label = draft.genre === "unknown" ? t("loopFilter.unknown") : candidateLabel(t, "genre", draft.genre);
    chips.push({ id: "genre", label: t("loopFilter.chipGenre", { label }) });
  }
  if (draft.mood) {
    const label = draft.mood === "unknown" ? t("loopFilter.unknown") : candidateLabel(t, "mood", draft.mood);
    chips.push({ id: "mood", label: t("loopFilter.chipMood", { label }) });
  }
  return chips;
}

function Segmented<T extends string>({ label, value, options, onChange }: {
  label: string;
  value: T;
  options: ReadonlyArray<{ value: T; label: string }>;
  onChange(value: T): void;
}) {
  return <div className="loop-filter-segmented" role="group" aria-label={label}>
    {options.map(option => <button
      key={option.value || "any"}
      type="button"
      aria-pressed={value === option.value}
      className={value === option.value ? "active" : undefined}
      onClick={() => onChange(option.value)}
    >{option.label}</button>)}
  </div>;
}

export function LoopFilterPanel({ draft, onChange, bpmError, children }: {
  draft: LoopFilterDraft;
  onChange(next: LoopFilterDraft): void;
  bpmError: boolean;
  children: ReactNode;
}) {
  const { t, th, isAdvanced } = useI18n();
  const [open, setOpen] = useState<"bpm" | "key" | "genre" | "mood" | null>(null);
  const panelId = useId();
  const errorId = useId();
  const chips = activeChips(draft, t);
  const update = (patch: Partial<LoopFilterDraft>) => onChange({ ...draft, ...patch });
  const any = t("loopFilter.any");

  return <section className={`loop-filter${open ? " is-open" : ""}`}>
    <div className="loop-quick-filters">
      {children}
      {([ ["genre", "loopFilter.genre"], ["mood", "loopFilter.mood"], ["bpm", "loopFilter.tempo"], ["key", "loopFilter.key"] ] as const).map(([id, label]) => {
        const chip = chips.find(item => item.id === id);
        return <button key={id} type="button" className={chip ? "is-active" : undefined} aria-label={t(label)}
          aria-expanded={open === id} aria-controls={open === id ? panelId : undefined}
          onClick={() => setOpen(open === id ? null : id)}>{chip?.label ?? t(label)}</button>;
      })}
      <button type="button" aria-pressed={draft.kind === "unknown"}
        onClick={() => update({ kind: draft.kind === "unknown" ? "" : "unknown" })}>{t("loopFilter.chipKindUnknown")}</button>
      {chips.length > 0 && <button type="button" className="loop-filter-clear" onClick={() => onChange(EMPTY_LOOP_FILTERS)}>{t("loopFilter.clearAll")}</button>}
    </div>
    {open && <div id={panelId} className="loop-filter-panel">
      {open === "bpm" && <div className="loop-filter-field">
        <span className="loop-filter-label">{t("loopFilter.tempo")}</span>
        <div className="loop-filter-range">
          <input
            aria-label={t("loopFilter.bpmMin")}
            type="number" inputMode="decimal" min={BPM_FILTER_MIN} max={BPM_FILTER_MAX}
            placeholder={String(BPM_FILTER_MIN)}
            value={draft.bpmMin}
            aria-invalid={bpmError || undefined}
            aria-describedby={bpmError ? errorId : undefined}
            onChange={event => update({ bpmMin: event.target.value })}
          />
          <span aria-hidden="true">–</span>
          <input
            aria-label={t("loopFilter.bpmMax")}
            type="number" inputMode="decimal" min={BPM_FILTER_MIN} max={BPM_FILTER_MAX}
            placeholder={String(BPM_FILTER_MAX)}
            value={draft.bpmMax}
            aria-invalid={bpmError || undefined}
            aria-describedby={bpmError ? errorId : undefined}
            onChange={event => update({ bpmMax: event.target.value })}
          />
          <span className="loop-filter-unit">BPM</span>
        </div>
        {bpmError && <small id={errorId} className="loop-filter-error" role="alert">{t("loopFilter.bpmRangeError")}</small>}
      </div>}
      {open === "key" && <div className="loop-filter-field">
        <span className="loop-filter-label">{t("loopFilter.key")}</span>
        <div className="loop-filter-key">
          <select aria-label={t("loopFilter.keyTonic")} value={draft.keyTonic} onChange={event => update({ keyTonic: event.target.value })}>
            <option value="">{any}</option>
            {KEY_NAMES.map((name, index) => <option key={name} value={index}>{name}</option>)}
          </select>
          <Segmented<"" | "major" | "minor">
            label={t("loopFilter.keyMode")}
            value={draft.keyMode}
            onChange={keyMode => update({ keyMode })}
            options={[
              { value: "", label: any },
              { value: "major", label: t("loopFilter.major") },
              { value: "minor", label: t("loopFilter.minor") },
            ]}
          />
        </div>
      </div>}
      {(open === "genre" || open === "mood") && <>
        <div className="loop-candidate-options" role="group" aria-label={t(open === "genre" ? "loopFilter.genre" : "loopFilter.mood")}>
          {[...(open === "genre" ? GENRE_CANDIDATES : MOOD_CANDIDATES), "unknown"].map(value => <button key={value} type="button"
            aria-pressed={draft[open] === value} onClick={() => update({ [open]: draft[open] === value ? "" : value })}>
            {value === "unknown" ? t("loopFilter.unknown") : t("loopE.candidate", { genre: candidateLabel(t, open, value) })}
          </button>)}
        </div>
        {!isAdvanced && <p className="loop-filter-hint" title={th("loopFilter.hintDetail")}>
          <Icon name="info" size={12} /><span>{th("loopFilter.hint")}</span>
        </p>}
      </>}
    </div>}
  </section>;
}
