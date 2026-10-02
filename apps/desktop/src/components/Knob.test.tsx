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
it('rejects empty numeric entry and lets double-click reset to the default', async () => {
  await act(async () => { node.querySelector<HTMLButtonElement>('.knob-value')!.click(); });
  const number = node.querySelector<HTMLInputElement>('.knob-value-input')!; number.value = '';
  await act(async () => { number.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
  expect(committed).not.toHaveBeenCalled(); expect(input().value).toBe('-12');
  await act(async () => { input().dispatchEvent(new MouseEvent('dblclick', { bubbles: true })); });
  expect(committed).toHaveBeenCalledExactlyOnceWith(0); expect(input().value).toBe('0');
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
