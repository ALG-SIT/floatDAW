import { invoke } from "@tauri-apps/api/core";
import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyEvent } from "react";
import { FACTORY_INSTRUMENTS } from "./devices/SamplerDevice";
import type { MessageKey } from "../locales/en";
import { useI18n } from "../i18n";
import type { PluginEditorState } from "../types";
import { SYNTH_PRESETS } from "./SynthDevice";
import { Icon } from "./Icon";
import "./plugin-settings.css";

type Values = Record<string, number>;
interface Setting {
  preset_id: string;
  name: string;
  instrumentId?: string;
  source?: string;
  bank?: string[];
  tags?: string[];
  values?: Values;
  partner?: boolean;
  is_default?: boolean;
}
interface Page { presets: Setting[]; next_offset?: number | null }
interface Props {
  state: PluginEditorState;
  name: string;
  builtin: boolean;
  canSwitchToVendor: boolean;
  synth: boolean;
  pending: boolean;
  localRevision: number | undefined;
  onPower: (enabled: boolean) => void;
  apply: (values: Values) => Promise<boolean>;
  reload: () => Promise<void>;
}

const samplerBanks = {
  clarinet: "pluginEditor.woodwinds", nylon_guitar: "pluginEditor.strings",
  electric_guitar: "pluginEditor.strings", electric_bass: "pluginEditor.strings",
  harp: "pluginEditor.strings", piano: "mixer.keys", xylophone: "pluginEditor.percussion",
  drone: "sampler.instrument.drone",
} satisfies Record<typeof FACTORY_INSTRUMENTS[number]["id"], MessageKey>;

// stage_factory_instrument names each zone; source_display_name drops the extension.
// Match the complete ordered map so a partial or mixed set isn't marked as factory.
const samplerZones = {
  piano: "F#2 F#4 F#6", nylon_guitar: "E2 E3 E4", electric_guitar: "A2 E3 G4",
  electric_bass: "E1 A1 D2", harp: "D2 D4 D6", clarinet: "D3 D4 D5",
  xylophone: "C5 C6 C7", drone: "C3",
} satisfies Record<typeof FACTORY_INSTRUMENTS[number]["id"], string>;

function samplerInstrument(slots: PluginEditorState["media_slots"]) {
  if (!slots?.[0]) return;
  return FACTORY_INSTRUMENTS.find(({ id }) => {
    const notes = samplerZones[id].split(" ");
    const prefix = id.replaceAll("_", " ");
    return slots.length >= notes.length && slots.every((slot, i) => i < notes.length
      ? slot?.name.toLowerCase() === `${prefix} ${notes[i].toLowerCase()}` : !slot);
  })?.id;
}

function same(a: Values, b: Values) {
  return Object.keys(a).length === Object.keys(b).length && Object.keys(a).every(k => a[k] === b[k]);
}

