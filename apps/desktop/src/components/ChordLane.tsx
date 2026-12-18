import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent } from "react";
import { createPortal } from "react-dom";
import { copyToChordClipboard, pasteChordAt, pasteKeyAt, readChordClipboard } from "../chordClipboard";
import { useHeldChords } from "../chordHold";
import type { ChordDropTrack, ChordDropTrackAt } from "../chordDropTarget";
import { useI18n } from "../i18n";
import type { MessageKey } from "../locales/en";
import type { ChordEvent, ChordQuality, ChordSymbol, Harmony, KeySignature, ScaleMode, Tension } from "../types";
import {
  CHORD_QUALITIES,
  SCALE_MODES,
  TENSIONS,
  TENSION_LABEL,
  TICKS_PER_QUARTER,
  chordName,
  chordOverlaps,
  diatonicChords,
  freeChordLength,
  keyAt,
  keyContains,
  keyPrefersFlats,
  pitchClassName,
  qualitySuffix,
  sortedChords,
  sortedKeys,
} from "../harmony";
import "./chord-lane.css";

export const CHORD_LANE_HEIGHT = 44;
const KEY_ROW_HEIGHT = 16;
const EDGE_PX = 6;
const BAR_TICKS = 4 * TICKS_PER_QUARTER;

type Translate = (key: MessageKey, vars?: Record<string, string | number>) => string;

export interface ChordLaneProps {
  harmony: Harmony;
  startTick: number;
  endTick: number;
  width: number;
  tickToX: (tick: number) => number;
  xToTick: (x: number) => number;
  /** Snaps a raw tick to the active timeline grid. */
  snapTick: (tick: number) => number;
  /** Bar start at or before `tick`, honouring meter changes. */
  barStartAt: (tick: number) => number;
  /** Bar length at `tick`, honouring meter changes. */
  barLengthAt: (tick: number) => number;
  busy?: boolean;
  t: Translate;
  onUpsertChord: (chord: ChordEvent, label: string) => Promise<unknown> | void;
  onDeleteChord: (id: string) => Promise<unknown> | void;
  onUpsertKey: (key: KeySignature, label: string) => Promise<unknown> | void;
  onDeleteKey: (id: string) => Promise<unknown> | void;
  onAudition?: (symbol: ChordSymbol) => void;
  /** ポインタ下のトラック。コードをMIDIトラックへドラッグして、そのコードのMIDIリージョンを作る。 */
  trackAt?: ChordDropTrackAt;
  /** `chord`（ドロップ位置へ動かし済み）を鳴らすMIDIリージョンを `trackId` に作る。 */
  onChordToMidi?: (chord: ChordEvent, trackId: string) => void;
  /** Extra project-level tools shown in the lane's background context menu. */
  tools?: ChordLaneTool[];
}

export interface ChordLaneTool {
  id: string;
  label: string;
  run: () => void;
  disabled?: boolean;
}

type Drag = {
  id: string;
  mode: "move" | "resize";
  pointerId: number;
  originX: number;
  originY: number;
  original: ChordEvent;
  preview: ChordEvent;
  moved: boolean;
  /** ポインタがコードレーンの外へ出ている間は、動かさずにMIDIトラックへ置く操作になる。 */
  away: boolean;
  dropTrack: ChordDropTrack | null;
  /** ブロックの画面上の左端・幅（プレビュー用）。 */
  blockLeft: number;
  blockWidth: number;
  grabX: number;
};

type Picker =
  | { kind: "chord"; x: number; y: number; chord: ChordEvent; isNew: boolean }
  | { kind: "key"; x: number; y: number; key: KeySignature; isNew: boolean };

type Menu = { x: number; y: number; tick: number; chordId: string | null; keyId: string | null };

const AWAY_PX = 10;

