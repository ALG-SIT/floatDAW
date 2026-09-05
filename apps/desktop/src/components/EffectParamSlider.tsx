import { useState, useEffect, useRef } from "react";

export interface EffectParamSliderProps {
  name: string;
  paramId: string;
  minimum: number;
  maximum: number;
  step?: number | string;
  value: number;
  onCommit: (paramId: string, value: number) => Promise<boolean> | boolean | void;
}

const COMMIT_KEYS = new Set([
  "ArrowUp",
  "ArrowDown",
  "ArrowLeft",
  "ArrowRight",
  "PageUp",
  "PageDown",
  "Home",
  "End",
]);

/**
 * Parameter slider for generic effect cards.
 * - Commits on pointerUp and keyUp (Arrow/Page/Home/End)
 * - Disables input during in-flight commit
 * - Rolls back local display on command rejection, sync error, or pointerCancel
 * - Retains value and updates reference on commit success
 * - Reconciles smoothly with external prop updates (Undo/Redo)
 * - Preserves Undo granularity by skipping unchanged value commits
 */
export default function EffectParamSlider({
  name,
  paramId,
  minimum,
  maximum,
  step = "0.01",
  value,
  onCommit,
}: EffectParamSliderProps) {
  const [localValue, setLocalValue] = useState(value);
  const [committing, setCommitting] = useState(false);
  const lastCommittedRef = useRef(value);
  // 権威的な外部prop更新の世代カウンタ
  const propGenRef = useRef(0);
  const prevPropValueRef = useRef(value);

  if (prevPropValueRef.current !== value) {
    prevPropValueRef.current = value;
    propGenRef.current += 1;
  }

  // Synchronize with external prop updates (e.g. Undo/Redo or project changes)
  useEffect(() => {
    setLocalValue(value);
    lastCommittedRef.current = value;
  }, [value]);

  const handleChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    if (committing) return;
    setLocalValue(Number(e.target.value));
  };

  const handleCommit = async (nextValue: number) => {
    // Avoid committing if value is identical to last confirmed value
    if (nextValue === lastCommittedRef.current) {
      return;
    }

    const commitGen = propGenRef.current;
    setCommitting(true);
    setLocalValue(nextValue);

    try {
      const result = await onCommit(paramId, nextValue);
      if (result !== false) {
        // コミット中に外部prop更新が発生していなければ確定アンカーを更新
        if (propGenRef.current === commitGen) {
          lastCommittedRef.current = nextValue;
        }
      } else {
        // エンジン拒否時: コミット中に外部更新が挟まっていなければ以前の確定値へ戻す
        if (propGenRef.current === commitGen) {
          setLocalValue(lastCommittedRef.current);
        }
      }
    } catch {
      // 同期例外/非同期reject時: コミット中に外部更新が挟まっていなければ以前の確定値へ戻す
      if (propGenRef.current === commitGen) {
        setLocalValue(lastCommittedRef.current);
      }
    } finally {
      setCommitting(false);
    }
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLInputElement>) => {
    if (committing) return;
    const next = Number(e.currentTarget.value);
    void handleCommit(next);
  };

  const handlePointerCancel = () => {
    if (committing) return;
    // On pointer cancel, discard uncommitted edits and revert to committed value
    setLocalValue(lastCommittedRef.current);
  };

  const handleKeyUp = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (committing) return;
    if (COMMIT_KEYS.has(e.key)) {
      const next = Number(e.currentTarget.value);
      void handleCommit(next);
    }
  };

  return (
    <label>
      {name}
      <input
        type="range"
        min={minimum}
        max={maximum}
        step={step}
        value={localValue}
        disabled={committing}
        onChange={handleChange}
        onPointerUp={handlePointerUp}
        onPointerCancel={handlePointerCancel}
        onKeyUp={handleKeyUp}
      />
    </label>
  );
}
