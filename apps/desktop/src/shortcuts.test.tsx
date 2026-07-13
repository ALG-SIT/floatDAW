import { describe, expect, it } from "vitest";

// Helper function that mirrors the condition check in App.tsx onKeyDown handler
export function shouldTriggerShortcut(
  targetTagName: string | undefined,
  isContentEditable: boolean,
  isComposing: boolean
): boolean {
  const editing =
    targetTagName === "INPUT" ||
    targetTagName === "TEXTAREA" ||
    targetTagName === "SELECT" ||
    isContentEditable;
  return !(editing || isComposing);
}

describe("global keyboard shortcuts condition logic", () => {
  it("should trigger shortcuts for normal body or div element", () => {
    expect(shouldTriggerShortcut("DIV", false, false)).toBe(true);
    expect(shouldTriggerShortcut("BODY", false, false)).toBe(true);
    expect(shouldTriggerShortcut(undefined, false, false)).toBe(true);
  });

  it("should NOT trigger shortcuts when focused on inputs, textareas, selects or contenteditable", () => {
    expect(shouldTriggerShortcut("INPUT", false, false)).toBe(false);
    expect(shouldTriggerShortcut("TEXTAREA", false, false)).toBe(false);
    expect(shouldTriggerShortcut("SELECT", false, false)).toBe(false);
    expect(shouldTriggerShortcut("DIV", true, false)).toBe(false);
  });

  it("should NOT trigger shortcuts during IME composition", () => {
    expect(shouldTriggerShortcut("DIV", false, true)).toBe(false);
    expect(shouldTriggerShortcut("INPUT", false, true)).toBe(false);
    expect(shouldTriggerShortcut("TEXTAREA", true, true)).toBe(false);
  });
});
