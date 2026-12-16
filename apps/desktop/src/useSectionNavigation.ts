import { useRef, useState } from "react";
import type { HistoryEntry } from "./types";
import { applySectionSelection, sectionOwnsLoop, toggleSectionRepeat, type SectionLoop, type SectionRange, type SectionSelectionDeps } from "./sectionSelection";

export function useSectionNavigation({ loop, history, onSelect, onError, ...deps }: Omit<SectionSelectionDeps, "ownedLoop"> & {
  loop: SectionLoop | null;
  history: readonly HistoryEntry[];
  onSelect: (id: string | null) => void;
  onError: (error: unknown) => void;
}) {
  const gate = useRef(false);
  const [pending, setPending] = useState(false);
  const ownedLoop = sectionOwnsLoop(loop, history) ? loop : null;
  const options = { ...deps, ownedLoop };
  const withLoopGate = async (action: () => Promise<unknown>) => {
    if (gate.current) return;
    gate.current = true;
    setPending(true);
    try { await action(); }
    catch (error) { onError(error); }
    finally { gate.current = false; setPending(false); }
  };
  return {
    ownedLoop,
    pending,
    select(section: SectionRange | null, play = false) {
      if (section) {
        onSelect(section.id);
        void applySectionSelection(section, { ...options, play: play ? deps.play : undefined }).catch(onError);
      } else {
        const fitAll = async () => { if (await applySectionSelection(null, options)) onSelect(null); };
        if (ownedLoop && deps.canMove) void withLoopGate(fitAll);
        else if (!gate.current) void fitAll().catch(onError);
      }
    },
    toggleRepeat(section: SectionRange) {
      void withLoopGate(() => toggleSectionRepeat(section, options));
    },
  };
}
