import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { ClipDetail } from '../types';
import { clipEndTick, clipStartTick, type Viewport } from '../renderer';
import { useI18n } from '../i18n';

/** Read-only preview of real clip content. Requests cannot publish into another selection. */
export function ClipPreview({ clip, timebase }: { clip: ClipDetail; timebase: Viewport }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [peaks, setPeaks] = useState<number[] | null>(null);
  const [failed, setFailed] = useState(false);
  const { t } = useI18n();
  const audio = clip.content.type === 'audio' ? clip.content.value : null;
  useEffect(() => {
    let current = true;
    setPeaks(null); setFailed(false);
    if (audio) void invoke<{ data: number[] }>('query_peaks_with_coverage', { mediaId: audio.media_id, channel: 0,
      startFrame: audio.source_start, endFrame: audio.source_start + audio.source_len, bins: 512 })
      .then(result => { if (current) setPeaks(result.data); }).catch(() => { if (current) setFailed(true); });
    return () => { current = false; };
  }, [audio?.media_id, audio?.source_start, audio?.source_len]);
  useEffect(() => {
    const node = canvas.current;
    if (!node) return;
    const draw = () => {
      const dpr = window.devicePixelRatio || 1;
      const width = node.clientWidth, height = node.clientHeight;
      node.width = width * dpr; node.height = height * dpr;
      const ctx = node.getContext('2d'); if (!ctx) return;
      ctx.scale(dpr, dpr); ctx.clearRect(0, 0, width, height);
      ctx.fillStyle = getComputedStyle(node).getPropertyValue('--accent').trim();
      if (clip.content.type === 'audio' && peaks) {
        const bins = peaks.length / 2;
        for (let i = 0; i < bins; i++) {
          const low = Math.max(-1, peaks[i * 2]), high = Math.min(1, peaks[i * 2 + 1]);
          ctx.fillRect(i / bins * width, (1 - high) * height / 2, Math.max(1, width / bins), Math.max(1, (high - low) * height / 2));
        }
      } else if (clip.content.type === 'midi') {
        const length = clipEndTick(clip, timebase) - clipStartTick(clip, timebase);
        if (length <= 0) return;
        for (const note of clip.content.value.notes) {
          ctx.fillRect((note.start - clip.content.value.local_start) / length * width, (1 - note.key / 127) * height,
            Math.max(2, note.len / length * width), 3);
        }
      }
    };
    const observer = new ResizeObserver(draw); observer.observe(node); draw();
    return () => observer.disconnect();
  }, [clip, peaks, timebase]);
  return <div className="clip-preview"><canvas ref={canvas} role="img" aria-label={clip.content.type === 'audio' ? t('clip.title') : t('tabs.piano')} />
    {audio && !peaks && <span role="status">{failed ? t('song.previewUnavailable') : t('song.previewLoading')}</span>}
  </div>;
}
