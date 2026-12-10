import { Icon } from "./Icon";
import { useI18n } from "../i18n";

/** Lane visibility controls anchored to the track-column ruler. */
export function TimelineLaneToggles({ tempoOpen, chordOpen, onToggleTempo, onToggleChord }: {
  tempoOpen: boolean;
  chordOpen: boolean;
  onToggleTempo: () => void;
  onToggleChord: () => void;
}) {
  const { t } = useI18n();
  return <div className="track-lane-toggles">
    <button type="button" className={tempoOpen ? "active" : ""} aria-label={t("tempomap.title")} title={t("tempomap.title")}
      aria-expanded={tempoOpen} onClick={onToggleTempo}><Icon name="tempoLane" size={13} /></button>
    <button type="button" className={chordOpen ? "active" : ""} aria-label={t("chords.toggle")} title={t("chords.toggle")}
      aria-expanded={chordOpen} onClick={onToggleChord}><span className="chord-lane-glyph" aria-hidden="true">C</span></button>
  </div>;
}