/** Project chord track and key strip, aligned with the arrangement timeline. */
export function ChordLane(props: ChordLaneProps) {
  const { harmony, startTick, endTick, width, tickToX, xToTick, snapTick, barStartAt, barLengthAt, busy = false, t } = props;
  const { isAdvanced } = useI18n();
  const laneRef = useRef<HTMLDivElement>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const hoverTick = useRef<number | null>(null);
  const [drag, setDrag] = useState<Drag | null>(null);
  const [picker, setPicker] = useState<Picker | null>(null);
  const [menu, setMenu] = useState<Menu | null>(null);
  const chords = useMemo(() => sortedChords(harmony), [harmony]);
  const keys = useMemo(() => sortedKeys(harmony), [harmony]);
  const { held, hold } = useHeldChords(chords);
  /** 既存コードの変更を送り、反映が届くまで確定後の形を保つ。 */
  const upsertHeld = (chord: ChordEvent, label: string) => hold(chord, props.onUpsertChord(chord, label));

  useEffect(() => {
    if (selected && !chords.some(chord => chord.id === selected)) setSelected(null);
  }, [chords, selected]);
  useEffect(() => {
    if (selectedKey && !keys.some(key => key.id === selectedKey)) setSelectedKey(null);
  }, [keys, selectedKey]);

  const localX = (clientX: number) => clientX - (laneRef.current?.getBoundingClientRect().left ?? 0);
  const visible = (chord: ChordEvent) => chord.start < endTick && chord.start + chord.length > startTick;
  const nameAt = (chord: ChordEvent) => chordName(chord.symbol, keyPrefersFlats(keyAt(harmony, chord.start)));

  const defaultSymbolAt = (tick: number): ChordSymbol => {
    const key = keyAt(harmony, tick);
    if (!key) return { root: 0, quality: "major" };
    return diatonicChords(key)[0] ?? { root: key.tonic, quality: "major" };
  };

  const openNewChord = (clientX: number, clientY: number, tick: number) => {
    // Start on the active grid; the new chord runs to the end of its bar (or the next chord).
    const start = Math.max(0, snapTick(tick));
    const barEnd = barStartAt(start) + barLengthAt(start);
    const length = freeChordLength(harmony, start, barEnd - start);
    if (length <= 0) return;
    setPicker({ kind: "chord", x: clientX, y: clientY, isNew: true, chord: { id: crypto.randomUUID(), start, length, symbol: defaultSymbolAt(start) } });
  };

  const openNewKey = (clientX: number, clientY: number, tick: number) => {
    const position = keys.length === 0 ? 0 : Math.max(0, barStartAt(tick));
    if (keys.some(key => key.position === position)) return;
    const current = keyAt(harmony, position);
    setPicker({ kind: "key", x: clientX, y: clientY, isNew: true, key: { id: crypto.randomUUID(), position, tonic: current?.tonic ?? 0, mode: current?.mode ?? "major" } });
  };

  const commitDrag = (state: Drag) => {
    const { preview, original } = state;
    if (preview.start === original.start && preview.length === original.length) return;
    if (chordOverlaps(harmony, preview.start, preview.length, preview.id)) return;
    upsertHeld(preview, t(state.mode === "move" ? "chords.cmdMove" : "chords.cmdResize"));
  };

  const keyLabel = (key: KeySignature) => `${pitchClassName(key.tonic, keyPrefersFlats(key))} ${t(`chords.mode.${key.mode}` as MessageKey)}`;
  const copySelection = (chordId = selected, keyId = selectedKey) => {
    const chord = chordId ? chords.find(item => item.id === chordId) : undefined;
    const key = keyId ? keys.find(item => item.id === keyId) : undefined;
    if (chord) copyToChordClipboard({ kind: "chord", chord });
    else if (key) copyToChordClipboard({ kind: "key", key });
  };
  /** コードはグリッド位置、キーは小節頭。重なる位置では何もしない。 */
  const pasteAt = (tick: number) => {
    const item = readChordClipboard();
    if (!item || busy) return;
    if (item.kind === "chord") {
      const chord = pasteChordAt(harmony, item.chord, snapTick(tick));
      if (!chord) return;
      setSelected(chord.id);
      setSelectedKey(null);
      void props.onUpsertChord(chord, t("chords.cmdAdd"));
    } else {
      const key = pasteKeyAt(harmony, item.key, barStartAt(Math.max(0, tick)));
      if (!key) return;
      setSelectedKey(key.id);
      setSelected(null);
      void props.onUpsertKey(key, t("chords.cmdKey", { name: keyLabel(key) }));
    }
  };

  const onChordPointerDown = (event: ReactPointerEvent<HTMLDivElement>, chord: ChordEvent) => {
    if (event.button !== 0 || busy) return;
    event.stopPropagation();
    laneRef.current?.focus({ preventScroll: true });
    setSelected(chord.id);
    setSelectedKey(null);
    const rect = event.currentTarget.getBoundingClientRect();
    const mode = rect.right - event.clientX <= EDGE_PX ? "resize" : "move";
    event.currentTarget.setPointerCapture(event.pointerId);
    setDrag({
      id: chord.id, mode, pointerId: event.pointerId, originX: event.clientX, originY: event.clientY, original: chord, preview: chord, moved: false,
      away: false, dropTrack: null, blockLeft: rect.left, blockWidth: rect.width, grabX: event.clientX - rect.left,
    });
  };

  const onChordPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!drag || drag.pointerId !== event.pointerId) return;
    const deltaTicks = xToTick(localX(event.clientX)) - xToTick(localX(drag.originX));
    // 縦だけの移動でも、レーンの外（MIDIトラック）へ置く操作を始められるようにする。
    const moved = drag.moved || Math.abs(event.clientX - drag.originX) > 3 || (drag.mode === "move" && Math.abs(event.clientY - drag.originY) > 3);
    if (!moved) return;
    if (drag.mode === "move") {
      const start = Math.max(0, snapTick(drag.original.start + deltaTicks));
      // レーンの外へ出たら動かす操作ではなく、MIDIトラックへ置く操作にする。
      const rect = laneRef.current?.getBoundingClientRect();
      const away = Boolean(props.trackAt && rect && (event.clientY < rect.top - AWAY_PX || event.clientY > rect.bottom + AWAY_PX));
      const dropTrack = away ? props.trackAt?.(event.clientX, event.clientY) ?? null : null;
      setDrag({ ...drag, moved, away, dropTrack, preview: { ...drag.original, start } });
    } else {
      const end = Math.max(drag.original.start + TICKS_PER_QUARTER / 4, snapTick(drag.original.start + drag.original.length + deltaTicks));
      setDrag({ ...drag, moved, preview: { ...drag.original, length: end - drag.original.start } });
    }
  };

  const onChordPointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!drag || drag.pointerId !== event.pointerId) return;
    if (drag.moved && drag.away) {
      // 元のコードは残し、MIDIトラック上でだけ、そのコードのMIDIリージョンを作る。
      if (drag.dropTrack?.kind === "midi") props.onChordToMidi?.(drag.preview, drag.dropTrack.trackId);
    } else if (drag.moved) commitDrag(drag);
    setDrag(null);
  };

  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (busy) return;
    if ((event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey && (event.key === "c" || event.key === "v")) {
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "c") copySelection();
      else pasteAt(hoverTick.current ?? (chords.find(item => item.id === selected)?.start ?? 0));
      return;
    }
    if (!selected && selectedKey && (event.key === "Delete" || event.key === "Backspace")) {
      event.preventDefault();
      event.stopPropagation();
      void props.onDeleteKey(selectedKey);
      return;
    }
    if (!selected) return;
    const chord = chords.find(item => item.id === selected);
    if (!chord) return;
    if (event.key === "Delete" || event.key === "Backspace") {
      event.preventDefault();
      event.stopPropagation();
      void props.onDeleteChord(chord.id);
    } else if (event.key === "Enter") {
      event.preventDefault();
      const rect = laneRef.current?.getBoundingClientRect();
      setPicker({ kind: "chord", x: (rect?.left ?? 0) + tickToX(chord.start), y: (rect?.bottom ?? 0), chord, isNew: false });
    }
  };

  const blocks = chords.filter(visible).map(chord => {
    // ドラッグ中はプレビュー、確定後は反映が届くまで確定後の形を出す。
    const shown = drag?.id === chord.id ? (drag.away ? chord : drag.preview) : held.get(chord.id) ?? chord;
    const left = tickToX(shown.start);
    const right = tickToX(shown.start + shown.length);
    const invalid = drag?.id === chord.id && drag.moved && chordOverlaps(harmony, shown.start, shown.length, chord.id);
    const outOfKey = (() => {
      const key = keyAt(harmony, shown.start);
      return key ? !keyContains(key, shown.symbol.root) : false;
    })();
    return (
      <div
        key={chord.id}
        role="button"
        tabIndex={-1}
        aria-label={t("chords.chordAria", { name: nameAt(chord) })}
        aria-pressed={selected === chord.id}
        className={`chord-block${selected === chord.id ? " selected" : ""}${invalid ? " invalid" : ""}${outOfKey ? " borrowed" : ""}`}
        style={{ left, width: Math.max(2, right - left - 1) }}
        title={nameAt(chord)}
        onPointerDown={event => onChordPointerDown(event, chord)}
        onPointerMove={onChordPointerMove}
        onPointerUp={onChordPointerUp}
        onPointerCancel={() => setDrag(null)}
        onDoubleClick={event => {
          event.stopPropagation();
          setPicker({ kind: "chord", x: event.clientX, y: event.clientY, chord, isNew: false });
        }}
        onContextMenu={event => {
          event.preventDefault();
          event.stopPropagation();
          setSelected(chord.id);
          setSelectedKey(null);
          setMenu({ x: event.clientX, y: event.clientY, tick: chord.start, chordId: chord.id, keyId: null });
        }}
        onClick={() => props.onAudition?.(chord.symbol)}
      >
        <span className="chord-block-name">{nameAt(shown)}</span>
      </div>
    );
  });

  const keyFlags = keys.map(key => {
    const left = Math.max(0, tickToX(key.position));
    if (left > width) return null;
    const label = `${pitchClassName(key.tonic, keyPrefersFlats(key))} ${t(`chords.mode.${key.mode}` as MessageKey)}`;
    return (
      <button
        type="button"
        key={key.id}
        className={`key-flag${selectedKey === key.id ? " selected" : ""}`}
        aria-pressed={selectedKey === key.id}
        style={{ left }}
        disabled={busy}
        title={t("chords.editKey")}
        onPointerDown={event => { event.stopPropagation(); setSelectedKey(key.id); setSelected(null); laneRef.current?.focus({ preventScroll: true }); }}
        onClick={event => setPicker({ kind: "key", x: event.clientX, y: event.clientY, key, isNew: false })}
        onContextMenu={event => {
          event.preventDefault();
          event.stopPropagation();
          setSelectedKey(key.id);
          setSelected(null);
          setMenu({ x: event.clientX, y: event.clientY, tick: key.position, chordId: null, keyId: key.id });
        }}
      >{label}</button>
    );
  });

  return (
    <div
      ref={laneRef}
      className="chord-lane"
      style={{ width, height: CHORD_LANE_HEIGHT }}
      tabIndex={0}
      aria-label={t("chords.laneAria")}
      onKeyDown={onKeyDown}
      onPointerDown={() => { setSelected(null); setSelectedKey(null); }}
      onPointerMove={event => { hoverTick.current = Math.max(0, xToTick(localX(event.clientX))); }}
      onContextMenu={event => {
        event.preventDefault();
        setMenu({ x: event.clientX, y: event.clientY, tick: Math.max(0, xToTick(localX(event.clientX))), chordId: null, keyId: null });
      }}
    >
      <div
        className="key-row"
        style={{ height: KEY_ROW_HEIGHT }}
        onDoubleClick={event => !busy && openNewKey(event.clientX, event.clientY, Math.max(0, xToTick(localX(event.clientX))))}
      >
        {keys.length === 0 && (
          <button type="button" className="key-flag key-flag-empty" style={{ left: 4 }} disabled={busy}
            onPointerDown={event => event.stopPropagation()}
            onClick={event => openNewKey(event.clientX, event.clientY, 0)}>{t("chords.setKey")}</button>
        )}
        {keyFlags}
      </div>
      <div
        className="chord-row"
        style={{ height: CHORD_LANE_HEIGHT - KEY_ROW_HEIGHT }}
        onDoubleClick={event => !busy && openNewChord(event.clientX, event.clientY, Math.max(0, xToTick(localX(event.clientX))))}
      >
        {chords.length === 0 && !isAdvanced && <span className="chord-lane-hint">{t("chords.emptyHint")}</span>}
        {blocks}
      </div>
      {drag?.away && drag.dropTrack?.kind === "midi" && createPortal(
        // 置き先のMIDIトラック上に、できあがるリージョンを半透明で見せる。
        <div className="chord-drop-preview" aria-hidden="true"
          style={{
            left: (laneRef.current?.getBoundingClientRect().left ?? 0) + tickToX(drag.preview.start),
            top: drag.dropTrack.top,
            width: Math.max(2, tickToX(drag.preview.start + drag.preview.length) - tickToX(drag.preview.start)),
            height: drag.dropTrack.height,
          }}>
          <span>{chordName(drag.preview.symbol, keyPrefersFlats(keyAt(harmony, drag.preview.start)))}</span>
        </div>,
        document.body,
      )}
      {menu && <LaneMenu menu={menu} t={t} busy={busy} tools={props.tools ?? []} onClose={() => setMenu(null)}
        canPaste={readChordClipboard() !== null}
        onCopyChord={() => copySelection(menu.chordId, null)}
        onCopyKey={() => copySelection(null, menu.keyId)}
        onPaste={() => pasteAt(menu.tick)}
        onAddChord={() => openNewChord(menu.x, menu.y, menu.tick)}
        onAddKey={() => openNewKey(menu.x, menu.y, menu.tick)}
        onEditChord={() => {
          const chord = chords.find(item => item.id === menu.chordId);
          if (chord) setPicker({ kind: "chord", x: menu.x, y: menu.y, chord, isNew: false });
        }}
        onDuplicateChord={() => {
          const chord = chords.find(item => item.id === menu.chordId);
          if (!chord) return;
          const start = chord.start + chord.length;
          const length = freeChordLength(harmony, start, chord.length);
          if (length > 0) void props.onUpsertChord({ ...chord, id: crypto.randomUUID(), start, length }, t("chords.cmdAdd"));
        }}
        onDeleteChord={() => menu.chordId && void props.onDeleteChord(menu.chordId)}
        onEditKey={() => {
          const key = keys.find(item => item.id === menu.keyId);
          if (key) setPicker({ kind: "key", x: menu.x, y: menu.y, key, isNew: false });
        }}
        onDeleteKey={() => menu.keyId && void props.onDeleteKey(menu.keyId)}
      />}
      {picker?.kind === "chord" && <ChordPicker
        anchor={picker}
        chord={picker.chord}
        keySignature={keyAt(harmony, picker.chord.start)}
        t={t}
        onAudition={props.onAudition}
        onCancel={() => setPicker(null)}
        onCommit={symbol => {
          const chord = { ...picker.chord, symbol };
          setPicker(null);
          // Applying an unchanged chord is a no-op, not a history entry.
          if (!picker.isNew && chordName(picker.chord.symbol) === chordName(symbol)) return;
          if (picker.isNew) void props.onUpsertChord(chord, t("chords.cmdAdd"));
          else upsertHeld(chord, t("chords.cmdEdit", { name: chordName(symbol) }));
        }}
      />}
      {picker?.kind === "key" && <KeyPicker
        anchor={picker}
        keySignature={picker.key}
        t={t}
        onCancel={() => setPicker(null)}
        onCommit={(tonic, mode) => {
          const key = { ...picker.key, tonic, mode };
          setPicker(null);
          if (!picker.isNew && picker.key.tonic === tonic && picker.key.mode === mode) return;
          void props.onUpsertKey(key, t("chords.cmdKey", { name: `${pitchClassName(tonic, keyPrefersFlats(key))} ${t(`chords.mode.${mode}` as MessageKey)}` }));
        }}
      />}
    </div>
  );
}

