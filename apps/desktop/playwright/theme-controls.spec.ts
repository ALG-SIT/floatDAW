import { runNativeMenuCommand } from "./workspaceHelpers";
import { expect, test } from '@playwright/test';
import { installTauriFixture } from './tauriFixture';
import type { AppSettings, TrackDetail } from '../src/types';

test.use({ viewport: { width: 1440, height: 960 }, launchOptions: { args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'] } });
const track: TrackDetail = { track_id: 'keys', kind: 'midi', name: 'Keys', gain_db: 0, pan: 0, mute: false, solo: false,
  automation: [], plugin_health: [], effects: [{ id: 'synth', stable_slot_id: 'synth', plugin_id: { backend: 'built_in', id: 'float.synth' },
    enabled: true, params: {}, state_ref: null, latency_samples: 0 }],
  clips: [{ clip_id: 'notes', placement: { type: 'musical', start: 0 }, extent: { type: 'musical', len: 15360000 }, gain_db: 0,
    fades: { fade_in: null, fade_out: null }, content: { type: 'midi', value: { local_start: 0, local_len: 15360000,
      notes: [{ id: 'note', start: 0, len: 960000, key: 60, velocity: 100, channel: 0 }] } } }] };

async function open(page: import('@playwright/test').Page) {
  await installTauriFixture(page, { tracks: [track] });
  await page.goto('/');
  await expect(page.locator('.track-header-title')).toContainText('Keys');
}

test('one AI provider edit persists settings once under StrictMode', async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let saves = 0;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === 'test_settings_save_count') return saves;
      if (command === 'set_app_settings') saves += 1;
      return original(command, args);
    };
  });
  await page.goto('/');
  await runNativeMenuCommand(page, "view.settings");
  await page.getByRole('tab', { name: 'AI Partner', exact: true }).click();
  await page.locator('#settings-ai-provider').selectOption('ollama');
  await expect(page.locator('#settings-ai-endpoint')).toBeVisible();
  expect(await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke('test_settings_save_count'))).toBe(1);
});

test('model lookup completion preserves general settings edited while waiting', async ({ page }) => {
  await installTauriFixture(page, { tracks: [track] });
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let terminology = 'friendly';
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === 'get_app_settings') {
        const settings = await original(command, args) as AppSettings;
        return { ...settings, ai: { ...settings.ai, provider: 'ollama' } };
      }
      if (command === 'list_ai_models') {
        await new Promise<void>(resolve => window.addEventListener('finish-model-lookup', () => resolve(), { once: true }));
        return [{ id: 'fixture-model' }];
      }
      if (command === 'set_app_settings') terminology = (args!.settings as AppSettings).general.terminology_mode;
      if (command === 'test_saved_terminology') return terminology;
      return original(command, args);
    };
  });
  await page.goto('/');
  await runNativeMenuCommand(page, "view.settings");
  const dialog = page.getByRole('dialog', { name: 'Settings', exact: true });
  await dialog.getByRole('tab', { name: 'AI Partner', exact: true }).click();
  await dialog.getByRole('button', { name: 'Fetch models', exact: true }).click();
  await expect(dialog.getByRole('button', { name: 'Fetching…', exact: true })).toBeDisabled();
  await dialog.getByRole('tab', { name: 'General', exact: true }).click();
  await page.locator('#settings-terminology').selectOption('technical');
  await page.evaluate(() => window.dispatchEvent(new Event('finish-model-lookup')));
  await dialog.getByRole('tab', { name: 'AI Partner', exact: true }).click();
  await expect(page.locator('#settings-ai-model')).toHaveValue('fixture-model');
  await dialog.getByRole('tab', { name: 'General', exact: true }).click();
  await expect(page.locator('#settings-terminology')).toHaveValue('technical');
  expect(await page.evaluate(() => window.__TAURI_INTERNALS__!.invoke('test_saved_terminology'))).toBe('technical');
});

