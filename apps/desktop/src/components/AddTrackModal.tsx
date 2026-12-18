import { useRef, useState } from "react";
import { useI18n } from "../i18n";
import { useModalFocus } from "../useModalFocus";
import { CloseButton } from "./CloseButton";
import { Icon } from "./Icon";

export interface AddTrackModalProps {
  /** A master already exists: choosing Master selects it instead of creating a second one. */
  masterExists?: boolean;
  onChoose(kind: "audio" | "midi" | "master"): Promise<boolean>;
  onClose(): void;
}

/** Choose the track kind before issuing the existing creation command. */
export function AddTrackModal({ masterExists = false, onChoose, onClose }: AddTrackModalProps) {
  const { t, th, isAdvanced } = useI18n();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const pending = useRef(false);
  const { dialogRef, onKeyDown } = useModalFocus({ onEscape: busy ? undefined : onClose });
  const choose = async (kind: "audio" | "midi" | "master") => {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    dialogRef.current?.focus();
    setError(false);
    try {
      if (await onChoose(kind)) onClose();
      else setError(true);
    } catch {
      setError(true);
    } finally {
      pending.current = false;
      setBusy(false);
    }
  };
  return <div className="add-track-backdrop" onMouseDown={event => {
    if (event.currentTarget === event.target && !busy) onClose();
  }}>
    <div className="add-track-dialog" role="dialog" aria-modal="true" aria-busy={busy}
      aria-labelledby="add-track-title" ref={dialogRef} tabIndex={-1} onKeyDown={onKeyDown}>
      <header className="modal-header"><h2 id="add-track-title">{t("track.addNew")}</h2>
        <CloseButton label={t("common.close")} onClick={onClose} disabled={busy} /></header>
      <div className="add-track-choices">
        <button type="button" data-testid="add-track-audio-choice" disabled={busy} onClick={() => void choose("audio")}>
          <Icon name="audio" /><strong>{t("track.audio")}</strong>{!isAdvanced && <span>{th("track.addAudioDescription")}</span>}
        </button>
        <button type="button" data-testid="add-track-midi-choice" disabled={busy} onClick={() => void choose("midi")}>
          <Icon name="instrument" /><strong>{t("track.midi")}</strong>{!isAdvanced && <span>{th("track.addMidiDescription")}</span>}
        </button>
        <button type="button" data-testid="add-track-master-choice" disabled={busy} onClick={() => void choose("master")}>
          <Icon name="mix" /><strong>{t("track.kindMaster")}</strong>
          {!isAdvanced && <span>{masterExists ? th("track.addMasterExistingDescription") : th("track.addMasterDescription")}</span>}
        </button>
      </div>
      <p className="add-track-error" role="status">{error ? t("track.addFailed") : ""}</p>
    </div>
  </div>;
}