function usePopoverPosition(anchor: { x: number; y: number }) {
  const ref = useRef<HTMLDivElement>(null);
  const [position, setPosition] = useState({ left: anchor.x, top: anchor.y + 6 });
  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return;
    const rect = element.getBoundingClientRect();
    setPosition({
      left: Math.max(8, Math.min(anchor.x, window.innerWidth - rect.width - 8)),
      top: anchor.y + 6 + rect.height > window.innerHeight - 8 ? Math.max(8, anchor.y - rect.height - 6) : anchor.y + 6,
    });
  }, [anchor.x, anchor.y]);
  return { ref, position };
}

function useDismiss(ref: React.RefObject<HTMLDivElement | null>, onCancel: () => void) {
  useEffect(() => {
    const onPointer = (event: PointerEvent) => {
      if (event.target instanceof Node && !ref.current?.contains(event.target)) onCancel();
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        onCancel();
      }
    };
    document.addEventListener("pointerdown", onPointer, true);
    document.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("pointerdown", onPointer, true);
      document.removeEventListener("keydown", onKey, true);
    };
  }, [ref, onCancel]);
}

interface ChordPickerProps {
  anchor: { x: number; y: number };
  chord: ChordEvent;
  keySignature: KeySignature | null;
  t: Translate;
  onAudition?: (symbol: ChordSymbol) => void;
  onCommit: (symbol: ChordSymbol) => void;
  onCancel: () => void;
}

