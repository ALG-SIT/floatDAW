export interface PeakQueryResult { data: number[]; channels: number }

export async function normalizeClipGainFromPeaks(
  queryChannel: (channel: number) => Promise<PeakQueryResult>,
  commitGain: (gainDb: number) => void,
): Promise<void> {
  const first = await queryChannel(0);
  if (!Number.isInteger(first.channels) || first.channels < 1) {
    throw new Error("Peak query returned an invalid channel count.");
  }
  const remaining = await Promise.all(Array.from({ length: first.channels - 1 }, (_, index) => queryChannel(index + 1)));
  if (remaining.some((result) => result.channels !== first.channels)) {
    throw new Error("Media channel count changed during normalization.");
  }
  const maxPeak = (data: number[]) => data.reduce((peak, value) => Math.max(peak, Math.abs(value)), 0);
  const peak = Math.max(maxPeak(first.data), ...remaining.map((result) => maxPeak(result.data)));
  if (peak > 0.0001) commitGain(20 * Math.log10(1.0 / peak));
}
