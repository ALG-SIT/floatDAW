import { Icon } from "./Icon";

export interface CloseButtonProps {
  /** Localized accessible name and tooltip (for example "Close" or "Dismiss"). */
  label: string;
  onClick: () => void;
  disabled?: boolean;
  /** `sm` is a 22px variant for banners and notices. */
  size?: "md" | "sm";
  className?: string;
}

/** The single dismiss affordance: a square × icon button placed at the top-right of its surface. */
export function CloseButton({ label, onClick, disabled, size = "md", className }: CloseButtonProps) {
  const classes = ["close-button", size === "sm" ? "close-button-sm" : "", className ?? ""].filter(Boolean).join(" ");
  return (
    <button type="button" className={classes} aria-label={label} title={label} disabled={disabled} onClick={onClick}>
      <Icon name="close" size={size === "sm" ? 12 : 16} />
    </button>
  );
}
