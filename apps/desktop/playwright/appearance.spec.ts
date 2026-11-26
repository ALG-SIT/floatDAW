import { runNativeMenuCommand } from "./workspaceHelpers";
import { expect, test } from '@playwright/test';
import { installTauriFixture } from './tauriFixture';
import type { TrackDetail } from '../src/types';

test.use({ viewport: { width: 1440, height: 960 }, launchOptions: { args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'] } });

const track: TrackDetail = { track_id: 'keys', kind: 'midi', name: 'Keys', gain_db: 0, pan: 0, mute: false, solo: false,
  automation: [], plugin_health: [], effects: [],
  clips: [{ clip_id: 'notes', placement: { type: 'musical', start: 0 }, extent: { type: 'musical', len: 15360000 }, gain_db: 0,
    fades: { fade_in: null, fade_out: null }, content: { type: 'midi', value: { local_start: 0, local_len: 15360000,
      notes: [{ id: 'note', start: 0, len: 960000, key: 60, velocity: 100, channel: 0 }] } } }] };

const bodyBackground = (page: import('@playwright/test').Page) =>
  page.evaluate(() => getComputedStyle(document.body).backgroundColor);

async function open(page: import('@playwright/test').Page) {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto('/');
  await expect(page.locator('.track-header-title')).toContainText('Keys');
}

test('follows the OS dark appearance by default', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'dark' });
  await open(page);
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  expect(await bodyBackground(page)).toBe('rgb(11, 11, 12)');

  await page.emulateMedia({ colorScheme: 'light' });
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');
  expect(await bodyBackground(page)).toBe('rgb(244, 242, 238)');
});

test('an explicit appearance overrides the OS and survives reload', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'light' });
  await open(page);
  await runNativeMenuCommand(page, "view.settings");
  const theme = page.locator('#settings-theme');
  await expect(theme.getByRole('button', { name: 'System' })).toHaveAttribute('aria-pressed', 'true');
  await theme.getByRole('button', { name: 'Dark' }).click();
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');

  await page.reload();
  await expect(page.locator('.track-header-title')).toContainText('Keys');
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  expect(await bodyBackground(page)).toBe('rgb(11, 11, 12)');
});