export function PluginSettingsBar({ state, name, builtin, canSwitchToVendor, synth, pending, localRevision, onPower, apply, reload }: Props) {
  const { t } = useI18n();
  const root = useRef<HTMLElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const [menu, setMenu] = useState<"list" | "save" | "default" | null>(null);
  const [bankOpen, setBankOpen] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [rows, setRows] = useState<Setting[]>([]);
  const [offset, setOffset] = useState<number | null>(null);
  const [selected, setSelected] = useState<Setting>();
  const [soundRevision, setSoundRevision] = useState<number>();
  const [clipboard, setClipboard] = useState<Values>();
  const [comparison, setComparison] = useState<Values>();
  const [past, setPast] = useState<Values[]>([]);
  const [future, setFuture] = useState<Values[]>([]);
  const supported = builtin || ["au", "vst3"].includes(state.plugin_id.backend.toLowerCase());
  const editable = builtin && state.parameters.length > 0;
  const product = `${state.plugin_id.backend}:${state.plugin_id.id}`;
  const defaultKey = `float.default-setting:${product}`;
  const values = editable ? Object.fromEntries(state.parameters.map(p => [p.id, p.value])) : {};
  const previous = useRef(values);
  const mediaKey = state.media_slots?.map(slot => slot?.media_id).join(":");
  const previousMedia = useRef(mediaKey);
  const navigating = useRef(false);
  const [baseline, setBaseline] = useState(values);
  const dirty = editable && !same(values, baseline);
  const initial: Setting = { preset_id: "initial", name: t("settings.defaultDevice"), values: editable ? Object.fromEntries(state.parameters.map(p => [p.id, p.default_value])) : undefined };
  const factory: Setting[] = synth ? SYNTH_PRESETS.map(p => ({ preset_id: p.id, name: t(`synth.preset.${p.id}`), values: p.values })) : [];
  const sampler = builtin && /^(builtin:)?float\.sampler$/i.test(state.plugin_id.id);
  const instrument = sampler ? samplerInstrument(state.media_slots) : undefined;
  if (sampler) {
    for (const [id, category] of Object.entries(samplerBanks)) {
      const sound = FACTORY_INSTRUMENTS.find(item => item.id === id);
      if (sound) factory.push({ preset_id: `sampler:${id}`, name: t(sound.label), instrumentId: id, bank: [t(category)] });
    }
  }
  const bundled = rows.filter(row => row.source && row.source !== "library");
  const banks = new Map<string, Setting[]>();
  for (const row of [...factory, ...bundled]) {
    const bank = row.bank?.filter(Boolean).join(" / ") || row.tags?.[0] || (row.source === "nks" ? "NKS" : name);
    const choices = banks.get(bank) ?? [];
    choices.push(row);
    banks.set(bank, choices);
  }
  const savedDefault = rows.find(row => row.is_default);
  const user = rows.filter(row => !row.is_default && (!row.source || row.source === "library"));
  const options = [...(editable ? [initial] : []), ...factory, ...bundled, ...user];
  const active = (builtin || state.revision === soundRevision ? selected : undefined)
    ?? (instrument && factory.find(p => p.instrumentId === instrument))
    ?? options.find(p => editable && p.values && same(p.values, baseline));
  const index = options.findIndex(p => p.preset_id === active?.preset_id);
  const disabled = busy || pending;
  const canReplace = editable && dirty && active && user.some(row => row.preset_id === active.preset_id);

  // Only edits acknowledged by this window enter the local parameter history.
  // A different writer (including project Undo) invalidates stale comparisons.
  useEffect(() => {
    const before = previous.current;
    previous.current = values;
    const changedMap = sampler && previousMedia.current !== mediaKey;
    previousMedia.current = mediaKey;
    if (!changedMap && (!editable || same(before, values))) { navigating.current = false; return; }
    if (changedMap || state.revision !== localRevision) {
      setPast([]); setFuture([]); setComparison(undefined); setSelected(undefined); setBaseline(values);
    } else if (!navigating.current) {
      setPast(items => [...items.slice(-63), before]); setFuture([]);
    }
    navigating.current = false;
  }, [state, localRevision, sampler, mediaKey]);

  useEffect(() => {
    if (!menu) { setBankOpen(undefined); return; }
    const outside = (event: PointerEvent) => {
      const target = event.target;
      if (target instanceof Node && !trigger.current?.contains(target) && !root.current?.querySelector(".setting-popup")?.contains(target)) setMenu(null);
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) { setMenu(null); trigger.current?.focus(); }
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("keydown", escape);
    return () => { document.removeEventListener("pointerdown", outside); document.removeEventListener("keydown", escape); };
  }, [menu]);

  const request = <T,>(body: object) => invoke<T>("plugin_editor_setting", {
    instanceId: state.instance_id, baseRevision: state.revision, request: body,
  });
  async function perform(action: () => Promise<void>) {
    if (disabled) return;
    setBusy(true); setError(undefined);
    try { await action(); }
    catch { setError(t("pluginEditor.settingError")); }
    finally { setBusy(false); }
  }
  async function refresh(start = 0) {
    if (!start) { setRows([]); setOffset(null); }
    const page = await request<Page>({ action: "list", offset: start });
    if (!Array.isArray(page?.presets)) throw Error();
    setRows(old => start ? [...old, ...page.presets] : page.presets);
    setOffset(page.next_offset ?? null);
  }
  async function choose(row: Setting) {
    setMenu(null);
    trigger.current?.focus();
    if (row.instrumentId) {
      await invoke("load_factory_instrument", { instanceId: state.instance_id, instrumentId: row.instrumentId });
      setSelected(undefined); setComparison(undefined);
      await reload();
      return;
    }
    if (row.values && editable) {
      if (row.preset_id.startsWith("builtin:") && (Object.keys(row.values).length !== state.parameters.length || state.parameters.some(p => !Number.isFinite(row.values?.[p.id])))) throw Error();
      if (!same(row.values, values) && !await apply(row.values)) return;
      setBaseline(row.values);
    } else {
      const result = await request<{ outcome?: string; revision: number }>({ action: "load", preset_id: row.preset_id });
      await reload();
      setSoundRevision(result.revision);
      if (result.outcome === "committed_save_failed") setError(t("pluginEditor.settingError"));
    }
    setComparison(undefined); setSelected(row);
  }
  async function save(label: string, partner: boolean, replace?: string, makeDefault = false) {
    const row = await request<Setting>({ action: "save", name: label, partner, replace, is_default: builtin && makeDefault });
    if (!row?.preset_id) throw Error();
    if (makeDefault && !builtin) localStorage.setItem(defaultKey, row.preset_id);
    setRows(old => [...old.filter(p => p.preset_id !== replace), row]);
    setSelected(row); setComparison(undefined); setBaseline(values); setMenu(null); trigger.current?.focus();
    if (!builtin) { setSoundRevision(state.revision); await reload(); }
  }
  async function step(direction: number) {
    if (!options.length) return;
    await choose(options[((index < 0 && direction < 0 ? 0 : index) + direction + options.length) % options.length]);
  }
  async function history(redo: boolean) {
    const stack = redo ? future : past;
    navigating.current = true;
    if (!await apply(stack[stack.length - 1])) { navigating.current = false; return; }
    (redo ? setFuture : setPast)(stack.slice(0, -1));
    (redo ? setPast : setFuture)(items => [...items, values]);
    setComparison(undefined);
  }
  useLayoutEffect(() => {
    const popup = root.current?.querySelector<HTMLElement>(".setting-popup");
    if (!popup || menu !== "list") return;
    if (!disabled && (document.activeElement === trigger.current || document.activeElement === document.body)) {
      popup.querySelector<HTMLButtonElement>("button:enabled")?.focus();
    }
    const branch = popup.querySelector<HTMLElement>("details[open] .setting-branch");
    const anchor = branch?.previousElementSibling;
    if (!branch || !anchor) return;
    const place = () => {
      const row = anchor.getBoundingClientRect();
      const parent = popup.getBoundingClientRect();
      if (!parent.height) return;
      if (row.bottom <= parent.top || row.top >= parent.bottom) { setBankOpen(undefined); return; }
      branch.style.left = `${Math.min(parent.right - 9, window.innerWidth - branch.offsetWidth - 6)}px`;
      branch.style.top = `${Math.max(6, Math.min(row.top - 5, window.innerHeight - branch.offsetHeight - 6))}px`;
    };
    place();
    popup.addEventListener("scroll", place);
    window.addEventListener("resize", place);
    return () => { popup.removeEventListener("scroll", place); window.removeEventListener("resize", place); };
  }, [menu, bankOpen, disabled, rows]);

  function navigate(event: ReactKeyEvent<HTMLDivElement>) {
    if (!(event.target instanceof HTMLElement)) return;
    const target = event.target;
    const child = target.closest(".setting-branch");
    const items = Array.from((child ?? event.currentTarget).querySelectorAll<HTMLElement>(
      child ? "button:enabled" : ":scope > button:enabled, summary",
    ));
    const i = items.indexOf(target);
    switch (event.key) {
      case "Home": items[0]?.focus(); break;
      case "End": items.at(-1)?.focus(); break;
      case "ArrowDown": items[(i + 1) % items.length]?.focus(); break;
      case "ArrowUp": items[(i + items.length - 1) % items.length]?.focus(); break;
      case "ArrowRight":
        if (target.matches("summary")) target.click();
        break;
      case "ArrowLeft": case "Escape":
        if (!child) return;
        child.closest("details")?.querySelector("summary")?.focus();
        setBankOpen(undefined);
        break;
      case "Tab": setMenu(null); trigger.current?.focus(); return;
      default: return;
    }
    event.preventDefault();
  }
  const group = (id: string, title: string, choices: Setting[]) => choices.length > 0 && (
    <details key={id} open={bankOpen === id}>
      <summary onPointerEnter={() => setBankOpen(id)} onFocus={() => setBankOpen(id)}
        onClick={event => {
          event.preventDefault(); setBankOpen(id);
          const summary = event.currentTarget;
          if (event.detail === 0) requestAnimationFrame(() => summary.nextElementSibling?.querySelector<HTMLButtonElement>("button:enabled")?.focus());
        }}>{title}</summary>
      <div className={`setting-branch${synth && id !== "user" ? " synth-presets" : ""}`}>
        {choices.map(row => <button type="button" key={row.preset_id} disabled={disabled} aria-pressed={row.preset_id === active?.preset_id}
          onClick={() => void perform(() => choose(row))}>{row.name}</button>)}
      </div>
    </details>
  );
  return <header className="plugin-editor-header settings-bar" ref={root} aria-label={name}>
    <button className="device-frame-power" aria-label={t("device.enabled")} aria-pressed={state.enabled}
      title={t(state.enabled ? "cmd.bypassEffectNamed" : "cmd.enableEffectNamed", { effect: name })}
      disabled={disabled || !supported} onClick={() => onPower(!state.enabled)}><Icon name="power" size={18} /></button>
    <div className="settings-stack">
      <button ref={trigger} className="setting-name" data-space-owner=""
        onKeyDown={event => {
          if (event.key === "ArrowDown" && !menu) { event.preventDefault(); event.currentTarget.click(); }
        }} aria-expanded={!!menu} disabled={!supported}
        onClick={() => {
          if (menu) { setMenu(null); return; }
          setMenu("list"); void perform(() => refresh());
        }}><span>{active?.name ?? t("settings.title")}{dirty && <i className="settings-dirty-dot" aria-hidden="true" />}</span><Icon name="chevronDown" size={12} /></button>
      <div className="setting-tools">
        <button aria-label={t("pluginEditor.previousPage")} disabled={disabled || options.length === 0} onClick={() => void perform(() => step(-1))}><Icon name="chevronLeft" size={14} /></button>
        <button aria-label={t("pluginEditor.nextPage")} disabled={disabled || options.length === 0} onClick={() => void perform(() => step(1))}><Icon name="chevronRight" size={14} /></button>
        <button aria-pressed={!!comparison} disabled={disabled || !editable || (!dirty && !comparison)} onClick={() => void perform(async () => {
          if (await apply(comparison ?? baseline)) setComparison(comparison ? undefined : values);
        })}>{t("pluginEditor.compare")}</button>
        <button disabled={disabled || !editable} onClick={() => setClipboard(values)}>{t("timeline.menuCopy")}</button>
        <button disabled={disabled || !clipboard} onClick={() => void perform(async () => { if (clipboard && await apply(clipboard)) setComparison(undefined); })}>{t("timeline.menuPaste")}</button>
        <button aria-label={t("transport.undo")} disabled={disabled || !past.length} onClick={() => void perform(() => history(false))}><Icon name="undo" size={14} /></button>
        <button aria-label={t("transport.redo")} disabled={disabled || !future.length} onClick={() => void perform(() => history(true))}><Icon name="redo" size={14} /></button>
      </div>
    </div>
    {canSwitchToVendor && <button className="vendor-editor" disabled={disabled} onClick={() => void perform(async () => {
      const result = await invoke<{ kind: string }>("open_plugin_editor", { instanceId: state.instance_id });
      if (result.kind !== "native") setError(t("pluginEditor.fallbackNotice"));
    })}>{t("pluginEditor.vendor")}</button>}
    {menu === "list" && <div className="setting-popup" data-space-owner="" onKeyDown={navigate}
      onFocus={event => { if (!event.target.closest("details")) setBankOpen(undefined); }}
      onPointerOver={event => { if (event.target instanceof Element && event.target.matches("button") && !event.target.closest("details")) setBankOpen(undefined); }}>
      <small>{t("settings.title")}</small>
      {!builtin && <small>{t("pluginEditor.savesProject")}</small>}
      <button disabled={disabled || !canReplace} onClick={() => active && void perform(() => save(active.name, !!active.partner, active.preset_id))}>{t("app.save")}</button>
      <button disabled={disabled || (builtin && !editable)} onClick={() => setMenu("save")}>{t("pluginEditor.saveAs")}…</button>
      <button disabled={disabled || (builtin && !editable)} onClick={() => builtin ? void perform(() => save(initial.name, false, savedDefault?.preset_id, true)) : setMenu("default")}>{t("pluginEditor.setDefault")}</button>
      <button disabled={disabled || (!editable && !localStorage.getItem(defaultKey))} onClick={() => void perform(async () => {
        const id = builtin ? savedDefault?.preset_id : localStorage.getItem(defaultKey);
        if (!id) return choose(initial);
        const row = rows.find(p => p.preset_id === id);
        if (!row && builtin) throw Error();
        await choose(row ?? { preset_id: id, name: initial.name });
      })}>{t("pluginEditor.recall")}</button>
      {editable && <button disabled={disabled} aria-pressed={active?.preset_id === initial.preset_id} onClick={() => void perform(() => choose(initial))}>{initial.name}</button>}
      {banks.size > 0 && <><hr /><small>{t("pluginEditor.factory")}</small></>}
      {[...banks].map(([bank, choices]) => group(`factory:${bank}`, bank, choices))}
      {user.length > 0 && <hr />}
      {group("user", t("pluginEditor.user"), user)}
      {offset != null && <button disabled={disabled} onClick={() => void perform(() => refresh(offset))}>{t("pluginEditor.nextPage")}…</button>}
    </div>}
    {(menu === "save" || menu === "default") && <form className="setting-popup" data-space-owner="" onSubmit={event => {
      event.preventDefault(); const form = new FormData(event.currentTarget);
      void perform(() => save(String(form.get("name")).trim(), !builtin || form.has("partner"), undefined, menu === "default"));
    }}>
      <label>{t(menu === "default" ? "pluginEditor.setDefault" : "pluginEditor.saveAs")}<input name="name" required maxLength={48} autoFocus defaultValue={active ? `${active.name} 2` : ""} /></label>
      {(!builtin || state.media_slots?.length > 0) && <small>{t(builtin ? "pluginEditor.paramsOnly" : "pluginEditor.savesProject")}</small>}
      <label><input type="checkbox" name="partner" defaultChecked disabled={!builtin} /> {t("pluginEditor.partner")}</label>
      <button type="button" onClick={() => { setMenu(null); trigger.current?.focus(); }}>{t("track.cancel")}</button>
      <button disabled={disabled}>{t("app.save")}</button>
    </form>}
    {error && <button className="setting-error" role="alert" onClick={() => setError(undefined)}>{error}</button>}
  </header>;
}
