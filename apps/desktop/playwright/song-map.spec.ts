import { expect, test } from '@playwright/test';
import { installTauriFixture } from './tauriFixture';
import type { TrackDetail } from '../src/types';

test.use({ viewport: { width: 1488, height: 1058 }, launchOptions: { args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'] } });
const bar = 3840000;
const sampleBar = 120000; // one 4/4 bar at 96 BPM and 48 kHz
const tracks: TrackDetail[] = ['Drums', 'Bass', 'Keys', 'Guitar', 'Pad', 'Vocal'].map((name, i) => ({
  track_id: name, kind: 'midi', name, gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [],
  clips: [0, 8, 16, 24, 32].map((start, j) => ({ clip_id: `${name}-${j}`, placement: { type: 'musical', start: start * bar }, extent: { type: 'musical', len: 8 * bar },
    content: { type: 'midi', value: { local_start: 0, local_len: 8 * bar,
      notes: Array.from({ length: 32 }, (_, k) => ({ id: `${i}-${j}-${k}`, start: k * 960000, len: (i === 4 ? 1.8 : .65) * 960000, key: 48 + (k * 7 + i * 3) % 24, velocity: 96, channel: 0 })) } },
    fades: { fade_in: null, fade_out: null }, gain_db: 0 })),
}));

async function openSong(page: import('@playwright/test').Page) {
  await installTauriFixture(page, { project_path: '/tmp/Coastline.floatproj', tempo_bpm: 96, tempo_changes: [{ id: 'tempo', start_beat: 0, start_sample: 0, bpm: 96, curve: 'constant' }],
    tracks, markers: ['Intro', 'Verse', 'Chorus', 'Outro'].map((name, i) => ({ id: name, name, position: { type: 'musical', start: [0, 8, 16, 32][i] * bar } })) });
  await page.goto('/');
  // Record the IPC the section click produces (command batches and runtime transport calls).
  await page.evaluate(() => {
    const ipc = window.__TAURI_INTERNALS__!;
    const original = ipc.invoke;
    const calls: Array<{ command: string; kinds?: string[]; payloads?: unknown[]; action?: unknown }> = [];
    (window as unknown as { __sectionCalls: typeof calls }).__sectionCalls = calls;
    ipc.invoke = async (command, args) => {
      if (command === 'apply_batch') {
        const commands = ((args as { batch?: { commands?: Array<{ kind: string; payload: unknown }> } }).batch?.commands) ?? [];
        calls.push({ command, kinds: commands.map(entry => entry.kind), payloads: commands.map(entry => entry.payload) });
      } else if (command === 'transport_control') calls.push({ command, action: (args as { action?: unknown }).action });
      return original(command, args);
    };
  });
  await page.getByRole('button', { name: 'Browser', exact: true }).click();
  await expect(page.locator('.song-overview')).toHaveCount(0);
  await page.getByRole('tab', { name: 'Sections', exact: true }).click();
  await expect(page.locator('.browser-pane .song-sections')).toBeVisible();
  await page.getByRole('navigation', { name: 'Sections', exact: true }).getByRole('button', { name: 'Chorus', exact: false }).click();
}

test('section navigation reveals the real range without editing, with optional contextual panels', async ({ page }) => {
  const errors: string[] = []; page.on('pageerror', e => errors.push(e.message));
  await openSong(page);
  await expect(page.locator('.ai-pane')).toBeHidden();
  await expect(page.locator('.browser-pane')).toBeVisible();
  const section = page.getByRole('navigation', { name: 'Sections', exact: true }).getByRole('button', { name: /Chorus/ });
  await expect(section).toHaveAttribute('aria-current', 'location');
  // Choosing a section sets the loop to exactly that range (one command batch) and then seeks to its start.
  await expect.poll(() => page.evaluate(() => (window as unknown as { __sectionCalls: unknown[] }).__sectionCalls)).toEqual([
    { command: 'apply_batch', kinds: ['set_loop_region'], payloads: [{ enabled: true, start_sample: 16 * sampleBar, end_sample: 32 * sampleBar }] },
    { command: 'transport_control', action: { action: 'seek', sample: 16 * sampleBar } },
  ]);
  const region = page.locator('[data-clip-id="Keys-2"]');
  const box = await region.boundingBox();
  await page.mouse.click(box!.x + 30, box!.y + 35);
  // Clip detail lives in the right Inspector (no separate clip tab or toolbar); it is opened on demand.
  await expect(page.getByRole('tab', { name: 'Clip', exact: true })).toHaveCount(0);
  await expect(page.locator('.ai-pane')).toBeHidden();
  await page.getByRole('button', { name: 'Details', exact: true }).click();
  await expect(page.locator('.ai-pane .clip-inspector')).toContainText('Keys');
  await expect(page.locator('.ai-pane .clip-preview')).toBeVisible();
  await page.screenshot({ path: '../../artifacts/song-map/desktop.png' });
  await page.getByRole('button', { name: 'Close panel', exact: true }).click();
  await expect(page.locator('.ai-pane')).toBeHidden();
  const before = await page.locator('.timeline-viewport').boundingBox();
  await page.getByRole('button', { name: 'AI Partner', exact: true }).click();
  await expect(page.locator('.ai-pane')).toBeVisible();
  await page.getByRole('button', { name: 'Close panel', exact: true }).click();
  expect(await page.locator('.timeline-viewport').boundingBox()).toEqual(before);
  await expect(page.getByRole('button', { name: 'AI Partner', exact: true })).toBeFocused();
  await page.getByRole('navigation', { name: 'Sections', exact: true }).getByRole('button', { name: 'Whole song' }).click();
  await expect(section).not.toHaveAttribute('aria-current', 'location');
  // "Whole song" only zooms: no further command or seek is issued, and the project revision is untouched.
  expect(await page.evaluate(() => (window as unknown as { __sectionCalls: unknown[] }).__sectionCalls)).toHaveLength(2);
  await expect(page.getByTestId('statusbar-tracks')).toHaveAttribute('data-revision', '0');
  expect(errors).toEqual([]);
});

test('compact and reduced-motion layouts keep playback, sections and edit controls reachable', async ({ page }) => {
  await page.setViewportSize({ width: 760, height: 740 }); await page.emulateMedia({ reducedMotion: 'reduce' });
  await openSong(page);
  await expect(page.getByRole('button', { name: 'Play', exact: true })).toBeInViewport();
  await page.getByRole('button', { name: 'Close browser', exact: true }).click();
  await expect(page.getByRole('button', { name: 'AI Partner', exact: true })).toBeInViewport();
  const metrics = await page.evaluate(() => ({ width: document.documentElement.scrollWidth, viewport: innerWidth }));
  expect(metrics.width).toBeLessThanOrEqual(metrics.viewport);
  await page.screenshot({ path: '../../artifacts/song-map/compact.png' });
});

test('a rejected section command keeps the name and position, and repeated submit cannot duplicate work', async ({ page }) => {
  await openSong(page);
  await page.evaluate(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let calls = 0;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === 'apply_batch') {
        document.body.dataset.sectionCalls = String(++calls);
        await new Promise<void>(resolve => window.addEventListener('release-section-request', () => resolve(), { once: true }));
        throw new Error('Section could not be added. Try again.');
      }
      return original(command, args);
    };
  });
  const nav = page.getByRole('navigation', { name: 'Sections', exact: true });
  await nav.getByRole('button', { name: 'Add section', exact: true }).click();
  const name = page.getByLabel('Section name', { exact: true });
  await name.fill('A long section name — 再試行の入力を保持');
  const bounds = await page.locator('.timeline-viewport').boundingBox();
  await page.locator('.song-section-form').evaluate(form => {
    form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
  });
  await expect(page.locator('body')).toHaveAttribute('data-section-calls', '1');
  await page.evaluate(() => window.dispatchEvent(new Event('release-section-request')));
  await expect(page.locator('.session-notices')).toContainText('Section could not be added');
  await expect(name).toHaveValue('A long section name — 再試行の入力を保持');
  expect(await page.locator('.timeline-viewport').boundingBox()).toEqual(bounds);
  await expect(page.getByTestId('statusbar-tracks')).toHaveAttribute('data-revision', '0');
  await name.press('Escape');
  await expect(nav.getByRole('button', { name: 'Add section', exact: true })).toBeFocused();
});
