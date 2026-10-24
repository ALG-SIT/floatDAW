#!/usr/bin/env node
/** Physical mouse regression against actual React/Vite UI with test-owned Tauri IPC.
 * No backend, native WKWebView, installed app, dependency install, or user storage.
 * Run from the repository root: node apps/desktop/scripts/track-menu-input.mjs --phase red|green
 * RED loads byte-preserved baseline/TrackHeader.tsx and styles.css through Vite.
 */
import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { chromium, webkit } from 'playwright';
import { createServer } from 'vite';
import react from '@vitejs/plugin-react';
import ts from 'typescript';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../..');
const args = process.argv.slice(2);
const option = (name, fallback) => { const i = args.indexOf(name); return i < 0 ? fallback : args[i + 1]; };
const phase = option('--phase', 'green');
assert(['red', 'green'].includes(phase), '--phase must be red or green');
const sourceRoot = path.resolve(option('--source-root', repo));
const runTag = option('--run-tag', '');
assert(!runTag || /^[a-zA-Z0-9_-]+$/.test(runTag), '--run-tag accepts letters, digits, underscore and dash');
const out = path.resolve(option('--output-dir', path.join(repo, 'tmp/menu-input-fix', phase + (runTag ? `-${runTag}` : ''))));
const zoomTarget = option('--zoom-target', 'body');
assert(['body', 'root', 'nested'].includes(zoomTarget), '--zoom-target must be body, root or nested');
const bodyZoom = Number(option('--body-zoom', '1.25'));
assert(Number.isFinite(bodyZoom) && bodyZoom > 0, '--body-zoom must be positive');
const port = Number(option('--port', '0'));
fs.mkdirSync(out, { recursive: true });
for (const part of ['cases', 'screenshots', 'traces', 'runtime']) fs.mkdirSync(path.join(out, part), { recursive: true });
// Keep Playwright/Vite temporary files inside this run, without changing user settings.
process.env.TMPDIR = path.join(out, 'runtime');
const rerun = `cd ${JSON.stringify(repo)} && node apps/desktop/scripts/track-menu-input.mjs ${args.map(a => JSON.stringify(a)).join(' ')}`;
const results = [];
const engineNames = option('--engines', phase === 'red' ? 'webkit,chromium' : 'chromium,webkit').split(',');
const zoomValues = option('--zooms', phase === 'red' ? '1' : '1,1.25,1.5').split(',').map(Number);
const dprValues = option('--dprs', phase === 'red' ? '1' : '1,1.25,1.5').split(',').map(Number);
const positionNames = option('--positions', phase === 'red' ? 'normal' : 'normal,middle,last-row,window-bottom,scroll').split(',');
const menuActions = ['rename', 'color', 'duplicate', 'delete'];
const gestures = [{ name: 'down-up-0px', move: 0 }, { name: 'move-3px', move: 3 }, { name: 'move-8px', move: 8 }, { name: 'hold-600ms', hold: 600 }];
const controlNames = [...gestures.flatMap(gesture => menuActions.map(action => `gesture-${gesture.name}-${action}`)), 'release-outside-cancels', 'drag-handle-reorder', ...menuActions.map((_, i) => `keyboard-${i}`), 'delete-cancel', ...menuActions.map(name => `multi-select-${name}`), 'dismissal-and-selection', 'busy-disabled-duplicate', 'resize-scroll-maxheight', 'direct-swatch'];
const planned = [];
for (const engine of engineNames) {
  for (const zoom of zoomValues) for (const dpr of dprValues) for (const position of positionNames) {
    for (const name of [...menuActions, ...(phase === 'red' ? ['direct-swatch'] : [])]) planned.push({ engine, zoom, dpr, position, name });
  }
  if (phase === 'green' && zoomTarget !== 'body') for (const zoom of zoomValues) for (const name of ['small-viewport-duplicate', 'small-viewport-color']) planned.push({ engine, zoom, dpr: 1, position: 'normal', name });
  if (phase === 'green') for (const name of controlNames) planned.push({ engine, zoom: 1, dpr: 1, position: name === 'resize-scroll-maxheight' ? 'middle' : 'normal', name });
}
fs.writeFileSync(path.join(out, 'planned-matrix.json'), JSON.stringify({ total: planned.length, cases: planned }, null, 2));
if (args.includes('--list')) { console.log(JSON.stringify({ phase, planned: planned.length, byEngine: Object.fromEntries(engineNames.map(engine => [engine, planned.filter(c => c.engine === engine).length])) })); process.exit(0); }

