import { useRef, useState } from 'react';
import type { DesktopState } from '../types';
import { clipStartSample, clipEndSample } from '../renderer';
import { songMap, type SongSection } from '../songMap';
import { useI18n } from '../i18n';
import { trackColor } from './trackColors';
import { Icon } from './Icon';
import { isSectionRepeating, type SectionLoop } from '../sectionSelection';

interface Props {
  project: DesktopState;
  selectedId: string | null;
  onSelect: (section: SongSection | null) => void;
}

export function SongOverview({ project, selectedId, onSelect }: Props) {
  const { t } = useI18n();
  const { sections, end, timebase } = songMap(project);
  const active = sections.find(section => section.id === selectedId);
  const overviewSections = sections.filter((section, index) => index === 0 || sections[index - 1].start !== section.start);
  const projectName = project.project_path.split(/[\\/]/).filter(Boolean).at(-1)?.replace(/\.floatproj$/, '') ?? 'Float';
  return <section className="song-overview" aria-label={t('song.overview')}>
    <div className="song-title"><strong title={projectName}>{projectName}</strong><span>{t('song.tracks', { count: project.tracks.length })}</span></div>
    <div className="song-overview-content">
      <div className="song-overview-labels">
        {overviewSections[0]?.start > 0 && <span aria-hidden="true" style={{ flex: `0 0 ${overviewSections[0].start / end * 100}%` }} />}
        {overviewSections.length ? overviewSections.map(section => <button key={section.id} aria-pressed={active?.start === section.start}
          style={{ flex: `0 0 ${(section.end - section.start) / end * 100}%`, backgroundColor: `${trackColor(sections.indexOf(section))}40` }}
          title={`${section.name} · ${section.startLabel}–${section.endLabel}`} onClick={() => onSelect(section)}>{section.name}</button>)
          : <button style={{ flexGrow: 1 }} onClick={() => onSelect(null)}>{t('song.whole')}</button>}
      </div>
      <div className="song-miniature" aria-hidden="true">
        {project.tracks.map((track, index) => <div key={track.track_id} className="song-miniature-lane">
          {track.clips.map(clip => <span key={clip.clip_id} style={{ left: `${clipStartSample(clip, timebase) / end * 100}%`, width: `${(clipEndSample(clip, timebase) - clipStartSample(clip, timebase)) / end * 100}%`, backgroundColor: trackColor(index) }} />)}
        </div>)}
        {active && <div className="song-miniature-selection" style={{ left: `${active.start / end * 100}%`, width: `${(active.end - active.start) / end * 100}%` }} />}
      </div>
    </div>
  </section>;
}

export function SectionNavigator({ project, selectedId, onSelect, busy, onAdd, onPlay, onRepeat, ownedLoop, transportDisabled }: Props & {
  busy: boolean;
  onAdd: (name: string) => Promise<boolean>;
  onPlay: (section: SongSection) => void;
  onRepeat: (section: SongSection) => void;
  ownedLoop: SectionLoop | null;
  transportDisabled: boolean;
}) {
  const { t } = useI18n();
  const { sections } = songMap(project);
  const [adding, setAdding] = useState(false);
  const [name, setName] = useState('');
  const [pending, setPending] = useState(false);
  const gate = useRef(false);
  const addButton = useRef<HTMLButtonElement>(null);
  return <nav className="song-sections" aria-label={t('song.sections')}>
    <div className="song-sections-heading"><h2>{t('song.sections')}</h2><button ref={addButton} disabled={busy} aria-label={t('song.add')} aria-expanded={adding} onClick={() => setAdding(!adding)}><Icon name="plus" /></button></div>
    {adding && <form className="song-section-form" onSubmit={async event => {
      event.preventDefault();
      if (gate.current || !name.trim()) return;
      gate.current = true; setPending(true);
      try { if (await onAdd(name.trim())) { setName(''); setAdding(false); addButton.current?.focus(); } }
      finally { gate.current = false; setPending(false); }
    }}>
      <label>{t('song.name')}<input autoFocus value={name} onChange={event => setName(event.target.value)} onKeyDown={event => { if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); setAdding(false); addButton.current?.focus(); } }} /></label>
      <small>{t('song.atPlayhead')}</small>
      <button disabled={busy || pending || !name.trim()} type="submit">{pending ? t('app.saving') : t('song.add')}</button>
    </form>}
    <div className="song-section-list">
      <button className="song-section-all" aria-current={!selectedId ? 'location' : undefined} onClick={() => onSelect(null)}><Icon name="audio" /><span>{t('song.whole')}</span></button>
      {sections.map((section, index) => {
        const playLabel = t('song.playSection', { name: section.name });
        const repeatLabel = t('song.repeatSection', { name: section.name });
        return <div className="song-section-row" key={section.id}>
          <button className="song-section-name" aria-current={selectedId === section.id ? 'location' : undefined} onClick={() => onSelect(section)} title={section.name}>
            <span className="song-section-dot" style={{ backgroundColor: trackColor(index) }} />
            <span><strong>{section.name}</strong><small>{section.startLabel} – {section.endLabel}</small></span>
          </button>
          <button type="button" className="song-section-action" disabled={transportDisabled || section.start >= section.end}
            title={playLabel} aria-label={playLabel} onClick={() => onPlay(section)}><Icon name="play" size={14} /></button>
          <button type="button" className="song-section-action" disabled={transportDisabled || section.start >= section.end}
            title={repeatLabel} aria-label={repeatLabel} aria-pressed={isSectionRepeating(section, ownedLoop)} onClick={() => onRepeat(section)}><Icon name="loop" size={14} /></button>
        </div>;
      })}
    </div>
    {!sections.length && <p className="song-sections-empty">{t('song.empty')}</p>}
  </nav>;
}
