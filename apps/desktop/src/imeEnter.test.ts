import { describe, expect, it } from "vitest";
import { handleImeEnterKeyDown, imeCompositionEnded, imeCompositionInterrupted, imeCompositionStarted, imeConfirmationTaskEnded, imeEnterKeyUp } from "./imeEnter";

describe("IME Enter submission guard", () => {
  it("suppresses only the confirming Enter and allows the next physical Enter", () => {
    let state = imeCompositionStarted();
    const confirm = handleImeEnterKeyDown(state, "Enter", false, true, 13);
    expect(confirm.suppress).toBe(true);
    state = imeEnterKeyUp(confirm.state, "Enter");
    state = imeCompositionEnded(state);

    const secondEnter = handleImeEnterKeyDown(state, "Enter", false, false, 13);
    expect(secondEnter.suppress).toBe(false);
  });

  it("handles Safari compositionend before the confirming Enter keydown", () => {
    let state = imeCompositionEnded(imeCompositionStarted());
    const confirm = handleImeEnterKeyDown(state, "Enter", false, false, 13);
    expect(confirm.suppress).toBe(true);
    state = imeEnterKeyUp(confirm.state, "Enter");
    expect(handleImeEnterKeyDown(state, "Enter", false, false, 13).suppress).toBe(false);
  });

  it("handles Safari's compositionend then keyCode 229 ordering", () => {
    let state = imeCompositionEnded(imeCompositionStarted());
    const confirm = handleImeEnterKeyDown(state, "Enter", false, false, 229);
    expect(confirm.suppress).toBe(true);
    state = imeEnterKeyUp(confirm.state, "Enter");
    expect(handleImeEnterKeyDown(state, "Enter", false, false, 13).suppress).toBe(false);
  });

  it("does not leave a guard armed when a number key selected an IME candidate", () => {
    const ended = imeCompositionEnded(imeCompositionInterrupted(imeCompositionStarted()));
    expect(ended).toBe("idle");
    expect(handleImeEnterKeyDown(ended, "Enter", false, false, 13).suppress).toBe(false);
  });

  it("disarms a pending compositionend after candidate-window pointer selection", () => {
    const ended = imeCompositionEnded(imeCompositionStarted());
    const afterPointer = imeCompositionInterrupted(ended);
    expect(handleImeEnterKeyDown(afterPointer, "Enter", false, false, 13).suppress).toBe(false);
  });

  it("expires an unmatched Safari compositionend fallback after the current event turn", () => {
    const ended = imeCompositionEnded(imeCompositionStarted());
    const expired = imeConfirmationTaskEnded(ended);
    expect(handleImeEnterKeyDown(expired, "Enter", false, false, 13).suppress).toBe(false);
  });

  it("suppresses repeated keydowns from the confirming key until its keyup", () => {
    const state = imeCompositionEnded(imeCompositionStarted());
    const confirm = handleImeEnterKeyDown(state, "Enter", false, false, 13);
    expect(confirm.suppress).toBe(true);
    const repeatedKeydown = handleImeEnterKeyDown(confirm.state, "Enter", false, false, 13);
    expect(repeatedKeydown.suppress).toBe(true);
    const released = imeEnterKeyUp(repeatedKeydown.state, "Enter");
    expect(handleImeEnterKeyDown(released, "Enter", false, false, 13).suppress).toBe(false);
  });

  it("does not leave an armed confirmation after unrelated typing", () => {
    const state = imeCompositionEnded(imeCompositionStarted());
    const typed = handleImeEnterKeyDown(state, "a", false, false, 65);
    expect(typed.state).toBe("idle");
    expect(handleImeEnterKeyDown(typed.state, "Enter", false, false, 13).suppress).toBe(false);
  });
});
