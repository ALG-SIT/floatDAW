// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, Root } from "react-dom/client";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import EffectParamSlider from "./EffectParamSlider";

// Configure React 19 act environment
// @ts-expect-error IS_REACT_ACT_ENVIRONMENT is standard for React 18/19
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

function setNativeInputValue(element: HTMLInputElement, value: string) {
  const valueSetter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
  valueSetter?.call(element, value);
  element.dispatchEvent(new Event("input", { bubbles: true }));
  element.dispatchEvent(new Event("change", { bubbles: true }));
}

describe("EffectParamSlider", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
  });

  it("commits value on pointerUp and retains value on success", async () => {
    const onCommit = vi.fn().mockResolvedValue(true);
    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Frequency"
          paramId="freq"
          minimum={20}
          maximum={20000}
          step={1}
          value={1000}
          onCommit={onCommit}
        />
      );
    });

    const input = container.querySelector("input[type='range']") as HTMLInputElement;
    expect(input.value).toBe("1000");

    await act(async () => {
      setNativeInputValue(input, "5000");
      input.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
    });

    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit).toHaveBeenCalledWith("freq", 5000);
    expect(input.value).toBe("5000");
    expect(input.disabled).toBe(false);

    // Re-operating with the newly committed value is suppressed
    await act(async () => {
      input.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
    });
    expect(onCommit).toHaveBeenCalledTimes(1);
  });

  it("reverts local display value when onCommit returns false (command rejected)", async () => {
    // Engine rejects the batch / permission denied
    const onCommit = vi.fn().mockResolvedValue(false);
    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Frequency"
          paramId="freq"
          minimum={20}
          maximum={20000}
          step={1}
          value={1000}
          onCommit={onCommit}
        />
      );
    });

    const input = container.querySelector("input[type='range']") as HTMLInputElement;
    expect(input.value).toBe("1000");

    await act(async () => {
      setNativeInputValue(input, "8000");
      input.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
    });

    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit).toHaveBeenCalledWith("freq", 8000);
    // Value should be rolled back to last committed value (1000)
    expect(input.value).toBe("1000");
    expect(input.disabled).toBe(false);
  });

  it("reverts local display value when onCommit throws synchronously or rejects", async () => {
    const onCommitSyncThrow = vi.fn().mockImplementation(() => {
      throw new Error("sync error");
    });

    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Frequency"
          paramId="freq"
          minimum={20}
          maximum={20000}
          step={1}
          value={1000}
          onCommit={onCommitSyncThrow}
        />
      );
    });

    const input = container.querySelector("input[type='range']") as HTMLInputElement;
    await act(async () => {
      setNativeInputValue(input, "4000");
      input.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
    });

    expect(onCommitSyncThrow).toHaveBeenCalledTimes(1);
    expect(input.value).toBe("1000");
    expect(input.disabled).toBe(false);

    // Also test async rejection
    const onCommitAsyncReject = vi.fn().mockRejectedValue(new Error("network failure"));
    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Frequency"
          paramId="freq"
          minimum={20}
          maximum={20000}
          step={1}
          value={1000}
          onCommit={onCommitAsyncReject}
        />
      );
    });

    await act(async () => {
      setNativeInputValue(input, "9000");
      input.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
    });

    expect(onCommitAsyncReject).toHaveBeenCalledTimes(1);
    expect(input.value).toBe("1000");
    expect(input.disabled).toBe(false);
  });

  it("disables input during in-flight commit and prevents duplicate commits", async () => {
    let resolveCommit!: (val: boolean) => void;
    const pendingCommit = new Promise<boolean>((resolve) => {
      resolveCommit = resolve;
    });
    const onCommit = vi.fn().mockReturnValue(pendingCommit);

    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Frequency"
          paramId="freq"
          minimum={20}
          maximum={20000}
          step={1}
          value={1000}
          onCommit={onCommit}
        />
      );
    });

    const input = container.querySelector("input[type='range']") as HTMLInputElement;

    // Start commit
    await act(async () => {
      setNativeInputValue(input, "3000");
      input.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
    });

    // In flight: should be disabled
    expect(input.disabled).toBe(true);
    expect(onCommit).toHaveBeenCalledTimes(1);

    // Further user actions while in flight should be ignored
    await act(async () => {
      input.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
      input.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowRight", bubbles: true }));
    });
    expect(onCommit).toHaveBeenCalledTimes(1);

    // Resolve commit
    await act(async () => {
      resolveCommit(true);
    });

    expect(input.disabled).toBe(false);
    expect(input.value).toBe("3000");
  });

  it("does NOT commit on pointerUp if value is unchanged (same value re-operation)", async () => {
    const onCommit = vi.fn().mockResolvedValue(true);
    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Frequency"
          paramId="freq"
          minimum={20}
          maximum={20000}
          step={1}
          value={1000}
          onCommit={onCommit}
        />
      );
    });

    const input = container.querySelector("input[type='range']") as HTMLInputElement;

    await act(async () => {
      input.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
    });

    expect(onCommit).not.toHaveBeenCalled();
  });

  it("does NOT commit on pointerCancel and rolls back local display value", async () => {
    const onCommit = vi.fn().mockResolvedValue(true);
    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Frequency"
          paramId="freq"
          minimum={20}
          maximum={20000}
          step={1}
          value={1000}
          onCommit={onCommit}
        />
      );
    });

    const input = container.querySelector("input[type='range']") as HTMLInputElement;

    // Drag to 3000
    await act(async () => {
      setNativeInputValue(input, "3000");
    });
    expect(input.value).toBe("3000");

    // Pointer cancel
    await act(async () => {
      input.dispatchEvent(new PointerEvent("pointercancel", { bubbles: true }));
    });

    expect(onCommit).not.toHaveBeenCalled();
    expect(input.value).toBe("1000");
  });

  it("commits value on keyUp for Arrow, Page, Home, and End keys", async () => {
    const onCommit = vi.fn().mockResolvedValue(true);
    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Gain"
          paramId="gain"
          minimum={-24}
          maximum={24}
          step={0.5}
          value={0}
          onCommit={onCommit}
        />
      );
    });

    const input = container.querySelector("input[type='range']") as HTMLInputElement;

    // ArrowRight
    await act(async () => {
      setNativeInputValue(input, "0.5");
      input.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowRight", bubbles: true }));
    });
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit).toHaveBeenLastCalledWith("gain", 0.5);

    // PageUp
    await act(async () => {
      setNativeInputValue(input, "5");
      input.dispatchEvent(new KeyboardEvent("keyup", { key: "PageUp", bubbles: true }));
    });
    expect(onCommit).toHaveBeenCalledTimes(2);
    expect(onCommit).toHaveBeenLastCalledWith("gain", 5);

    // Home
    await act(async () => {
      setNativeInputValue(input, "-24");
      input.dispatchEvent(new KeyboardEvent("keyup", { key: "Home", bubbles: true }));
    });
    expect(onCommit).toHaveBeenCalledTimes(3);
    expect(onCommit).toHaveBeenLastCalledWith("gain", -24);

    // End
    await act(async () => {
      setNativeInputValue(input, "24");
      input.dispatchEvent(new KeyboardEvent("keyup", { key: "End", bubbles: true }));
    });
    expect(onCommit).toHaveBeenCalledTimes(4);
    expect(onCommit).toHaveBeenLastCalledWith("gain", 24);
  });

  it("does not commit on keyUp for unrelated keys (e.g. Tab, Shift)", async () => {
    const onCommit = vi.fn().mockResolvedValue(true);
    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Gain"
          paramId="gain"
          minimum={-24}
          maximum={24}
          step={0.5}
          value={0}
          onCommit={onCommit}
        />
      );
    });

    const input = container.querySelector("input[type='range']") as HTMLInputElement;
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keyup", { key: "Tab", bubbles: true }));
    });
    expect(onCommit).not.toHaveBeenCalled();
  });

  it("syncs with external prop value changes (Undo/Redo)", async () => {
    const onCommit = vi.fn().mockResolvedValue(true);
    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Gain"
          paramId="gain"
          minimum={-24}
          maximum={24}
          step={0.5}
          value={0}
          onCommit={onCommit}
        />
      );
    });

    const input = container.querySelector("input[type='range']") as HTMLInputElement;
    expect(input.value).toBe("0");

    // External change (e.g. Undo from 0 to -6)
    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Gain"
          paramId="gain"
          minimum={-24}
          maximum={24}
          step={0.5}
          value={-6}
          onCommit={onCommit}
        />
      );
    });

    expect(input.value).toBe("-6");

    // Re-operating with same value does not trigger commit
    await act(async () => {
      input.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
    });
    expect(onCommit).not.toHaveBeenCalled();
  });

  it("does not overwrite external prop updates when an in-flight commit resolves successfully", async () => {
    let resolveCommit!: (val: boolean) => void;
    const pendingCommit = new Promise<boolean>((resolve) => {
      resolveCommit = resolve;
    });
    const onCommit = vi.fn().mockReturnValue(pendingCommit);

    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Frequency"
          paramId="freq"
          minimum={20}
          maximum={20000}
          step={1}
          value={1000}
          onCommit={onCommit}
        />
      );
    });

    const input = container.querySelector("input[type='range']") as HTMLInputElement;
    expect(input.value).toBe("1000");

    // 1. User commits 5000 (in flight)
    await act(async () => {
      setNativeInputValue(input, "5000");
      input.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
    });
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit).toHaveBeenLastCalledWith("freq", 5000);

    // 2. While in flight, an external authoritative update changes value to 3000
    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Frequency"
          paramId="freq"
          minimum={20}
          maximum={20000}
          step={1}
          value={3000}
          onCommit={onCommit}
        />
      );
    });
    expect(input.value).toBe("3000");

    // 3. The in-flight commit for 5000 now resolves successfully
    await act(async () => {
      resolveCommit(true);
    });

    // 4. Input should reflect the authoritative external value 3000
    // and if the user drags to 5000 again, it MUST NOT be silently dropped!
    await act(async () => {
      setNativeInputValue(input, "5000");
      input.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
    });

    expect(onCommit).toHaveBeenCalledTimes(2);
    expect(onCommit).toHaveBeenLastCalledWith("freq", 5000);
  });

  it("does not overwrite external prop updates when an in-flight commit is rejected", async () => {
    let resolveCommit!: (val: boolean) => void;
    const pendingCommit = new Promise<boolean>((resolve) => {
      resolveCommit = resolve;
    });
    const onCommit = vi.fn().mockReturnValue(pendingCommit);

    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Frequency"
          paramId="freq"
          minimum={20}
          maximum={20000}
          step={1}
          value={1000}
          onCommit={onCommit}
        />
      );
    });

    const input = container.querySelector("input[type='range']") as HTMLInputElement;
    expect(input.value).toBe("1000");

    // 1. User commits 5000 (in flight)
    await act(async () => {
      setNativeInputValue(input, "5000");
      input.dispatchEvent(new PointerEvent("pointerup", { bubbles: true }));
    });
    expect(onCommit).toHaveBeenCalledTimes(1);

    // 2. While in flight, external update changes value to 3000
    await act(async () => {
      root.render(
        <EffectParamSlider
          name="Frequency"
          paramId="freq"
          minimum={20}
          maximum={20000}
          step={1}
          value={3000}
          onCommit={onCommit}
        />
      );
    });
    expect(input.value).toBe("3000");

    // 3. The in-flight commit for 5000 is rejected by engine
    await act(async () => {
      resolveCommit(false);
    });

    // 4. Input should retain the authoritative external value 3000 and not revert to 1000
    expect(input.value).toBe("3000");
  });
});
