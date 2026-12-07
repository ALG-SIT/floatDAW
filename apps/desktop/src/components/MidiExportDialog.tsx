import "../midiExport.css";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useMemo, useRef, useState } from "react";
import { useI18n } from "../i18n";
import { buildMidiExportArgs, midiExportErrorKey } from "../midiExport";
import type { MidiExportArgs, MidiExportResult, TrackDetail } from "../types";
import { useModalFocus } from "../useModalFocus";
import { CloseButton } from "./CloseButton";
import { resolveTrackColor } from "./trackColors";

export function MidiExportDialog({ tracks, trackColors, onClose }: {
  tracks: readonly TrackDetail[];
  trackColors: Record<string, string>;
  onClose: () => void;
}) {
  const { t, language } = useI18n();
  const midiTracks = useMemo(() => tracks.filter(track => track.kind === "midi").map(track => ({
    ...track,
    notes: track.clips.reduce((sum, clip) => sum + (clip.content.type === "midi"
      ? clip.content.value.notes.filter(note => note.len > 0 && note.velocity > 0).length : 0), 0),
  })), [tracks]);
  const [selected, setSelected] = useState(() => new Set(midiTracks.map(track => track.track_id)));
  const [previousMidiTracks, setPreviousMidiTracks] = useState(midiTracks);
  if (previousMidiTracks !== midiTracks) {
    setPreviousMidiTracks(midiTracks);
    const previousIds = new Set(previousMidiTracks.map(track => track.track_id));
    setSelected(new Set(midiTracks.filter(track => previousIds.has(track.track_id)
      ? selected.has(track.track_id) : !track.mute).map(track => track.track_id)));
  }
  const [outputPath, setOutputPath] = useState("");
  const [pickerPath, setPickerPath] = useState<string | null>(null);
  const [rangeKind, setRangeKind] = useState<MidiExportArgs["rangeKind"]>("all");
  const [includeMuted, setIncludeMuted] = useState(false);
  const [working, setWorking] = useState(false);
  const inFlight = useRef(false);
  const [pending, setPending] = useState<MidiExportArgs | null>(null);
  const [error, setError] = useState<ReturnType<typeof midiExportErrorKey> | null>(null);
  const [result, setResult] = useState<MidiExportResult | null>(null);
  const focus = useModalFocus({ onEscape: working ? undefined : pending ? () => setPending(null) : onClose });
  const nextActionRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (pending || result) nextActionRef.current?.focus();
    else if (working) focus.dialogRef.current?.focus();
  }, [working, pending, result, focus.dialogRef]);
  const args = buildMidiExportArgs(midiTracks, selected, { outputPath, rangeKind, includeMuted,
    overwrite: pickerPath !== null && pickerPath === outputPath });
  const eligible = midiTracks.filter(track => includeMuted || !track.mute);
  const locked = working || pending !== null || result !== null;
  const submit = async (submission: MidiExportArgs) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setWorking(true);
    setError(null);
    setPending(null);
    try {
      setResult(await invoke<MidiExportResult>("export_midi", { ...submission }));
    } catch (failure) {
      const key = midiExportErrorKey(failure);
      if (key === "midiExport.exists" && !submission.overwrite) setPending(submission);
      else setError(key);
    } finally {
      inFlight.current = false;
      setWorking(false);
    }
  };
  const browse = async () => {
    if (inFlight.current) return;
    inFlight.current = true;
    setWorking(true);
    setError(null);
    try {
      const path = await invoke<string | null>("plugin:dialog|save", { options: {
        title: t("midiExport.title"), defaultPath: outputPath || "export.mid",
        filters: [{ name: "MIDI", extensions: ["mid"] }],
      } });
      if (path) { setOutputPath(path); setPickerPath(path); }
    } catch { setError("midiExport.failed"); }
    finally { inFlight.current = false; setWorking(false); }
  };
  const numbers = new Intl.NumberFormat(language);
  return <div className="export-dialog-backdrop" onClick={() => !working && !pending && onClose()}>
    <div className="export-dialog-content midi-export-dialog" ref={focus.dialogRef} onKeyDown={focus.onKeyDown}
      tabIndex={-1} role="dialog" aria-modal="true" aria-labelledby="midi-export-title"
      onClick={event => event.stopPropagation()}>
      <div className="modal-header export-dialog-header">
        <h3 id="midi-export-title">{t("midiExport.title")}</h3>
        <CloseButton label={t("common.close")} disabled={working} onClick={onClose} />
      </div>
      <form onSubmit={event => {
        event.preventDefault();
        if (!locked && outputPath.trim() && args.trackIds.length > 0) void submit(args);
      }}>
        <div className="export-field">
          <label htmlFor="midi-export-path">{t("export.outputPath")}</label>
          <div className="path-row">
            <input id="midi-export-path" type="text" value={outputPath} disabled={locked} placeholder="export.mid"
              onChange={event => { setOutputPath(event.target.value); setPickerPath(null); setError(null); }} />
            <button type="button" disabled={locked} onClick={() => void browse()}>{t("export.browse")}</button>
          </div>
        </div>
        <div className="export-field">
          <label htmlFor="midi-export-range">{t("export.range")}</label>
          <select id="midi-export-range" value={rangeKind} disabled={locked}
            onChange={event => setRangeKind(event.target.value === "loop" ? "loop" : "all")}>
            <option value="all">{t("export.rangeAll")}</option>
            <option value="loop">{t("export.rangeLoop")}</option>
          </select>
        </div>
        {midiTracks.length > 0 ? <section className="midi-export-track-section" aria-labelledby="midi-export-tracks">
          <div className="midi-export-track-header">
            <span id="midi-export-tracks">{t("midiExport.tracks", { selected: args.trackIds.length, total: midiTracks.length })}</span>
            <button type="button" disabled={locked || eligible.length === 0 || args.trackIds.length === eligible.length}
              onClick={() => setSelected(previous => new Set([...previous, ...eligible.map(track => track.track_id)]))}>
              {t("midiExport.selectAll")}
            </button>
          </div>
          <div className="midi-export-tracks">
            {midiTracks.map(track => {
              const excluded = track.mute && !includeMuted;
              return <label key={track.track_id} className={`midi-export-track${excluded ? " excluded" : ""}`}>
                <input type="checkbox" aria-label={track.name} disabled={locked || excluded}
                  checked={!excluded && selected.has(track.track_id)} onChange={event => {
                    const checked = event.target.checked;
                    setSelected(previous => {
                      const next = new Set(previous);
                      if (checked) next.add(track.track_id); else next.delete(track.track_id);
                      return next;
                    });
                  }} />
                <span className="midi-export-track-color" style={{ backgroundColor: resolveTrackColor(track.track_id, trackColors) }} aria-hidden="true" />
                <span className="midi-export-track-label">
                  <span className="midi-export-track-name" title={track.name}>{track.name}</span>
                  {track.mute && <span className="midi-export-badge">{t("midiExport.muted")}</span>}
                </span>
                <span className="midi-export-track-count">{numbers.format(track.notes)}</span>
              </label>;
            })}
          </div>
        </section> : <p className="midi-export-empty">{t("midiExport.empty")}</p>}
        <label className="midi-export-include-muted">
          <input type="checkbox" role="switch" checked={includeMuted} disabled={locked}
            onChange={event => setIncludeMuted(event.target.checked)} />
          {t("midiExport.includeMuted")}
        </label>
        {pending && <p className="export-error" role="alert">{t("midiExport.exists")}</p>}
        {error && <p className="export-error" role="alert">{t(error)}</p>}
        {result && <p className="export-success" role="status">{t("midiExport.completed", { tracks: result.tracks.length, notes: result.notes })}</p>}
        <div className="export-actions">
          {!result && <button type="button" className="btn-cancel" disabled={working} ref={pending ? nextActionRef : undefined}
            onClick={pending ? () => setPending(null) : onClose}>{t("track.cancel")}</button>}
          {pending ? <button type="button" className="primary" onClick={() => void submit({ ...pending, overwrite: true })}>
            {t("midiExport.overwrite")}
          </button> : result ? <button type="button" className="primary" ref={nextActionRef} onClick={onClose}>{t("common.close")}</button>
            : <button type="submit" className="primary" disabled={working || !outputPath.trim() || args.trackIds.length === 0}>
              {t(working ? "export.exporting" : "midiExport.start")}
            </button>}
        </div>
      </form>
    </div>
  </div>;
}
