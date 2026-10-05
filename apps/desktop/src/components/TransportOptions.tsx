import { useEffect, useRef, type ReactNode } from "react";
import { Icon, type IconName } from "./Icon";

/** Native disclosure with the same dismissal contract as other workspace popovers. */
export function TransportOptions({ label, children, icon = "more", badge, className = "" }: {
  label: string;
  children: ReactNode;
  icon?: IconName;
  /** Small count shown on the trigger; omitted when empty. */
  badge?: number;
  className?: string;
}) {
  const ref = useRef<HTMLDetailsElement>(null);
  useEffect(() => {
    const dismiss = () => { if (ref.current) ref.current.open = false; };
    const outside = (event: Event) => {
      if (event.target instanceof Node && !ref.current?.contains(event.target)) dismiss();
    };
    const keydown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !ref.current?.open) return;
      event.preventDefault();
      dismiss();
      ref.current?.querySelector("summary")?.focus();
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    document.addEventListener("keydown", keydown);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
      document.removeEventListener("keydown", keydown);
    };
  }, []);
  return <details ref={ref} className={`transport-options${className ? ` ${className}` : ""}`} onKeyDown={event => {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.open = false;
    event.currentTarget.querySelector("summary")?.focus();
  }}>
    <summary aria-label={label} title={label}><Icon name={icon} />{badge ? <span className="transport-options-badge" aria-hidden="true">{badge}</span> : null}</summary>
    {children}
  </details>;
}
