import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { PluginEditorParameter } from "../../types";
import { clamp } from "./deviceMath";

export type ParamValues = Record<string, number>;

export interface DeviceController {
  /** Displayed value: the in-gesture draft, else the committed value, else `fallback`. */
  value(id: string, fallback?: number): number;
  /** Catalog entry for `id`, when the instance reports it. */
  spec(id: string): PluginEditorParameter | undefined;
  /** Moves a gesture: updates the display and auditions the values without committing. */
  preview(values: ParamValues): void;
  /** Ends a gesture with one CommandBus transaction (one Undo step). */
  commit(values: ParamValues): Promise<boolean>;
  /** Abandons a gesture and restores the committed sound. */
  cancel(ids: readonly string[]): void;
}

export interface DeviceControllerOptions {
  parameters: readonly PluginEditorParameter[];
  /** Commits every value atomically; resolves false when the engine rejected it. */
  onCommit: (values: ParamValues) => Promise<boolean>;
  /** Auditions one value; failures are ignored because the commit is authoritative. */
  onPreview?: (id: string, value: number) => Promise<unknown>;
}

/**
 * Gesture state shared by every graphical device control.
 *
 * Drafts only live for the duration of a gesture. Commits are serialized so each
 * one reads the revision produced by the previous one instead of racing the fence.
 */
export function useDeviceController({ parameters, onCommit, onPreview }: DeviceControllerOptions): DeviceController {
  const [drafts, setDrafts] = useState<ParamValues>({});
  const specs = useMemo(() => new Map(parameters.map((parameter) => [parameter.id, parameter])), [parameters]);
  const specsRef = useRef(specs);
  specsRef.current = specs;
  const onCommitRef = useRef(onCommit);
  onCommitRef.current = onCommit;
  const onPreviewRef = useRef(onPreview);
  onPreviewRef.current = onPreview;
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const previewer = useMemo(
    () =>
      createMergedPreview(async (values) => {
        const send = onPreviewRef.current;
        if (!send) return;
        await Promise.all(Object.entries(values).map(([id, value]) => send(id, value).catch(() => undefined)));
      }, 30),
    [],
  );
  useEffect(() => () => previewer.cancel(), [previewer]);

  const sanitize = useCallback((values: ParamValues): ParamValues => {
    const out: ParamValues = {};
    for (const [id, raw] of Object.entries(values)) {
      if (!Number.isFinite(raw)) continue;
      const spec = specsRef.current.get(id);
      out[id] = spec ? clamp(raw, spec.minimum, spec.maximum) : raw;
    }
    return out;
  }, []);

  const clearDrafts = useCallback((ids: readonly string[]) => {
    if (!mounted.current) return;
    setDrafts((current) => {
      if (!ids.some((id) => id in current)) return current;
      const next = { ...current };
      for (const id of ids) delete next[id];
      return next;
    });
  }, []);

  const committedValues = useCallback((ids: readonly string[]): ParamValues => {
    const out: ParamValues = {};
    for (const id of ids) {
      const spec = specsRef.current.get(id);
      if (spec) out[id] = spec.value;
    }
    return out;
  }, []);

  const preview = useCallback(
    (values: ParamValues) => {
      const clean = sanitize(values);
      if (Object.keys(clean).length === 0) return;
      setDrafts((current) => ({ ...current, ...clean }));
      previewer.push(clean);
    },
    [previewer, sanitize],
  );

  const cancel = useCallback(
    (ids: readonly string[]) => {
      clearDrafts(ids);
      const restore = committedValues(ids);
      if (Object.keys(restore).length > 0) previewer.push(restore);
    },
    [clearDrafts, committedValues, previewer],
  );

  const commit = useCallback(
    (values: ParamValues): Promise<boolean> => {
      const clean = sanitize(values);
      const ids = Object.keys(clean);
      if (ids.length === 0) return Promise.resolve(true);
      setDrafts((current) => ({ ...current, ...clean }));
      const run = async () => {
        // Let the last audition land first, so it can never overwrite the commit.
        await previewer.flush();
        const changed = ids.some((id) => specsRef.current.get(id)?.value !== clean[id]);
        if (!changed) {
          clearDrafts(ids);
          return true;
        }
        let accepted = false;
        try {
          accepted = await onCommitRef.current(clean);
        } catch {
          accepted = false;
        }
        if (!accepted) {
          // The engine may still be playing the auditioned value: put the committed one back.
          const restore = committedValues(ids);
          if (Object.keys(restore).length > 0) previewer.push(restore);
        }
        clearDrafts(ids);
        return accepted;
      };
      const result = queue.current.then(run, run);
      queue.current = result.catch(() => undefined);
      return result;
    },
    [clearDrafts, committedValues, previewer, sanitize],
  );

  const value = useCallback(
    (id: string, fallback = 0) => drafts[id] ?? specs.get(id)?.value ?? fallback,
    [drafts, specs],
  );
  const spec = useCallback((id: string) => specs.get(id), [specs]);

  return useMemo(() => ({ value, spec, preview, commit, cancel }), [value, spec, preview, commit, cancel]);
}

export interface MergedPreview {
  push(values: ParamValues): void;
  flush(): Promise<void>;
  cancel(): void;
}

/**
 * Throttled audition sender that merges pending values per parameter.
 *
 * Unlike a single-slot trailing throttle, a restore for one parameter can never be
 * dropped because another parameter moved before the timer fired.
 */
export function createMergedPreview(send: (values: ParamValues) => Promise<unknown>, intervalMs: number): MergedPreview {
  let pending: ParamValues = {};
  let inFlight: Promise<void> | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let lastSentAt = Number.NEGATIVE_INFINITY;
  let cancelled = false;

  const dispatch = () => {
    const values = pending;
    pending = {};
    lastSentAt = Date.now();
    const current: Promise<void> = Promise.resolve()
      .then(() => send(values))
      .then(
        () => undefined,
        () => undefined,
      )
      .finally(() => {
        if (inFlight === current) inFlight = null;
        pump();
      });
    inFlight = current;
    return current;
  };

  const pump = () => {
    if (cancelled || timer !== null || inFlight !== null || Object.keys(pending).length === 0) return;
    const wait = intervalMs - (Date.now() - lastSentAt);
    if (wait <= 0) {
      void dispatch();
    } else {
      timer = setTimeout(() => {
        timer = null;
        pump();
      }, wait);
    }
  };

  return {
    push(values) {
      cancelled = false;
      pending = { ...pending, ...values };
      pump();
    },
    async flush() {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      while (inFlight !== null || Object.keys(pending).length > 0) {
        if (inFlight !== null) await inFlight;
        else await dispatch();
      }
    },
    cancel() {
      cancelled = true;
      if (timer !== null) clearTimeout(timer);
      timer = null;
      pending = {};
    },
  };
}