const sha = file => crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
const baseline = path.join(repo, 'tmp/menu-input-fix/baseline');
const originals = ['src/components/TrackHeader.tsx', 'src/styles.css'];
const loaded = Object.fromEntries(originals.map(relative => {
  const input = phase === 'red' ? path.join(baseline, path.basename(relative)) : path.join(sourceRoot, 'apps/desktop', relative);
  return [relative, { path: input, sha256: fs.existsSync(input) ? sha(input) : null }];
}));
fs.writeFileSync(path.join(out, 'command.json'), JSON.stringify({ command: rerun, phase, sourceRoot, loaded, fixture: 'existing playwright/tauriFixture.ts plus test-owned stateful IPC wrapper', nativeWKWebView: false, actualBackend: false }, null, 2));
const fixturePath = path.join(sourceRoot, 'apps/desktop/playwright/tauriFixture.ts');
const fixtureModule = path.join(out, 'track-menu-fixture.mjs');
fs.writeFileSync(fixtureModule, ts.transpileModule(fs.readFileSync(fixturePath, 'utf8'), { compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 } }).outputText);
const { installTauriFixture } = await import(pathToFileURL(fixtureModule));
const tracks = Array.from({ length: 16 }, (_, i) => ({ track_id: `track-${i}`, name: ['Alpha', 'Beta', 'Gamma'][i] ?? `Track ${i + 1}`, kind: 'audio', gain_db: 0, pan: 0, mute: false, solo: false, effects: [], plugin_health: [], automation: [], clips: [] }));

async function instrument(page) {
  await installTauriFixture(page, { project_path: '/nonexistent/track-menu-input-fixture', tracks });
  await page.addInitScript(() => {
    const probe = window.__trackMenuInput = { events: [], calls: [], revision: 0, names: {}, removed: [], order: null, holdDuplicate: false, releaseDuplicate: null };
    const describe = el => el instanceof Element ? `${el.tagName}.${el.className}[${el.getAttribute('role') ?? ''}] ${(el.textContent ?? '').trim().slice(0, 70)}` : String(el);
    for (const type of ['pointerdown', 'mousedown', 'focusout', 'focusin', 'pointerup', 'mouseup', 'click', 'dragstart', 'dragover', 'drop', 'keydown']) {
      document.addEventListener(type, event => probe.events.push({ type, at: performance.now(), target: describe(event.target), active: describe(document.activeElement), menu: !!document.querySelector('.track-context-menu'), button: event.button, clientX: event.clientX, clientY: event.clientY, key: event.key, defaultPrevented: event.defaultPrevented }), true);
      if (type === 'mousedown') document.addEventListener(type, event => probe.events.push({ type: 'mousedown-bubble', defaultPrevented: event.defaultPrevented, at: performance.now() }));
    }
    new MutationObserver(records => {
      if (records.some(record => [...record.addedNodes, ...record.removedNodes].some(node => node instanceof Element && (node.matches('.track-context-menu, .track-color-palette') || node.querySelector('.track-context-menu, .track-color-palette'))))) {
        probe.events.push({ type: 'menu-mutation', at: performance.now(), menu: !!document.querySelector('.track-context-menu'), palette: !!document.querySelector('.track-color-palette') });
      }
    }).observe(document, { childList: true, subtree: true });
    const wrap = ipc => {
    if (!ipc || ipc.__trackMenuInputWrapped) return ipc;
    const original = ipc.invoke;
    ipc.invoke = async (command, args = {}) => {
      if (['apply_batch', 'confirm_destructive', 'duplicate_tracks'].includes(command)) probe.calls.push({ command, args: structuredClone(args) });
      if (command === 'query_state') {
        const state = await original(command, args);
        const projected = state.tracks.filter(t => !probe.removed.includes(t.track_id)).map(t => ({ ...t, name: probe.names[t.track_id] ?? t.name }));
        if (probe.order) projected.sort((a, b) => probe.order.indexOf(a.track_id) - probe.order.indexOf(b.track_id));
        return { ...state, revision: probe.revision, tracks: projected };
      }
      if (command === 'duplicate_tracks') {
        if (probe.holdDuplicate) await new Promise(resolve => { probe.releaseDuplicate = resolve; });
        return { revision: ++probe.revision };
      }
      if (command === 'confirm_destructive') {
        // A disposable browser dialog models native confirmation at the IPC boundary.
        // This demonstrates invoke/cancel flow, not the real native confirmation UI.
        if (!window.confirm('Fixture: confirm track deletion?')) return null;
        for (const c of args.batch.commands) if (c.kind === 'delete_track') probe.removed.push(c.payload.track);
        return { revision: ++probe.revision };
      }
      if (command === 'apply_batch') {
        for (const c of args.batch.commands) {
          if (c.kind === 'rename_track') probe.names[c.payload.track] = c.payload.name;
          if (c.kind === 'reorder_track') {
            const order = [...(probe.order ?? (await original('query_state')).tracks.map(t => t.track_id))];
            const from = order.indexOf(c.payload.track); if (from < 0) throw new Error('fixture reorder source missing');
            const [id] = order.splice(from, 1); order.splice(c.payload.to_index, 0, id); probe.order = order;
          }
        }
        return { revision: ++probe.revision };
      }
      return original(command, args);
    };
    ipc.__trackMenuInputWrapped = true;
    return ipc;
    };
    let ipc = wrap(window.__TAURI_INTERNALS__);
    Object.defineProperty(window, '__TAURI_INTERNALS__', { configurable: true, get: () => ipc, set: value => { ipc = wrap(value); } });
  });
}