/** Root / quality / tension / bass picker with one-click diatonic chords for the key. */
export function ChordPicker({ anchor, chord, keySignature, t, onAudition, onCommit, onCancel }: ChordPickerProps) {
  const { ref, position } = usePopoverPosition(anchor);
  useDismiss(ref, onCancel);
  const [symbol, setSymbol] = useState<ChordSymbol>(chord.symbol);
  const flats = keyPrefersFlats(keySignature);
  const update = (next: ChordSymbol) => {
    setSymbol(next);
    onAudition?.(next);
  };
  const toggleTension = (tension: Tension) => {
    const tensions = symbol.tensions ?? [];
    update({ ...symbol, tensions: tensions.includes(tension) ? tensions.filter(item => item !== tension) : [...tensions, tension] });
  };
  const diatonic = keySignature ? diatonicChords(keySignature, symbol.quality.endsWith("7")) : [];
  return createPortal(
    <div ref={ref} className="chord-picker" role="dialog" aria-label={t("chords.pickerTitle")} style={position}
      onKeyDown={event => {
        if (event.key === "Enter" && !(event.target instanceof HTMLSelectElement)) {
          event.preventDefault();
          onCommit(symbol);
        }
      }}>
      <header className="chord-picker-header">
        <strong className="chord-picker-name">{chordName(symbol, flats)}</strong>
        {keySignature && <span className="chord-picker-key">{pitchClassName(keySignature.tonic, flats)} {t(`chords.mode.${keySignature.mode}` as MessageKey)}</span>}
      </header>
      {diatonic.length > 0 && <section className="chord-picker-section">
        <h4>{t("chords.inKey")}</h4>
        <div className="chord-picker-grid diatonic">
          {diatonic.map((item, index) => (
            <button type="button" key={`${item.root}-${item.quality}`} onClick={() => update({ ...item, tensions: [], bass: null })}
              aria-pressed={item.root === symbol.root && item.quality === symbol.quality}>
              <small>{["I", "II", "III", "IV", "V", "VI", "VII"][index]}</small>{chordName(item, flats)}
            </button>
          ))}
        </div>
      </section>}
      <section className="chord-picker-section">
        <h4>{t("chords.root")}</h4>
        <div className="chord-picker-grid roots">
          {Array.from({ length: 12 }, (_, pitchClass) => (
            <button type="button" key={pitchClass} aria-pressed={symbol.root === pitchClass}
              className={keySignature && keyContains(keySignature, pitchClass) ? "in-key" : ""}
              onClick={() => update({ ...symbol, root: pitchClass, bass: symbol.bass === pitchClass ? null : symbol.bass })}>
              {pitchClassName(pitchClass, flats)}
            </button>
          ))}
        </div>
      </section>
      <section className="chord-picker-section">
        <h4>{t("chords.quality")}</h4>
        <div className="chord-picker-grid qualities">
          {CHORD_QUALITIES.map((quality: ChordQuality) => (
            <button type="button" key={quality} aria-pressed={symbol.quality === quality} onClick={() => update({ ...symbol, quality })}>
              {pitchClassName(symbol.root, flats)}{qualitySuffix(quality)}
            </button>
          ))}
        </div>
      </section>
      <section className="chord-picker-section chord-picker-inline">
        <div>
          <h4>{t("chords.tensions")}</h4>
          <div className="chord-picker-grid tensions">
            {TENSIONS.map(tension => (
              <button type="button" key={tension} aria-pressed={(symbol.tensions ?? []).includes(tension)} onClick={() => toggleTension(tension)}>
                {TENSION_LABEL[tension]}
              </button>
            ))}
          </div>
        </div>
        <label className="chord-picker-bass">
          <h4>{t("chords.bass")}</h4>
          <select value={symbol.bass ?? ""} onChange={event => update({ ...symbol, bass: event.target.value === "" ? null : Number(event.target.value) })}>
            <option value="">{t("chords.bassRoot")}</option>
            {Array.from({ length: 12 }, (_, pitchClass) => pitchClass).filter(pitchClass => pitchClass !== symbol.root).map(pitchClass => (
              <option key={pitchClass} value={pitchClass}>/{pitchClassName(pitchClass, flats)}</option>
            ))}
          </select>
        </label>
      </section>
      <footer className="chord-picker-footer">
        <button type="button" onClick={onCancel}>{t("chords.cancel")}</button>
        <button type="button" className="primary" onClick={() => onCommit(symbol)}>{t("chords.apply")}</button>
      </footer>
    </div>,
    document.body,
  );
}

