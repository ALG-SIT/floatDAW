import { useCallback, useEffect, useState } from "react";

export interface UndoNotice {
  id: number;
  message: string;
  /** Project revision produced by the deletion; captured on the first render after `show`. */
  revision?: number;
}

/**
 * State for the "Deleted … · Undo" notice shown after a reversible deletion.
 *
 * The notice is bound to the revision its deletion produced. Any later
 * revision (another edit, Undo from the keyboard or toolbar, a reload) means
 * the deletion is no longer the top of the undo stack, so the notice is
 * dismissed rather than letting its Undo act on an unrelated history entry.
 * `show` must be called after the deletion's revision is in state.
 */
export function useUndoNotice(projectRevision: number | undefined, timeoutMs = 8000) {
  const [notice, setNotice] = useState<UndoNotice | null>(null);
  const show = useCallback((message: string) => setNotice({ id: Date.now(), message }), []);
  const dismiss = useCallback(() => setNotice(null), []);

  useEffect(() => {
    if (!notice || projectRevision === undefined) return;
    if (notice.revision === undefined) setNotice({ ...notice, revision: projectRevision });
    else if (notice.revision !== projectRevision) setNotice(null);
  }, [notice, projectRevision]);

  const noticeId = notice?.id;
  useEffect(() => {
    if (noticeId === undefined) return;
    const timer = window.setTimeout(() => setNotice(null), timeoutMs);
    return () => window.clearTimeout(timer);
  }, [noticeId, timeoutMs]);

  /** True only while the deletion is still the latest committed change. */
  const canUndo = notice !== null && notice.revision !== undefined && notice.revision === projectRevision;
  return { notice, show, dismiss, canUndo };
}