async function check(page, predicate, label) {
  // Assertions retry observations only. Actions never run in a retry callback.
  for (let attempt = 0; attempt < 30; attempt++) { if (await predicate()) return; await page.waitForTimeout(30); }
  throw new Error(label);
}
async function physical(page, locator, row, label, options = {}) {
  await locator.waitFor({ state: 'visible', timeout: 3000 });
  const hit = await locator.evaluate(el => {
    const r = el.getBoundingClientRect(), x = r.x + r.width / 2, y = r.y + r.height / 2;
    const found = document.elementFromPoint(x, y);
    return { x, y, rect: { x: r.x, y: r.y, width: r.width, height: r.height, bottom: r.bottom }, hit: found?.outerHTML, containsHit: !!found && el.contains(found), inViewport: x >= 0 && y >= 0 && x < innerWidth && y < innerHeight };
  });
  row.hits.push({ label, ...hit });
  assert(hit.containsHit && hit.inViewport, `${label}: center must hit actual target`);
  await page.mouse.move(hit.x, hit.y);
  await page.mouse.down({ button: options.button ?? 'left' });
  if (options.move) await page.mouse.move(hit.x + options.move, hit.y, { steps: 3 });
  if (options.releaseOutside) await page.mouse.move(hit.x + 350, hit.y + 180, { steps: 10 });
  if (options.hold) await page.waitForTimeout(options.hold);
  const release = { x: hit.x + (options.releaseOutside ? 350 : options.move ?? 0), y: hit.y + (options.releaseOutside ? 180 : 0) };
  row.hits.push(await page.evaluate(({ label, x, y }) => ({ label: `${label}-release`, x, y, hit: document.elementFromPoint(x, y)?.outerHTML, active: document.activeElement?.outerHTML, menu: !!document.querySelector('.track-context-menu'), palette: !!document.querySelector('.track-color-palette') }), { label, ...release }));
  await page.mouse.up({ button: options.button ?? 'left' });
  await page.waitForTimeout(50);
}
async function setup(page, config, row) {
  await page.goto(server.resolvedUrls.local[0]);
  await page.locator('.track-header').nth(15).waitFor();
  await page.evaluate(({ zoom, target, bodyZoom }) => {
    document.documentElement.style.zoom = String(target === 'body' ? 1 : zoom);
    document.body.style.zoom = String(target === 'body' ? zoom : target === 'nested' ? bodyZoom : 1);
  }, { zoom: config.zoom, target: zoomTarget, bodyZoom });
  await page.waitForTimeout(100);
  if (config.position === 'window-bottom') {
    const toggle = page.locator('.dock-toggle');
    if (await toggle.getAttribute('aria-expanded') === 'true') await physical(page, toggle, row, 'close-dock');
  }
  const index = { normal: 0, middle: 6, 'last-row': 15, 'window-bottom': 11, scroll: 10 }[config.position];
  const header = page.locator('.track-header').nth(index);
  const viewport = page.locator('.timeline-viewport');
  if (config.position !== 'normal') {
    for (let attempt = 0; attempt < 8; attempt++) {
      const v = await viewport.boundingBox(), h = await header.locator('.track-menu').boundingBox();
      const desired = config.position === 'middle' ? v.y + v.height / 2 : Math.min(v.y + v.height, 1000) - (config.position === 'window-bottom' ? 15 : 36);
      const delta = h.y + h.height / 2 - desired;
      if (Math.abs(delta) < 3) break;
      await page.mouse.move(v.x + v.width * 0.6, Math.min(v.y + v.height - 20, v.y + 70));
      await page.mouse.wheel(0, delta);
      await page.waitForTimeout(80);
    }
  }
  row.track = tracks[index].track_id;
  if (config.position === 'window-bottom') {
    const rect = await header.locator('.track-menu').boundingBox();
    row.windowBottomTriggerCenterY = rect.y + rect.height / 2;
    assert(row.windowBottomTriggerCenterY > 900 && row.windowBottomTriggerCenterY < 1000, 'window-bottom trigger must lie in final 100 client pixels');
  }
  row.geometry = await viewport.evaluate(el => ({ rootZoom: getComputedStyle(document.documentElement).zoom, cssZoom: getComputedStyle(document.body).zoom, dpr: devicePixelRatio, scrollTop: el.scrollTop, scrollHeight: el.scrollHeight, clientHeight: el.clientHeight, rect: el.getBoundingClientRect().toJSON(), viewport: { width: innerWidth, height: innerHeight } }));
  assert(Math.abs(row.geometry.dpr - config.dpr) < 0.02, 'requested emulated DPR applied');
  assert.equal(Number(row.geometry.cssZoom), zoomTarget === 'body' ? config.zoom : zoomTarget === 'nested' ? bodyZoom : 1, 'requested body CSS zoom applied');
  assert.equal(Number(row.geometry.rootZoom), zoomTarget === 'body' ? 1 : config.zoom, 'requested root CSS zoom applied');
  if (config.position !== 'normal') assert(row.geometry.scrollTop > 0, 'non-normal position must use timeline scrolling');
  return header;
}
async function openMenu(page, header, row) {
  await physical(page, header.locator('.track-menu'), row, 'trigger');
  await page.locator('.track-context-menu').waitFor({ timeout: 1500 });
  await check(page, () => page.locator('.track-context-menu [role=menuitem]').first().evaluate(el => el === document.activeElement), 'Rename initially focused');
  row.menu = await page.locator('.track-context-menu').evaluate(el => ({ rect: el.getBoundingClientRect().toJSON(), parent: el.parentElement.tagName, position: getComputedStyle(el).position, overflowY: getComputedStyle(el).overflowY, viewport: { width: innerWidth, height: innerHeight } }));
  if (phase === 'green') {
    assert.equal(row.menu.parent, 'BODY', 'track menu escapes clipping through body portal');
    assert.equal(row.menu.position, 'fixed');
    assert(row.menu.rect.x >= 7 && row.menu.rect.y >= 7 && row.menu.rect.right <= row.menu.viewport.width - 7 && row.menu.rect.bottom <= row.menu.viewport.height - 7, 'menu client rectangle clamped to viewport');
  }
}
async function action(page, header, row, item, keyboard = false, cancel = false) {
  await openMenu(page, header, row);
  if (keyboard) {
    await page.keyboard.press('End');
    assert(await page.locator('.track-context-menu [role=menuitem]').last().evaluate(el => el === document.activeElement));
    await page.keyboard.press('Home');
    await page.keyboard.press('ArrowUp');
    await page.keyboard.press('ArrowDown');
    for (let i = 0; i < item; i++) await page.keyboard.press('ArrowDown');
  }
  const dialog = item === 3 ? page.waitForEvent('dialog', { timeout: 1800 }).then(async d => { row.dialog = { type: d.type(), message: d.message(), cancelled: cancel }; if (cancel) await d.dismiss(); else await d.accept(); }).catch(error => ({ error })) : null;
  if (keyboard) await page.keyboard.press('Enter');
  else await physical(page, page.locator('.track-context-menu [role=menuitem]').nth(item), row, `action-${item}`, row.gesture ?? { hold: 30 });
  if (item === 0) {
    const input = header.locator('input[aria-label="Track name"]');
    await input.waitFor({ timeout: 1500 });
    row.renameSelection = await input.evaluate(el => ({ start: el.selectionStart, end: el.selectionEnd, value: el.value, active: el === document.activeElement }));
    assert(row.renameSelection.active, 'rename input focused');
    const selectionBounds = await input.boundingBox();
    await page.mouse.move(selectionBounds.x + 2, selectionBounds.y + selectionBounds.height / 2);
    await page.mouse.down(); await page.mouse.move(selectionBounds.x + selectionBounds.width - 2, selectionBounds.y + selectionBounds.height / 2, { steps: 8 }); await page.mouse.up();
    row.renamePointerSelection = await input.evaluate(el => ({ start: el.selectionStart, end: el.selectionEnd, value: el.value, selected: el.value.slice(el.selectionStart, el.selectionEnd), active: el === document.activeElement }));
    assert(row.renamePointerSelection.active && row.renamePointerSelection.end > row.renamePointerSelection.start, 'rename text remains selectable by physical pointer drag');
    await page.keyboard.press('Meta+A'); await page.keyboard.type('Committed menu rename'); await page.keyboard.press('Enter');
    await check(page, async () => await header.locator('strong').textContent() === 'Committed menu rename', 'rename is committed and reprojected from fixture snapshot');
    const calls = await page.evaluate(() => window.__trackMenuInput.calls);
    assert.equal(calls.length, 1); assert.equal(calls[0].command, 'apply_batch');
    assert.deepEqual(calls[0].args.batch.commands, [{ kind: 'rename_track', payload: { track: row.track, name: 'Committed menu rename' } }]);
  } else if (item === 1) {
    await page.locator('.track-color-palette').waitFor({ timeout: 1500 });
    const swatch = page.locator('.track-color-palette button').nth(3);
    row.palette = await page.locator('.track-color-palette').evaluate(el => ({ parent: el.parentElement.tagName, rect: el.getBoundingClientRect().toJSON(), position: getComputedStyle(el).position, viewport: { width: innerWidth, height: innerHeight } }));
    if (phase === 'green') {
      assert.equal(row.palette.parent, 'BODY'); assert.equal(row.palette.position, 'fixed');
      assert(row.palette.rect.x >= 7 && row.palette.rect.y >= 7 && row.palette.rect.right <= row.palette.viewport.width - 7 && row.palette.rect.bottom <= row.palette.viewport.height - 7, 'palette clamped to viewport and directly reachable');
    }
    await physical(page, swatch, row, 'actual-color-swatch');
    await check(page, () => page.evaluate(id => JSON.parse(localStorage.getItem('float_track_colors') ?? '{}')[id] === '#8d9fba', row.track), 'actual color swatch must write localStorage');
    assert.equal((await page.evaluate(() => window.__trackMenuInput.calls)).length, 0);
  } else if (item === 2) {
    await check(page, () => page.evaluate(() => window.__trackMenuInput.calls.length === 1), 'duplicate invoked exactly once');
    assert.deepEqual(await page.evaluate(() => window.__trackMenuInput.calls), [{ command: 'duplicate_tracks', args: { trackIds: row.targets ?? [row.track], baseRevision: 0 } }]);
  } else {
    const confirmed = await dialog; if (confirmed?.error) throw confirmed.error;
    const calls = await page.evaluate(() => window.__trackMenuInput.calls);
    assert.equal(calls.length, 1); assert.equal(calls[0].command, 'confirm_destructive'); assert.equal(calls[0].args.baseRevision, 0);
    assert.deepEqual(calls[0].args.batch.commands, [{ kind: 'delete_track', payload: { track: row.track } }]);
    await check(page, () => page.locator('.track-header').count().then(n => n === (cancel ? 16 : 15)), 'delete confirmation result must project into actual React UI');
  }
}

