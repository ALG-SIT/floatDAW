/** Tracks only the Enter key event that commits an active IME composition. */
export type ImeEnterState =
  | "idle"
  | "composing"
  | "confirm-held-before-end"
  | "confirm-released-before-end"
  | "awaiting-confirm"
  | "confirm-held-after-end"
  | "composition-interrupted";

export function imeCompositionStarted(): ImeEnterState {
  return "composing";
}

export function imeCompositionEnded(state: ImeEnterState): ImeEnterState {
  if (state === "confirm-held-before-end") return "confirm-held-after-end";
  if (state === "confirm-released-before-end") return "idle";
  if (state === "composition-interrupted") return "idle";
  return "awaiting-confirm";
}

/** Disarms the Safari fallback when a non-Enter action ended or dismissed composition. */
export function imeCompositionInterrupted(state: ImeEnterState): ImeEnterState {
  if (state === "composing") return "composition-interrupted";
  if (state === "awaiting-confirm") return "idle";
  return state;
}

/** Clears Safari's compositionend fallback after the current event-processing turn. */
export function imeConfirmationTaskEnded(state: ImeEnterState): ImeEnterState {
  return state === "awaiting-confirm" ? "idle" : state;
}

export function handleImeEnterKeyDown(
  state: ImeEnterState,
  key: string,
  shiftKey: boolean,
  isComposing: boolean,
  keyCode: number,
): { state: ImeEnterState; suppress: boolean } {
  if (key !== "Enter" || shiftKey) {
    return { state: state === "awaiting-confirm" ? "idle" : state, suppress: false };
  }
  if (state === "confirm-held-before-end" || state === "confirm-held-after-end") {
    return { state, suppress: true };
  }
  if (isComposing || keyCode === 229 || state === "composing") {
    return {
      state: state === "awaiting-confirm" ? "confirm-held-after-end" : "confirm-held-before-end",
      suppress: true,
    };
  }
  if (state === "awaiting-confirm") return { state: "confirm-held-after-end", suppress: true };
  return { state, suppress: false };
}

export function imeEnterKeyUp(state: ImeEnterState, key: string): ImeEnterState {
  if (key !== "Enter") return state;
  if (state === "confirm-held-before-end") return "confirm-released-before-end";
  if (state === "confirm-held-after-end") return "idle";
  return state;
}
