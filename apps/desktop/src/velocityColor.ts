/** MIDI velocity gradient: cool blue through green/yellow to warm red. */
export function velocityColor(velocity: number): string {
  const stops = [
    { at: 0, rgb: [55, 120, 190] },
    { at: 32, rgb: [68, 165, 125] },
    { at: 64, rgb: [230, 196, 55] },
    { at: 96, rgb: [235, 125, 45] },
    { at: 127, rgb: [225, 65, 45] },
  ];
  const value = Math.max(0, Math.min(127, Number.isFinite(velocity) ? velocity : 0));
  const end = stops.findIndex((stop) => stop.at >= value);
  const upper = stops[Math.max(0, end)];
  const lower = stops[Math.max(0, end - 1)];
  const amount = upper.at === lower.at ? 0 : (value - lower.at) / (upper.at - lower.at);
  const rgb = lower.rgb.map((channel, index) => Math.round(channel + (upper.rgb[index] - channel) * amount));
  return `rgb(${rgb.join(", ")})`;
}