let server;
let infrastructure = null;
async function runCase(browser, config, name, body) {
  const row = { id: `${config.engine}-z${config.zoom}-dpr${config.dpr}-${config.position}-${name}`, ...config, name, hits: [], status: 'failed' };
  const context = await browser.newContext({ viewport: { width: 1440, height: 1000 }, deviceScaleFactor: config.dpr });
  const page = await context.newPage();
  await context.tracing.start({ screenshots: true, snapshots: true, sources: true });
  try { await instrument(page); const header = await setup(page, config, row); await body(page, header, row); row.status = 'passed'; }
  catch (error) { row.error = String(error.stack ?? error); }
  finally {
    row.observed = await page.evaluate(() => ({ calls: window.__trackMenuInput?.calls, events: window.__trackMenuInput?.events, colors: localStorage.getItem('float_track_colors'), selected: [...document.querySelectorAll('.track-header.selected')].map(el => el.getAttribute('aria-label')), active: document.querySelector('.track-header[aria-current=true]')?.getAttribute('aria-label') })).catch(error => ({ error: String(error) }));
    await page.screenshot({ path: path.join(out, 'screenshots', `${row.id}.png`) }).catch(() => {});
    await context.tracing.stop({ path: path.join(out, 'traces', `${row.id}.zip`) });
    await context.close(); results.push(row);
    fs.writeFileSync(path.join(out, 'cases', `${row.id}.json`), JSON.stringify(row, null, 2));
    console.log(`${row.status}: ${row.id}${row.error ? ` ${row.error.split('\n')[0]}` : ''}`);
  }
}
try {
  if (phase === 'red') for (const value of Object.values(loaded)) assert(value.sha256, `Missing baseline: ${value.path}`);
  server = await createServer({ configFile: false, root: path.join(sourceRoot, 'apps/desktop'), cacheDir: path.join(out, 'vite-cache'), plugins: [{ name: 'track-menu-frozen-baseline', enforce: 'pre', load(id) { if (phase !== 'red') return; const relative = path.relative(path.join(sourceRoot, 'apps/desktop'), id.split('?')[0]); if (originals.includes(relative)) return fs.readFileSync(loaded[relative].path, 'utf8'); } }, react()], define: { __FLOAT_TEST_HOOKS__: 'false' }, server: { host: '127.0.0.1', port, strictPort: true, watch: { ignored: ['**/src-tauri/target/**'] } } });
  await server.listen();
  fs.writeFileSync(path.join(out, 'server.json'), JSON.stringify({ pid: process.pid, url: server.resolvedUrls.local[0], root: server.config.root }));
  for (const engine of engineNames) {
    const type = { chromium, webkit }[engine]; assert(type, `Unknown engine ${engine}`);
    const browser = await type.launch({ headless: true, ...(engine === 'webkit' ? { executablePath: option('--webkit-executable', path.join(repo, 'tmp/menu-input-repro/browsers/webkit-2248/pw_run.sh')) } : { args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'] }) });
    try {
      const zooms = zoomValues, dprs = dprValues, positions = positionNames;
      for (const zoom of zooms) for (const dpr of dprs) for (const position of positions) {
        const config = { engine, zoom, dpr, position };
        for (let item = 0; item < 4; item++) await runCase(browser, config, ['rename', 'color', 'duplicate', 'delete'][item], (p, h, r) => action(p, h, r, item));
        if (phase === 'red') await runCase(browser, config, 'direct-swatch', async (p, h, r) => { await h.locator('.track-color-chip').focus(); await p.keyboard.press('Enter'); await physical(p, p.locator('.track-color-palette button').nth(3), r, 'actual-color-swatch'); await check(p, () => p.evaluate(id => JSON.parse(localStorage.getItem('float_track_colors') ?? '{}')[id] === '#8d9fba', r.track), 'direct actual swatch writes'); });
      }
      if (phase === 'green' && zoomTarget !== 'body') for (const zoom of zoomValues) {
        const config = { engine, zoom, dpr: 1, position: 'normal' };
        await runCase(browser, config, 'small-viewport-duplicate', async (p, h, r) => {
          await openMenu(p, h, r);
          await p.setViewportSize({ width: 800, height: 150 }); await p.waitForTimeout(100);
          const menu = p.locator('.track-context-menu');
          r.compact = await menu.evaluate(el => ({ rect: el.getBoundingClientRect().toJSON(), scrollHeight: el.scrollHeight, clientHeight: el.clientHeight }));
          assert(r.compact.rect.y >= 7 && r.compact.rect.right <= 793 && r.compact.rect.bottom <= 143, 'zoomed small viewport menu clamped');
          const bounds = await menu.boundingBox(); await p.mouse.move(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2); await p.mouse.wheel(0, 500); await p.waitForTimeout(100);
          await physical(p, menu.locator('[role=menuitem]').nth(2), r, 'small-viewport-duplicate');
          assert.deepEqual(await p.evaluate(() => window.__trackMenuInput.calls), [{ command: 'duplicate_tracks', args: { trackIds: [r.track], baseRevision: 0 } }]);
        });
        await runCase(browser, config, 'small-viewport-color', async (p, h, r) => {
          await openMenu(p, h, r);
          await physical(p, p.locator('.track-context-menu [role=menuitem]').nth(1), r, 'color');
          await p.locator('.track-color-palette').waitFor();
          await p.setViewportSize({ width: 800, height: 150 }); await p.waitForTimeout(100);
          r.compact = await p.locator('.track-color-palette').evaluate(el => ({ rect: el.getBoundingClientRect().toJSON() }));
          assert(r.compact.rect.x >= 7 && r.compact.rect.y >= 7 && r.compact.rect.right <= 793 && r.compact.rect.bottom <= 143, 'zoomed small viewport palette clamped');
          await physical(p, p.locator('.track-color-palette button').nth(3), r, 'actual-color-swatch');
          await check(p, () => p.evaluate(id => JSON.parse(localStorage.getItem('float_track_colors') ?? '{}')[id] === '#8d9fba', r.track), 'small viewport actual swatch writes');
          assert.equal((await p.evaluate(() => window.__trackMenuInput.calls)).length, 0);
        });
      }
      if (phase === 'green') {
        const config = { engine, zoom: 1, dpr: 1, position: 'normal' };
        for (const gesture of gestures) for (let item = 0; item < 4; item++) await runCase(browser, config, `gesture-${gesture.name}-${menuActions[item]}`, async (p, h, r) => { r.gesture = gesture; await action(p, h, r, item); });
        await runCase(browser, config, 'release-outside-cancels', async (p, h, r) => {
          await openMenu(p, h, r); await physical(p, p.locator('.track-context-menu [role=menuitem]').nth(2), r, 'duplicate-press-release-outside', { releaseOutside: true });
          assert.deepEqual(await p.evaluate(() => window.__trackMenuInput.calls), [], 'releasing outside cancels action');
        });
        await runCase(browser, config, 'drag-handle-reorder', async (p, h, r) => {
          const source = await h.locator('.track-reorder-handle').boundingBox();
          const target = await p.locator('.track-header').nth(1).boundingBox();
          r.drag = { source, target };
          await p.mouse.move(source.x + source.width / 2, source.y + source.height / 2); await p.mouse.down();
          await p.mouse.move(source.x + source.width / 2 + 8, source.y + source.height / 2 + 8, { steps: 4 });
          await p.waitForTimeout(80);
          await p.mouse.move(target.x + target.width / 2, target.y + target.height / 2, { steps: 12 });
          await p.mouse.move(target.x + target.width / 2, target.y + target.height / 2 + 1); await p.mouse.up();
          await check(p, () => p.evaluate(() => window.__trackMenuInput.calls.length === 1), 'physical drag handle sends reorder once');
          const calls = await p.evaluate(() => window.__trackMenuInput.calls); assert.equal(calls[0].command, 'apply_batch');
          assert.deepEqual(calls[0].args.batch.commands, [{ kind: 'reorder_track', payload: { track: 'track-0', to_index: 1 } }]);
          await check(p, async () => await p.locator('.track-header').first().locator('strong').textContent() === 'Beta', 'reorder reprojects fixture snapshot');
        });
        for (let item = 0; item < 4; item++) await runCase(browser, config, `keyboard-${item}`, (p, h, r) => action(p, h, r, item, true));
        await runCase(browser, config, 'delete-cancel', (p, h, r) => action(p, h, r, 3, false, true));
        for (let item = 0; item < 4; item++) await runCase(browser, config, `multi-select-${menuActions[item]}`, async (p, h, r) => {
          await physical(p, h.locator('strong'), r, 'select-first'); await p.keyboard.down('Meta'); await physical(p, p.locator('.track-header').nth(1).locator('strong'), r, 'select-second'); await p.keyboard.up('Meta');
          r.targets = ['track-0', 'track-1']; assert.equal(await p.locator('.track-header.selected').count(), 2);
          const active = await p.locator('.track-header[aria-current=true]').getAttribute('aria-label');
          await action(p, h, r, item);
          assert.equal(await p.locator('.track-header.selected').count(), item === 3 ? 1 : 2);
          assert.equal(await p.locator('.track-header[aria-current=true]').getAttribute('aria-label'), active);
        });
        await runCase(browser, config, 'dismissal-and-selection', async (p, h, r) => {
          await physical(p, h.locator('strong'), r, 'select');
          const initial = await h.getAttribute('aria-current');
          await openMenu(p, h, r); await p.keyboard.press('Escape'); assert.equal(await p.locator('.track-context-menu').count(), 0); assert(await h.locator('.track-menu').evaluate(el => el === document.activeElement));
          await openMenu(p, h, r); await p.keyboard.press('End'); await p.keyboard.press('Tab'); await check(p, () => p.locator('.track-context-menu').count().then(n => n === 0), 'Tab dismisses on outside focus');
          await openMenu(p, h, r); await p.keyboard.press('Home'); await p.keyboard.press('Shift+Tab'); await check(p, () => p.locator('.track-context-menu').count().then(n => n === 0), 'Shift+Tab dismisses and preserves native backwards focus');
          assert(await p.locator('.track-context-menu').count() === 0);
          await openMenu(p, h, r); await p.locator('.track-header').nth(1).focus(); await check(p, () => p.locator('.track-context-menu').count().then(n => n === 0), 'keyboard/programmatic outside focus dismisses');
          await openMenu(p, h, r); await physical(p, p.locator('.timeline-viewport'), r, 'outside-pointer'); assert.equal(await p.locator('.track-context-menu').count(), 0);
          assert.equal(initial, 'true'); assert.equal(await h.getAttribute('draggable'), 'false'); assert.equal(await h.locator('.track-reorder-handle').getAttribute('draggable'), 'true'); assert.equal((await p.evaluate(() => window.__trackMenuInput.calls)).length, 0);
        });
        await runCase(browser, config, 'direct-swatch', async (p, h, r) => {
          const chip = h.locator('.track-color-chip');
          await chip.focus(); await p.keyboard.press('Enter');
          await p.keyboard.press('Tab'); assert(await p.locator('.track-color-palette button').first().evaluate(el => el === document.activeElement), 'Tab from chip reaches first portaled swatch');
          await p.keyboard.press('Shift+Tab'); assert(await chip.evaluate(el => el === document.activeElement)); assert.equal(await p.locator('.track-color-palette').count(), 1, 'backwards focus to chip preserves palette');
          await p.keyboard.press('Tab'); for (let i = 0; i < 7; i++) await p.keyboard.press('Tab');
          assert(await p.locator('.track-color-palette button').last().evaluate(el => el === document.activeElement));
          await p.keyboard.press('Tab'); await check(p, () => p.locator('.track-color-palette').count().then(n => n === 0), 'Tab from last swatch dismisses palette');
          await chip.focus(); await p.keyboard.press('Enter');
          await physical(p, p.locator('.track-color-palette button').nth(3), r, 'actual-color-swatch');
          await check(p, () => p.evaluate(id => JSON.parse(localStorage.getItem('float_track_colors') ?? '{}')[id] === '#8d9fba', r.track), 'direct keyboard-opened palette actual swatch writes');
          await chip.focus(); await p.keyboard.press('Enter'); await p.keyboard.press('Escape'); assert.equal(await p.locator('.track-color-palette').count(), 0); assert(await chip.evaluate(el => el === document.activeElement));
          await p.keyboard.press('Enter'); await p.locator('.track-header').nth(1).focus(); await check(p, () => p.locator('.track-color-palette').count().then(n => n === 0), 'palette outside focus dismisses');
          await chip.focus(); await p.keyboard.press('Enter'); await physical(p, p.locator('.timeline-viewport'), r, 'palette-outside-pointer'); assert.equal(await p.locator('.track-color-palette').count(), 0);
        });
        await runCase(browser, { ...config, position: 'middle' }, 'resize-scroll-maxheight', async (p, h, r) => {
          await openMenu(p, h, r);
          await p.setViewportSize({ width: 1100, height: 740 }); await p.waitForTimeout(100);
          const viewport = await p.locator('.timeline-viewport').boundingBox();
          await p.mouse.move(viewport.x + viewport.width * 0.7, viewport.y + Math.min(70, viewport.height / 2));
          await p.mouse.wheel(0, 30); await p.waitForTimeout(100);
          r.afterScroll = await p.locator('.track-context-menu').evaluate(el => ({ rect: el.getBoundingClientRect().toJSON(), scrollHeight: el.scrollHeight, clientHeight: el.clientHeight }));
          await p.setViewportSize({ width: 1100, height: 100 }); await p.waitForTimeout(100);
          const menu = p.locator('.track-context-menu');
          r.compact = await menu.evaluate(el => ({ rect: el.getBoundingClientRect().toJSON(), scrollHeight: el.scrollHeight, clientHeight: el.clientHeight, overflowY: getComputedStyle(el).overflowY, maxHeight: getComputedStyle(el).maxHeight }));
          assert(r.compact.rect.y >= 7 && r.compact.rect.bottom <= 93 && r.compact.rect.height <= 85, 'resize max-height clamps to small viewport');
          assert.equal(r.compact.overflowY, 'auto'); assert(r.compact.scrollHeight > r.compact.clientHeight, 'small viewport menu scrolls');
          const bounds = await menu.boundingBox(); await p.mouse.move(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2); await p.mouse.wheel(0, 500); await p.waitForTimeout(100);
          await physical(p, menu.locator('[role=menuitem]').nth(2), r, 'resized-scrolled-duplicate');
          await check(p, () => p.evaluate(() => window.__trackMenuInput.calls.length === 1), 'resized menu action invoked');
          assert.deepEqual(await p.evaluate(() => window.__trackMenuInput.calls), [{ command: 'duplicate_tracks', args: { trackIds: [r.track], baseRevision: 0 } }]);
        });
        await runCase(browser, config, 'busy-disabled-duplicate', async (p, h, r) => {
          await p.evaluate(() => { window.__trackMenuInput.holdDuplicate = true; }); await action(p, h, r, 2);
          await openMenu(p, h, r); const duplicate = p.locator('.track-context-menu [role=menuitem]').nth(2); assert(await duplicate.isDisabled());
          await physical(p, duplicate, r, 'disabled-duplicate'); assert.equal((await p.evaluate(() => window.__trackMenuInput.calls)).length, 1);
          await p.keyboard.press('Home'); await p.keyboard.press('ArrowDown'); await p.keyboard.press('ArrowDown'); assert(await p.locator('.track-context-menu [role=menuitem]').last().evaluate(el => el === document.activeElement), 'ArrowDown skips disabled duplicate');
          await p.keyboard.press('Escape'); await p.evaluate(() => window.__trackMenuInput.releaseDuplicate());
        });
      }
    } finally { await browser.close(); }
  }
} catch (error) {
  infrastructure = String(error.stack ?? error);
  fs.writeFileSync(path.join(out, 'HOST_RERUN_NEEDED'), `${infrastructure}\n\nRun unchanged on the ordinary host/SSH; do not alter or bypass the sandbox:\n${rerun}\n`);
  console.error(infrastructure);
} finally {
  if (server) await server.close();
  const counts = results.reduce((m, row) => { m[row.status] = (m[row.status] ?? 0) + 1; return m; }, {});
  const exit = infrastructure ? 2 : results.some(row => row.status !== 'passed') ? 1 : 0;
  fs.writeFileSync(path.join(out, 'results.json'), JSON.stringify({ phase, counts, total: results.length, infrastructure, cases: results }, null, 2));
  fs.writeFileSync(path.join(out, 'exit.txt'), `${exit}\n`);
  console.log(JSON.stringify({ phase, counts, total: results.length, exit }));
  process.exitCode = exit;
}