for (const tab of ['General', 'Audio', 'AI Partner']) {
  test(`settings ${tab} tab and provider form use readable light surfaces`, async ({ page }) => {
    await open(page);
    await runNativeMenuCommand(page, "view.settings");
    const dialog = page.getByRole('dialog', { name: 'Settings', exact: true });
    await expect(dialog).toHaveCSS('color', 'rgb(41, 44, 48)');
    await expect(dialog.locator('h3')).toHaveCSS('color', 'rgb(41, 44, 48)');
    const activeTab = dialog.getByRole('tab', { name: tab, exact: true });
    await activeTab.click();
    await expect(activeTab).toHaveAttribute('aria-selected', 'true');
    const contrast = () => activeTab.evaluate(element => {
      const { color, backgroundColor } = getComputedStyle(element);
      const luminance = (rgb: string) => rgb.match(/\d+/g)!.slice(0, 3).reduce((sum, channel, i) => {
        const srgb = Number(channel) / 255;
        return sum + (srgb <= 0.04045 ? srgb / 12.92 : ((srgb + 0.055) / 1.055) ** 2.4) * [0.2126, 0.7152, 0.0722][i];
      }, 0);
      const [lighter, darker] = [luminance(color), luminance(backgroundColor)].sort((a, b) => b - a);
      return (lighter + 0.05) / (darker + 0.05);
    });
    await expect.poll(contrast).toBeGreaterThanOrEqual(4.5);
    await page.mouse.move(0, 0);
    await expect.poll(contrast).toBeGreaterThanOrEqual(4.5);
    const inputs = dialog.locator('select');
    for (const input of await inputs.all()) {
      await expect(input).toHaveCSS('background-color', 'rgb(244, 242, 238)');
      await expect(input).toHaveCSS('color', 'rgb(41, 44, 48)');
    }
    if (tab === 'AI Partner') {
      await page.locator('#settings-ai-provider').selectOption('ollama');
      await expect(page.locator('#settings-ai-endpoint')).toBeVisible();
    }
    await page.screenshot({ path: `../../artifacts/theme-controls/settings-${tab.replace(' ', '-')}.png` });
  });
}

