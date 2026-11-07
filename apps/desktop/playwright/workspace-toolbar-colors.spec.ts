import process from 'node:process';
import { expect, test } from '@playwright/test';
import { installTauriFixture } from './tauriFixture';
import type { TrackDetail } from '../src/types';
import { resolveTrackColor } from '../src/components/trackColors';

const evidence = process.env.FLOAT_UI_EVIDENCE_DIR ?? 'test-results/workspace-toolbar-colors';
test.use({ launchOptions: { args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'] } });
const track = (id: string, kind: TrackDetail['kind']): TrackDetail => ({
  track_id: id, name: id, kind, gain_db: 0, pan: 0, mute: false, solo: false,
  effects: [], plugin_health: [], automation: [], clips: kind !== 'midi' ? [] : [
    { clip_id: `${id}-inherit`, placement: { type: 'musical', start: 0 }, extent: { type: 'musical', len: 3840000 },
      content: { type: 'midi', value: { local_start: 0, local_len: 3840000, notes: [] } }, fades: { fade_in: null, fade_out: null }, gain_db: 0 },
    { clip_id: `${id}-explicit`, color: '#c48872', placement: { type: 'musical', start: 3840000 }, extent: { type: 'musical', len: 3840000 },
      content: { type: 'midi', value: { local_start: 0, local_len: 3840000, notes: [] } }, fades: { fade_in: null, fade_out: null }, gain_db: 0 },
  ],
});

for (const width of [1488, 760]) {
  test(`toolbar geometry is independent of panels at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await installTauriFixture(page, { tracks: [track('Bass', 'midi')] });
    await page.goto('/');
    await expect(page.locator('.workspace-toolbar')).toBeVisible();
    const rects = () => page.evaluate(() => ['.brand-row', '.transport-play', '.workspace-toolbar'].map(selector => {
      const r = document.querySelector(selector)!.getBoundingClientRect();
      return { x: r.x, y: r.y, width: r.width, height: r.height };
    }));
    const baseline = await rects();
    const check = async () => {
      expect(await rects()).toEqual(baseline);
      const panes = await page.locator('.browser-pane:visible, .ai-pane:visible').evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().top));
      for (const top of panes) expect(top).toBeGreaterThanOrEqual(baseline[2].y + baseline[2].height);
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
    };
    for (const side of ['left', 'right'] as const) {
      const toggle = page.locator(side === 'left' ? '.library-toggle' : '.context-toggle');
      if (await toggle.getAttribute('aria-expanded') === 'true') await toggle.click();
      await check();
      await toggle.click();
      const pane = page.locator(side === 'left' ? '.browser-pane' : '.ai-pane');
      await expect(pane).toBeVisible();
      await check();
      const splitter = page.locator(side === 'left' ? '.resizer-left' : '.resizer-right');
      const before = await pane.boundingBox();
      await splitter.focus();
      await splitter.press(side === 'left' ? 'ArrowLeft' : 'ArrowRight');
      expect((await pane.boundingBox())!.width).not.toBe(before!.width);
      await check();
      await page.screenshot({ path: `${evidence}/toolbar-${width}-${side}.png` });
      await toggle.click();
      await check();
    }
    await expect(page.getByRole('button', { name: 'Play', exact: true })).toBeInViewport();
  });
}

test('palette changes reach header, DOM, WebGL and sorted mixer and survive reload', async ({ page }) => {
  await page.setViewportSize({ width: 1488, height: 1058 });
  await installTauriFixture(page, { tracks: [track('Master', 'master'), track('Bus', 'bus'), track('Bass', 'midi'), track('Drums', 'midi')] });
  await page.addInitScript(() => {
    const original = WebGL2RenderingContext.prototype.bufferSubData;
    WebGL2RenderingContext.prototype.bufferSubData = function (target: number, offset: number, data: AllowSharedBufferSource, sourceOffset?: number, length?: number) {
      if (data instanceof Float32Array) {
        const colors = new Set<string>();
        for (let i = 0; i < (length ?? data.length); i += 6) colors.add([data[i + 2], data[i + 3], data[i + 4]].map(n => n.toFixed(4)).join(','));
        document.body.dataset.gpuColors = JSON.stringify([...colors]);
      }
      if (ArrayBuffer.isView(data)) return original.call(this, target, offset, data, sourceOffset ?? 0, length);
      return original.bind(this)(target, offset, data);
    };
  });
  await page.goto('/');
  const header = page.locator('.track-header[data-track-id="Bass"]');
  const inherited = page.locator('[data-clip-id="Bass-inherit"]');
  const explicit = page.locator('[data-clip-id="Bass-explicit"]');
  const rgb = (hex: string) => `rgb(${[1, 3, 5].map(n => parseInt(hex.slice(n, n + 2), 16)).join(', ')})`;
  await expect(header).toHaveCSS('border-left-color', rgb(resolveTrackColor('Bass')));
  await expect(inherited).toHaveCSS('border-color', rgb(resolveTrackColor('Bass')));
  await header.locator('.track-color-chip').click();
  await page.locator('.track-color-palette button').nth(2).click();
  const color = '#91a38a';
  const check = async () => {
    await expect(header).toHaveCSS('border-left-color', rgb(color));
    await expect(inherited).toHaveCSS('border-color', rgb(color));
    await expect(explicit).toHaveCSS('border-color', rgb('#c48872'));
    // Real WebGL vertex uploads, in either light or dark palette (body tint is intentional).
    const candidates = [[.65, .35], [.5, .06]].map(([scale, offset]) => [145, 163, 138].map(n => (n / 255 * scale + offset).toFixed(4)).join(','));
    await expect.poll(async () => {
      const colors: string[] = JSON.parse(await page.locator('body').getAttribute('data-gpu-colors') ?? '[]');
      return candidates.some(candidate => colors.includes(candidate));
    }).toBe(true);
    expect(await page.evaluate(() => JSON.parse(localStorage.getItem('float_track_colors')!).Bass)).toBe(color);
  };
  await check();
  const mixer = page.getByRole('tab', { name: 'Mixer', exact: true });
  if (!(await mixer.isVisible())) await page.locator('.dock-toggle').click();
  await mixer.click();
  const strip = page.locator('.channel-strip').filter({ has: page.getByRole('button', { name: 'Bass', exact: true }) });
  await expect(strip).toHaveCSS('border-top-color', rgb(color));
  await page.screenshot({ path: `${evidence}/colors-mixer.png` });
  await page.reload();
  await check();
  await expect(page.getByTestId('statusbar-tracks')).toHaveAttribute('data-revision', '0');
});
