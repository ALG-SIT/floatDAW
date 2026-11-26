// @vitest-environment jsdom
import React, { act, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import Knob from './Knob';

// @ts-expect-error React's act environment flag is intentionally global in DOM tests.
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
let root: Root, node: HTMLDivElement;
const committed = vi.fn();
function Control() {
  const [value, setValue] = useState(-12);
  return <Knob value={value} min={-60} max={6} step={.5} defaultValue={0} label="Gain" onChange={setValue} onCommit={committed} />;
}
beforeEach(async () => { committed.mockClear(); node = document.createElement('div'); document.body.appendChild(node); root = createRoot(node); await act(async () => root.render(<Control />)); });
afterEach(async () => { await act(async () => root.unmount()); node.remove(); });
const input = () => node.querySelector<HTMLInputElement>('input[type=range]')!;
it('uses Shift for fine keyboard adjustment and commits only on release', async () => {
  await act(async () => { input().dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', shiftKey: true, bubbles: true })); });
  expect(Number(input().value)).toBeCloseTo(-11.95);
  expect(committed).not.toHaveBeenCalled();
  await act(async () => { input().dispatchEvent(new KeyboardEvent('keyup', { key: 'ArrowUp', shiftKey: true, bubbles: true })); });
  expect(committed).toHaveBeenCalledExactlyOnceWith(-11.95);
});
it('restores the gesture start on pointer cancellation without a commit', async () => {
  await act(async () => { input().dispatchEvent(new PointerEvent('pointerdown', { button: 0, clientY: 60, bubbles: true })); });
  await act(async () => { input().dispatchEvent(new PointerEvent('pointermove', { clientY: 40, bubbles: true })); });
  expect(Number(input().value)).toBeGreaterThan(-12);
  await act(async () => { input().dispatchEvent(new PointerEvent('pointercancel', { bubbles: true })); });
  expect(input().value).toBe('-12'); expect(committed).not.toHaveBeenCalled();
});
it('keeps the current dial value when Shift changes during a drag', async () => {
  await act(async () => { input().dispatchEvent(new PointerEvent('pointerdown', { button: 0, clientY: 100, bubbles: true })); });
  await act(async () => { input().dispatchEvent(new PointerEvent('pointermove', { clientY: 80, bubbles: true })); });
  const coarse = Number(input().value);
  await act(async () => { input().dispatchEvent(new PointerEvent('pointermove', { clientY: 80, shiftKey: true, bubbles: true })); });
  expect(Number(input().value)).toBe(coarse);
  await act(async () => { input().dispatchEvent(new PointerEvent('pointermove', { clientY: 70, shiftKey: true, bubbles: true })); });
  const fine = Number(input().value);
  expect(fine - coarse).toBeCloseTo(.4);
  await act(async () => { input().dispatchEvent(new PointerEvent('pointermove', { clientY: 70, bubbles: true })); });
  expect(Number(input().value)).toBe(fine);
  await act(async () => { input().dispatchEvent(new PointerEvent('pointerup', { bubbles: true })); });
  expect(committed).toHaveBeenCalledExactlyOnceWith(fine);
});
it('clamps direct numeric entry and does not double commit on blur', async () => {
  await act(async () => { node.querySelector<HTMLButtonElement>('.knob-value')!.click(); });
  const number = node.querySelector<HTMLInputElement>('.knob-value-input')!;
  number.value = '99';
  await act(async () => { number.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
  expect(committed).toHaveBeenCalledExactlyOnceWith(6); expect(input().value).toBe('6');
});
it('rejects empty numeric entry and lets Option/Alt-click reset to the default', async () => {
  await act(async () => { node.querySelector<HTMLButtonElement>('.knob-value')!.click(); });
  const number = node.querySelector<HTMLInputElement>('.knob-value-input')!; number.value = '';
  await act(async () => { number.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
  expect(committed).not.toHaveBeenCalled(); expect(input().value).toBe('-12');
  await act(async () => { input().dispatchEvent(new PointerEvent('pointerdown', { button: 0, altKey: true, bubbles: true })); });
  expect(committed).toHaveBeenCalledExactlyOnceWith(0); expect(input().value).toBe('0');
});
it('opens the numeric entry on double-click without changing the value', async () => {
  await act(async () => { input().dispatchEvent(new MouseEvent('dblclick', { bubbles: true })); });
  const entry = node.querySelector<HTMLInputElement>('.knob-value-input')!;
  expect(entry).not.toBeNull(); expect(entry.value).toBe('-12');
  expect(committed).not.toHaveBeenCalled(); expect(input().value).toBe('-12');
  entry.value = '-3';
  await act(async () => { entry.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
  expect(committed).toHaveBeenCalledExactlyOnceWith(-3);
});
it('opens the numeric entry with Enter from the focused control', async () => {
  await act(async () => { input().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
  expect(node.querySelector('.knob-value-input')).not.toBeNull();
  expect(committed).not.toHaveBeenCalled();
});

it('selects the current value for replacement and rejects non-decimal text', async () => {
  await act(async () => { node.querySelector<HTMLButtonElement>('.knob-value')!.click(); });
  const entry = node.querySelector<HTMLInputElement>('.knob-value-input')!;
  expect(entry.selectionStart).toBe(0);
  expect(entry.selectionEnd).toBe(entry.value.length);
  entry.value = '0x10';
  await act(async () => { entry.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
  expect(committed).not.toHaveBeenCalled();
  expect(input().value).toBe('-12');
});
it('resets to the default on Alt-click', async () => {
  await act(async () => { input().dispatchEvent(new PointerEvent('pointerdown', { button: 0, altKey: true, clientY: 60, bubbles: true })); });
  expect(committed).toHaveBeenCalledExactlyOnceWith(0);
});
it('places unity gain right of centre with a dB taper and marks it with a tick', async () => {
  const { dbToUnit, unitToDb } = await import('./dbMapping');
  await act(async () => root.render(<Knob value={0} min={-90} max={6} defaultValue={0} label="G" taper={{ toUnit: dbToUnit, fromUnit: unitToDb }} tickValue={0} onChange={() => {}} onCommit={() => {}} />));
  const needle = node.querySelector<HTMLElement>('.knob-face i')!;
  const angle = Number(/rotate\((-?[\d.]+)deg\)/.exec(needle.style.transform)![1]);
  expect(angle).toBeGreaterThan(30); expect(angle).toBeLessThan(90);
  expect(node.querySelector('.knob-tick')).not.toBeNull();
});

it.each([
  { min: 0, max: 1, value: .25, from: '0deg', to: '67.5deg' },
  { min: -1, max: 1, value: -.5, from: '67.5deg', to: '135deg' },
  { min: -1, max: 1, value: .5, from: '135deg', to: '202.5deg' },
])('keeps the value arc from $from to $to when the dial is disabled', async ({ min, max, value, from, to }) => {
  await act(async () => root.render(<Knob min={min} max={max} value={value} defaultValue={0}
    label="Dial" disabled onChange={vi.fn()} onCommit={committed} />));
  const dial = input().parentElement!;
  expect(dial.style.getPropertyValue('--knob-arc-from')).toBe(from);
  expect(dial.style.getPropertyValue('--knob-arc-to')).toBe(to);
  expect(input().disabled).toBe(true);
  await act(async () => { input().dispatchEvent(new MouseEvent('dblclick', { bubbles: true })); });
  expect(node.querySelector('.knob-value-input')).toBeNull();
  expect(committed).not.toHaveBeenCalled();
});

it('hides the readout but still edits in place, and drags a fader horizontally', async () => {
  await act(async () => root.unmount());
  root = createRoot(node);
  const change = vi.fn(), commit = vi.fn();
  await act(async () => root.render(<Knob variant="fader" hideValue value={0} min={-60} max={0} step={.5} defaultValue={0} label="Vol"
    overlay={<span className="probe-overlay" />} onChange={change} onCommit={commit} />));
  expect(node.querySelector('.knob-value')).toBeNull();
  expect(node.querySelector('.knob-control.fader .knob-face .probe-overlay')).not.toBeNull();
  expect(node.querySelector('.knob-thumb')).not.toBeNull();
  await act(async () => { input().dispatchEvent(new PointerEvent('pointerdown', { button: 0, clientX: 100, clientY: 50, bubbles: true })); });
  // Vertical travel does nothing on a fader; leftward travel lowers it.
  await act(async () => { input().dispatchEvent(new PointerEvent('pointermove', { clientX: 100, clientY: 10, bubbles: true })); });
  expect(change).not.toHaveBeenCalled();
  await act(async () => { input().dispatchEvent(new PointerEvent('pointermove', { clientX: 90, clientY: 10, bubbles: true })); });
  expect(change).toHaveBeenLastCalledWith(-15);
  await act(async () => { input().dispatchEvent(new PointerEvent('pointerup', { bubbles: true })); });
  expect(commit).toHaveBeenCalledExactlyOnceWith(-15);
  await act(async () => { input().dispatchEvent(new MouseEvent('dblclick', { bubbles: true })); });
  expect(node.querySelector('.knob-value-input')).not.toBeNull();
});

