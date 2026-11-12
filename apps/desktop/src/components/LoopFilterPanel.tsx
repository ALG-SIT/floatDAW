import { useId, useState } from "react";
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

interface Chip { id: string; label: string; clear: Partial<LoopFilterDraft> }

function activeChips(draft: LoopFilterDraft, t: (key: MessageKey, vars?: Record<string, string | number>) => string): Chip[] {
  const chips: Chip[] = [];
  if (draft.kind) {
    const label = draft.kind === "loop" ? t("loopFilter.kindLoop") : draft.kind === "oneshot" ? t("loopFilter.kindOneshot") : t("loopFilter.chipKindUnknown");
    chips.push({ id: "kind", label, clear: { kind: "" } });
  }
  const min = draft.bpmMin.trim();
  const max = draft.bpmMax.trim();
  if (min || max) {
    const label = min && max ? t("loopFilter.chipTempoRange", { min, max })
      : min ? t("loopFilter.chipTempoMin", { min }) : t("loopFilter.chipTempoMax", { max });
    chips.push({ id: "bpm", label, clear: { bpmMin: "", bpmMax: "" } });
  }
  if (draft.keyTonic || draft.keyMode) {
    const tonic = draft.keyTonic ? KEY_NAMES[Number(draft.keyTonic)] : "";
    const label = draft.keyMode === "major" ? (tonic ? t("loopMeta.keyMajor", { tonic }) : t("loopFilter.major"))
      : draft.keyMode === "minor" ? (tonic ? t("loopMeta.keyMinor", { tonic }) : t("loopFilter.minor"))
        : tonic;
    chips.push({ id: "key", label, clear: { keyTonic: "", keyMode: "" } });
  }
  if (draft.genre) {
    const label = draft.genre === "unknown" ? t("loopFilter.unknown") : candidateLabel(t, "genre", draft.genre);
    chips.push({ id: "genre", label: t("loopFilter.chipGenre", { label }), clear: { genre: "" } });
  }
  if (draft.mood) {
    const label = draft.mood === "unknown" ? t("loopFilter.unknown") : candidateLabel(t, "mood", draft.mood);
    chips.push({ id: "mood", label: t("loopFilter.chipMood", { label }), clear: { mood: "" } });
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

export function LoopFilterPanel({ draft, onChange, bpmError }: {
  draft: LoopFilterDraft;
  onChange(next: LoopFilterDraft): void;
  bpmError: boolean;
}) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const panelId = useId();
  const errorId = useId();
  const chips = activeChips(draft, t);
  const update = (patch: Partial<LoopFilterDraft>) => onChange({ ...draft, ...patch });
  const any = t("loopFilter.any");

  return <section className={`loop-filter${open ? " is-open" : ""}`}>
    <div className="loop-filter-bar">
      <button type="button" className="loop-filter-toggle" aria-expanded={open} aria-controls={panelId} onClick={() => setOpen(value => !value)}>
        <Icon name="mix" size={14} />
        <span>{t("loopFilter.toggle")}</span>
        {chips.length > 0 && <span className="loop-filter-count" aria-label={t("loopFilter.activeCount", { count: chips.length })}>{chips.length}</span>}
        <svg className="loop-filter-chevron" viewBox="0 0 16 16" width="12" height="12" aria-hidden="true" focusable="false">
          <path d="M4 6l4 4 4-4" fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      </button>
      {chips.length > 0 && <button type="button" className="loop-filter-clear" onClick={() => onChange(EMPTY_LOOP_FILTERS)}>{t("loopFilter.clearAll")}</button>}
    </div>
    {!open && chips.length > 0 && <ul className="loop-filter-chips">
      {chips.map(chip => <li key={chip.id}>
        <button type="button" aria-label={t("loopFilter.removeChip", { label: chip.label })} onClick={() => update(chip.clear)}>
          <span>{chip.label}</span><Icon name="close" size={11} />
        </button>
      </li>)}
    </ul>}
    {open && <div id={panelId} className="loop-filter-panel">
      <div className="loop-filter-field">
        <span className="loop-filter-label">{t("loopFilter.kind")}</span>
        <Segmented<SampleKind | "">
          label={t("loopFilter.kind")}
          value={draft.kind}
          onChange={kind => update({ kind })}
          options={[
            { value: "", label: any },
            { value: "loop", label: t("loopFilter.kindLoop") },
            { value: "oneshot", label: t("loopFilter.kindOneshot") },
            { value: "unknown", label: t("loopFilter.unknown") },
          ]}
        />
      </div>
      <div className="loop-filter-field">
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
      </div>
      <div className="loop-filter-field">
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
      </div>
      <div className="loop-filter-columns">
        <label className="loop-filter-field">
          <span className="loop-filter-label">{t("loopFilter.genre")}</span>
          <select aria-label={t("loopFilter.genre")} value={draft.genre} onChange={event => update({ genre: event.target.value })}>
            <option value="">{any}</option>
            {GENRE_CANDIDATES.map(label => <option key={label} value={label}>{candidateLabel(t, "genre", label)}</option>)}
            <option value="unknown">{t("loopFilter.unknown")}</option>
          </select>
        </label>
        <label className="loop-filter-field">
          <span className="loop-filter-label">{t("loopFilter.mood")}</span>
          <select aria-label={t("loopFilter.mood")} value={draft.mood} onChange={event => update({ mood: event.target.value })}>
            <option value="">{any}</option>
            {MOOD_CANDIDATES.map(label => <option key={label} value={label}>{candidateLabel(t, "mood", label)}</option>)}
            <option value="unknown">{t("loopFilter.unknown")}</option>
          </select>
        </label>
      </div>
      <p className="loop-filter-hint" title={t("loopFilter.hintDetail")}>
        <Icon name="info" size={12} />
        <span>{t("loopFilter.hint")}</span>
      </p>
    </div>}
  </section>;
}