test('settings provider form stays within a narrow viewport after resizing', async ({ page }) => {
  await open(page);
  await runNativeMenuCommand(page, "view.settings");
  const dialog = page.getByRole('dialog', { name: 'Settings', exact: true });
  await dialog.getByRole('tab', { name: 'AI Partner', exact: true }).click();
  await page.locator('#settings-ai-provider').selectOption('ollama');
  await expect(page.locator('#settings-ai-endpoint')).toBeVisible();
  await page.setViewportSize({ width: 760, height: 740 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await expect(dialog.getByRole('button', { name: 'Close', exact: true })).toBeInViewport();
  const bounds = await dialog.boundingBox();
  expect(bounds!.x).toBeGreaterThanOrEqual(0);
  expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(760);
  await page.screenshot({ path: '../../artifacts/theme-controls/settings-compact.png' });
  await dialog.getByRole('button', { name: 'Close', exact: true }).click();
  await expect(dialog).not.toBeVisible();
});

test('export uses readable light surfaces at a narrow width', async ({ page }) => {
  await open(page);
  await page.setViewportSize({ width: 760, height: 740 });
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await runNativeMenuCommand(page, "transport.export");
  await expect(page.locator('.export-dialog-content h3')).toHaveCSS('color', 'rgb(41, 44, 48)');
  await page.screenshot({ path: '../../artifacts/theme-controls/export.png' });
});

test('menus, device controls, inspector and mixer remain themed and fit the compact track header', async ({ page }) => {
  await open(page);
  const header = page.locator('.track-header');
  const headerBox = (await header.boundingBox())!;
  for (const control of await header.locator('.knob, .track-input-select').all()) {
    const b = (await control.boundingBox())!;
    expect(b.x).toBeGreaterThanOrEqual(headerBox.x);
    expect(b.x + b.width).toBeLessThanOrEqual(headerBox.x + headerBox.width);
    expect(b.y + b.height).toBeLessThanOrEqual(headerBox.y + headerBox.height);
  }
  await header.click({ button: 'right' });
  await expect(page.locator('.track-context-menu')).toHaveCSS('background-color', 'rgb(251, 250, 248)');
  await page.screenshot({ path: '../../artifacts/theme-controls/track-menu.png' });
  await page.keyboard.press('Escape');
  await page.locator('.track-header-title strong').click();
  await page.getByTestId('ci-track-panel').getByRole('tab', { name: 'Inserts' }).click();
  const deviceSection = page.locator('.ci-device-section');
  await expect(deviceSection).toBeVisible();
  // Compact insert rows expose power, the named editor button, and reorder/remove actions.
  const card = deviceSection.locator('.device-card').first();
  await expect(page.locator('.synth-controls')).toHaveCount(0);
  await expect(card).toBeInViewport({ ratio: 1 });
  await expect(card.locator('.device-power')).toHaveAttribute('aria-pressed', 'true');
  await expect(card.locator('.device-card-body')).toContainText('Float Synth');
  await expect(card.locator('.device-card-body')).toHaveAttribute('aria-label', 'Open editor for Float Synth');
  await expect(card.locator('.device-card-body')).toBeInViewport({ ratio: 1 });
  await expect(card.locator('.device-remove')).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: '../../artifacts/theme-controls/synth.png' });
  await page.getByRole('tab', { name: 'Mixer', exact: true }).click();
  await page.screenshot({ path: '../../artifacts/theme-controls/mixer.png' });
  const inspectorPanel = page.locator('.ci-track-panel');
  await expect(inspectorPanel).toBeVisible();
  const panelBox = (await inspectorPanel.boundingBox())!;
  await inspectorPanel.getByRole('tab', { name: 'Channel' }).click();
  const inspectorControls = inspectorPanel.locator('.track-channel-controls');
  await expect(inspectorControls).toBeVisible();
  const controlsBox = (await inspectorControls.boundingBox())!;
  expect(controlsBox.x).toBeGreaterThanOrEqual(panelBox.x);
  expect(controlsBox.x + controlsBox.width).toBeLessThanOrEqual(panelBox.x + panelBox.width + 1);
  await expect(inspectorControls.locator('.knob')).toBeVisible();
  await expect(inspectorControls.locator('.channel-fader')).toBeVisible();
  await expect(inspectorControls.locator('.channel-buttons button')).toHaveCount(3);
  await page.screenshot({ path: '../../artifacts/theme-controls/inspector.png' });
  await page.locator('.context-toggle').click();
  for (const tab of ['History', 'Analysis', 'Partner']) {
    await page.locator('.context-tabs').getByRole('tab', { name: tab, exact: true }).click();
    await page.screenshot({ path: `../../artifacts/theme-controls/${tab.toLowerCase()}.png` });
  }
  await page.locator('.context-toggle').click();
  await expect(page.locator('.ai-pane')).toBeHidden();
  await expect(page.getByRole('complementary', { name: 'Browser' })).toBeVisible();
  await page.screenshot({ path: '../../artifacts/theme-controls/library.png' });
  await page.locator('h1').click();
  const timelineBeforeHelp = await page.locator('.timeline-viewport').boundingBox();
  await page.keyboard.press('?');
  await expect(page.locator('.settings-modal')).toBeInViewport({ ratio: 1 });
  expect(await page.locator('.timeline-viewport').boundingBox()).toEqual(timelineBeforeHelp);
  await expect(page.locator('.settings-modal .close-button')).toBeFocused();
  await page.screenshot({ path: '../../artifacts/theme-controls/shortcuts.png' });
  await page.locator('.settings-modal .close-button').click();
  await page.getByRole('button', { name: 'Commands', exact: true }).click();
  await expect(page.locator('.command-palette')).toBeVisible();
  await page.screenshot({ path: '../../artifacts/theme-controls/commands.png' });
});

