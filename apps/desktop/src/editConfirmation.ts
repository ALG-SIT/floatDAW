import type { MessageKey } from "./locales/en";

export type HistoryDirection = "undo" | "redo";

interface HistoryConfirmationCopy {
  title: string;
  unavailable: string;
  generic: string;
  revision: string;
}

// Leave the placeholders for the approval handler, which knows the rejected
// plug-ins and the exact revision it can retry. Match the native IPC struct.
export function historyConfirmationCopy(direction: HistoryDirection, t: (key: MessageKey) => string): HistoryConfirmationCopy {
  return {
    title: t(direction === "undo" ? "history.confirmUndo" : "history.confirmRedo"),
    unavailable: t("history.moveStateUnavailable"),
    generic: t("history.moveConfirmationRequired"),
    revision: t("history.targetRevision"),
  };
}

export function readHistoryConfirmationCopy(value: unknown): HistoryConfirmationCopy | undefined {
  if (!value || typeof value !== "object"
    || !("title" in value) || typeof value.title !== "string"
    || !("unavailable" in value) || typeof value.unavailable !== "string"
    || !("generic" in value) || typeof value.generic !== "string"
    || !("revision" in value) || typeof value.revision !== "string") return undefined;
  return { title: value.title, unavailable: value.unavailable, generic: value.generic, revision: value.revision };
}

export interface EditConfirmationRequired {
  code: "confirmation_required";
  unavailable_plugins: string[];
}

export function editConfirmationRequired(error: unknown): EditConfirmationRequired | undefined {
  if (!error || typeof error !== "object" || !("code" in error) || error.code !== "confirmation_required"
    || !("unavailable_plugins" in error) || !Array.isArray(error.unavailable_plugins)) return undefined;
  const plugins = error.unavailable_plugins.filter((name): name is string => typeof name === "string");
  return { code: error.code, unavailable_plugins: plugins };
}
