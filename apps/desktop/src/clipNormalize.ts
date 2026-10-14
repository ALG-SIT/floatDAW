export interface PeakQueryResult { data: number[] }

export async function normalizeClipGainFromPeaks(
  queryChannel: (channel: number) => Promise<PeakQueryResult>,
  commitGain: (gainDb: number) => void,
): Promise<void> {
  const [left, right] = await Promise.all([queryChannel(0), queryChannel(1)]);
  const maxPeak = (data: number[]) => data.reduce((peak, value) => Math.max(peak, Math.abs(value)), 0);
  const peak = Math.max(maxPeak(left.data), maxPeak(right.data));
  if (peak > 0.0001) commitGain(20 * Math.log10(1.0 / peak));
}