interface KeyPickerProps {
  anchor: { x: number; y: number };
  keySignature: KeySignature;
  t: Translate;
  onCommit: (tonic: number, mode: ScaleMode) => void;
  onCancel: () => void;
}

export function KeyPicker({ anchor, keySignature, t, onCommit, onCancel }: KeyPickerProps) {
  const { ref, position } = usePopoverPosition(anchor);
  useDismiss(ref, onCancel);
  const [tonic, setTonic] = useState(keySignature.tonic);
  const [mode, setMode] = useState<ScaleMode>(keySignature.mode);
  const flats = keyPrefersFlats({ tonic, mode });
  return createPortal(
    <div ref={ref} className="chord-picker key-picker" role="dialog" aria-label={t("chords.keyTitle")} style={position}
      onKeyDown={event => {
        if (event.key === "Enter" && !(event.target instanceof HTMLSelectElement)) {
          event.preventDefault();
          onCommit(tonic, mode);
        }
      }}>
      <header className="chord-picker-header"><strong className="chord-picker-name">{pitchClassName(tonic, flats)} {t(`chords.mode.${mode}` as MessageKey)}</strong></header>
      <section className="chord-picker-section">
        <h4>{t("chords.tonic")}</h4>
        <div className="chord-picker-grid roots">
          {Array.from({ length: 12 }, (_, pitchClass) => (
            <button type="button" key={pitchClass} aria-pressed={tonic === pitchClass} onClick={() => setTonic(pitchClass)}>{pitchClassName(pitchClass, flats)}</button>
          ))}
        </div>
      </section>
      <section className="chord-picker-section">
        <h4>{t("chords.scale")}</h4>
        <select className="key-picker-mode" value={mode} onChange={event => setMode(event.target.value as ScaleMode)}>
          {SCALE_MODES.map(item => <option key={item} value={item}>{t(`chords.mode.${item}` as MessageKey)}</option>)}
        </select>
      </section>
      <footer className="chord-picker-footer">
        <button type="button" onClick={onCancel}>{t("chords.cancel")}</button>
        <button type="button" className="primary" onClick={() => onCommit(tonic, mode)}>{t("chords.apply")}</button>
      </footer>
    </div>,
    document.body,
  );
}

