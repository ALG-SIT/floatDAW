/** Keep one geometry throughout an operation, even before a fraction is known. */
export function ProgressIndicator({ label, value, variant = "ring" }: {
  label: string;
  /** Backend fraction, 0..1; absent or non-finite means indeterminate. */
  value?: number;
  variant?: "ring" | "bar";
}) {
  const fraction = value !== undefined && Number.isFinite(value) ? Math.max(0, Math.min(1, value)) : undefined;
  return <span className={`progress-indicator progress-${variant}${fraction === undefined ? " is-indeterminate" : ""}`}
    role="progressbar" aria-label={label} aria-valuemin={0} aria-valuemax={100}
    aria-valuenow={fraction === undefined ? undefined : Math.round(fraction * 100)}>
    {variant === "ring" ? <svg viewBox="0 0 20 20" aria-hidden="true" focusable="false">
      <circle className="progress-track" cx="10" cy="10" r="8" />
      <circle className="progress-value" cx="10" cy="10" r="8" pathLength="100"
        strokeDasharray={`${fraction === undefined ? 24 : fraction * 100} 100`} />
    </svg> : <span className="progress-value" style={fraction === undefined ? undefined : { width: `${fraction * 100}%` }} />}
  </span>;
}