test('knob numeric entry and keyboard commit exact values; wheel and Escape do not commit', async ({ page }) => {
  await open(page);
  await page.evaluate(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === 'apply_batch') document.body.dataset.lastBatch = JSON.stringify(args);
      return original(command, args);
    };
  });
  const gain = page.getByRole('slider', { name: 'Keys, Gain', exact: true });
  await gain.focus();
  const box = (await gain.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.wheel(0, 120);
  await expect(gain).toHaveValue('0');
  await gain.press('ArrowDown');
  await expect.poll(() => page.locator('body').getAttribute('data-last-batch')).toContain('"value":-0.5');
  // Values are typed in place: double-click the control (no always-on readout in the header).
  await gain.dblclick();
  const number = page.locator('.knob-value-input');
  await number.fill('-12'); await number.press('Enter');
  await expect.poll(() => page.locator('body').getAttribute('data-last-batch')).toContain('"value":-12');
  const committed = await page.locator('body').getAttribute('data-last-batch');
  await gain.dblclick(); await number.fill('-36'); await number.press('Escape');
  expect(await page.locator('body').getAttribute('data-last-batch')).toBe(committed);
});

test('completed and rejected gain gestures release their preview so Undo stays authoritative', async ({ page }) => {
  await open(page);
  await page.evaluate(async () => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let backend = await original('query_state') as import('../src/types').DesktopState;
    let previous = structuredClone(backend);
    window.__TAURI_INTERNALS__!.invoke = async (command, args = {}) => {
      if (command === 'query_state') return structuredClone(backend);
      if (command === 'apply_batch') {
        if (document.body.dataset.refuseGain) throw new Error('Gain change refused. Try again.');
        const batch = args.batch as { commands: { kind: string; payload: { track: string; value: { type: string; value: number } } }[] };
        for (const entry of batch.commands) {
          if (entry.kind === 'set_track_param' && entry.payload.value.type === 'volume') {
            previous = structuredClone(backend);
            backend.tracks.find(track => track.track_id === entry.payload.track)!.gain_db = entry.payload.value.value;
            backend.revision++; backend.can_undo = true;
          }
        }
        return { revision: backend.revision };
      }
      if (command === 'undo') { const revision = backend.revision + 1; backend = structuredClone(previous); backend.revision = revision; return null; }
      return original(command, args);
    };
  });
  const gain = page.getByRole('slider', { name: 'Keys, Gain', exact: true });
  const setValue = async (value: string) => { await gain.dblclick(); await page.locator('.knob-value-input').fill(value); await page.locator('.knob-value-input').press('Enter'); };
  await setValue('-6');
  await expect(page.getByTestId('statusbar-tracks')).toHaveAttribute('data-revision', '1');
  await expect(gain).toHaveValue('-6');
  await page.getByRole('button', { name: 'Undo', exact: true }).click();
  await expect(page.getByTestId('statusbar-tracks')).toHaveAttribute('data-revision', '2');
  await expect(gain).toHaveValue('0');
  await page.evaluate(() => { document.body.dataset.refuseGain = 'true'; });
  await setValue('-9');
  await expect(page.locator('.session-notices')).toContainText('Gain change refused');
  await expect(gain).toHaveValue('0');
  await expect(page.getByTestId('statusbar-tracks')).toHaveAttribute('data-revision', '2');
});

test('spectrum uses the shared light canvas palette and exposes its accessible name', async ({ page }) => {
  await installTauriFixture(page, { tracks: [{ ...track, track_id: 'master', name: 'Master', kind: 'master', clips: [], effects: [] }] });
  await page.goto('/');
  await page.getByRole('tab', { name: 'Mixer', exact: true }).click();
  await page.locator('.master-detail-dock > summary').click();
  const canvas = page.getByRole('img', { name: 'Spectrum Analyzer', exact: true });
  await canvas.scrollIntoViewIfNeeded();
  await expect(canvas).toBeVisible();
  const pixel = await canvas.evaluate(node => {
    const canvas = node as HTMLCanvasElement;
    return Array.from(canvas.getContext('2d')!.getImageData(canvas.width - 1, 1, 1, 1).data);
  });
  expect(pixel).toEqual([251,250,248,255]);
  await page.screenshot({ path: '../../artifacts/theme-controls/master-spectrum.png' });
});