interface LaneMenuProps {
  menu: Menu;
  t: Translate;
  busy: boolean;
  tools: ChordLaneTool[];
  onClose: () => void;
  onAddChord: () => void;
  onAddKey: () => void;
  canPaste: boolean;
  onCopyChord: () => void;
  onCopyKey: () => void;
  onPaste: () => void;
  onEditChord: () => void;
  onDuplicateChord: () => void;
  onDeleteChord: () => void;
  onEditKey: () => void;
  onDeleteKey: () => void;
}

function LaneMenu({ menu, t, busy, tools, onClose, ...actions }: LaneMenuProps) {
  const { ref, position } = usePopoverPosition({ x: menu.x, y: menu.y - 6 });
  useDismiss(ref, onClose);
  const item = (label: string, action: () => void, danger = false) => (
    <button type="button" role="menuitem" disabled={busy} className={danger ? "danger" : ""}
      onClick={() => { onClose(); action(); }}>{label}</button>
  );
  return createPortal(
    <div ref={ref} className="timeline-context-menu chord-lane-menu" role="menu" style={position}>
      {menu.chordId ? <>
        {item(t("chords.edit"), actions.onEditChord)}
        {item(t("fbChords.copy"), actions.onCopyChord)}
        {item(t("chords.duplicateNext"), actions.onDuplicateChord)}
        {item(t("chords.delete"), actions.onDeleteChord, true)}
      </> : menu.keyId ? <>
        {item(t("chords.editKey"), actions.onEditKey)}
        {item(t("fbChords.copy"), actions.onCopyKey)}
        {item(t("chords.deleteKey"), actions.onDeleteKey, true)}
      </> : <>
        {item(t("chords.add"), actions.onAddChord)}
        {item(t("chords.addKey"), actions.onAddKey)}
        <button type="button" role="menuitem" disabled={busy || !actions.canPaste}
          onClick={() => { onClose(); actions.onPaste(); }}>{t("fbChords.paste")}</button>
        {tools.length > 0 && <hr className="chord-lane-menu-separator" />}
        {tools.map(tool => (
          <button type="button" role="menuitem" key={tool.id} disabled={busy || tool.disabled}
            onClick={() => { onClose(); tool.run(); }}>{tool.label}</button>
        ))}
      </>}
    </div>,
    document.body,
  );
}

export { BAR_TICKS };
