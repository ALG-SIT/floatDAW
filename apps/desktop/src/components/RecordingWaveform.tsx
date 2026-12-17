import type { RecordingStatus } from "../types";

interface Props {
  recording: RecordingStatus;
  view: { startSample: number; samplesPerPixel: number };
  width: number;
  top: number;
  height: number;
}

/** This is not a clip: it cannot be selected, moved or edited until commit. */
export function RecordingWaveform({ recording, view, width, top, height }: Props) {
  const { preview_start_sample: start, preview_frames: frames, preview_bin_frames: bin, preview_peaks: peaks } = recording;
  if (!recording.recording || start == null || !bin || !peaks?.length || frames <= 0) return null;
  const x = (frame: number) => (start + frame - view.startSample) / view.samplesPerPixel;
  const left = Math.max(0, x(0));
  const right = Math.min(width, x(frames));
  if (right <= left) return null;
  const mid = height / 2;
  const path: string[] = [];
  for (let i = 0; i < peaks.length; i++) {
    const from = Math.max(left, x(i * bin));
    const to = Math.min(right, x((i + 1) * bin));
    if (to <= from) continue;
    const amplitude = Math.min(1, peaks[i]) * (mid - 2);
    path.push(`M${from - left} ${mid - amplitude}H${to - left}V${mid + amplitude}H${from - left}Z`);
  }
  return <svg aria-hidden="true" className="recording-waveform" width={right - left} height={height}
    style={{ position: "absolute", top, left, pointerEvents: "none", zIndex: 1, borderRadius: 4,
      background: "var(--record-active-bg)", color: "var(--on-strong)" }}>
    <path d={path.join("")} fill="currentColor" />
    <line x1="0" x2="100%" y1={mid} y2={mid} stroke="currentColor" />
  </svg>;
}
