import type { ReactNode } from "react";

export function AiSettingsRow({ name, detail, children, color = "#556580" }: { name: string; detail?: ReactNode; children?: ReactNode; color?: string }) {
  return <div className="aiP-sr"><span className="aiP-logo" aria-hidden="true" style={{ background: color }}>{name.slice(0, 1)}</span><div className="aiP-tx"><strong>{name}</strong>{detail && <small>{detail}</small>}</div>{children}</div>;
}
