import Knob from "./Knob";
import { useState, useEffect, useRef } from "react";
import { RealtimeParamPreview } from "../realtimeParamPreview";

export interface EffectParamSliderProps {
  name: string;
  paramId: string;
  minimum: number;
  maximum: number;
  step?: number | string;
  value: number;
  defaultValue?: number;
  logarithmic?: boolean;
  onCommit: (paramId: string, value: number) => Promise<boolean> | boolean | void;
  onPreview?: (paramId: string, value: number) => Promise<unknown> | void;
  format?: (value: number) => string;
}

/**
 * Rotary parameter control for generic effect cards.
 * - Commits on pointerUp and keyUp (Arrow/Page/Home/End)
 * - Auditions in real time via onPreview with throttled trailing delivery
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
  defaultValue,
  logarithmic,
  onCommit,
  onPreview,
  format,
}: EffectParamSliderProps) {
  const [localValue, setLocalValue] = useState(value);
  const [committing, setCommitting] = useState(false);
  const inFlight = useRef(false);
  const lastCommittedRef = useRef(value);
  // 権威的な外部prop更新の世代カウンタ
  const propGenRef = useRef(0);
  const prevPropValueRef = useRef(value);

  const onPreviewRef = useRef(onPreview);
  onPreviewRef.current = onPreview;
  const previewerRef = useRef<RealtimeParamPreview<number> | null>(null);

  const hasPreview = onPreview !== undefined;
  const restorePreview = () => {
    void previewerRef.current?.cancel(lastCommittedRef.current, async (val) => {
      await onPreviewRef.current?.(paramId, val);
    });
  };

  useEffect(() => {
    if (hasPreview) {
      previewerRef.current = new RealtimeParamPreview(async (val: number) => {
        if (onPreviewRef.current) {
          try {
            await onPreviewRef.current(paramId, val);
          } catch {
            // Audition failures do not block editing
          }
        }
      }, 25);
    } else {
      previewerRef.current = null;
    }
    return () => {
      restorePreview();
    };
  }, [hasPreview, paramId]);

  if (prevPropValueRef.current !== value) {
    prevPropValueRef.current = value;
    propGenRef.current += 1;
  }

  // Synchronize with external prop updates (e.g. Undo/Redo or project changes)
  useEffect(() => {
    setLocalValue(value);
    lastCommittedRef.current = value;
  }, [value]);

  const handleChange = (next: number) => {
    if (committing) return;
    setLocalValue(next);
    previewerRef.current?.push(next);
  };

  const handleCommit = async (nextValue: number) => {
    // Avoid committing if value is identical to last confirmed value
    if (inFlight.current || nextValue === lastCommittedRef.current) {
      return;
    }

    inFlight.current = true;
    const commitGen = propGenRef.current;
    setCommitting(true);
    setLocalValue(nextValue);

    try {
      let result: boolean | void = undefined;
      if (previewerRef.current) {
        await previewerRef.current.commit(async () => {
          result = await onCommit(paramId, nextValue);
        });
      } else {
        result = await onCommit(paramId, nextValue);
      }
      if (result !== false) {
        // コミット中に外部prop更新が発生していなければ確定アンカーを更新
        if (propGenRef.current === commitGen) {
          lastCommittedRef.current = nextValue;
        }
      } else {
        // エンジン拒否時: コミット中に外部更新が挟まっていなければ以前の確定値へ戻す
        if (propGenRef.current === commitGen) {
          setLocalValue(lastCommittedRef.current);
          if (onPreviewRef.current) {
            restorePreview();
          }
        }
      }
    } catch {
      // 同期例外/非同期reject時: コミット中に外部更新が挟まっていなければ以前の確定値へ戻す
      if (propGenRef.current === commitGen) {
        setLocalValue(lastCommittedRef.current);
        if (onPreviewRef.current) {
          restorePreview();
        }
      }
    } finally {
      inFlight.current = false;
      setCommitting(false);
    }
  };

  const handlePointerCancel = () => {
    if (committing) return;
    // On pointer cancel, discard uncommitted edits and revert to committed value
    setLocalValue(lastCommittedRef.current);
    if (onPreviewRef.current) {
      restorePreview();
    }
  };

  return (
    <div className="parameter-knob">
      <span>{name}</span>
      <Knob
        label={name}
        value={localValue}
        min={minimum}
        max={maximum}
        defaultValue={defaultValue ?? value}
        logarithmic={logarithmic}
        step={Number(step)}
        disabled={committing}
        format={format ?? ((val) => Number(val.toFixed(2)).toString())}
        onChange={handleChange}
        onCommit={(next) => {
          void handleCommit(next);
        }}
        onCancel={handlePointerCancel}
      />
    </div>
  );
}
