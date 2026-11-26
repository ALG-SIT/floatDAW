import { createContext, useContext, type ReactNode } from "react";

export const SettingsFilter = createContext("");

export function matchesSettings(query: string, ...text: (string | undefined)[]) {
  const haystack = text.join(" ").normalize("NFKC").toLocaleLowerCase();
  return query.normalize("NFKC").toLocaleLowerCase().trim().split(/\s+/).every(word => haystack.includes(word));
}

export function SettingsGroup({ title, children }: { title?: string; children: ReactNode }) {
  return <section className="settings-group">
    {title && <h3 className="settings-group-title">{title}</h3>}
    <div className="settings-group-surface">{children}</div>
  </section>;
}

export function SettingsRow({ label, description, htmlFor, children }: {
  label: string;
  description?: string;
  htmlFor?: string;
  children?: ReactNode;
}) {
  if (!matchesSettings(useContext(SettingsFilter), label, description)) return null;
  return <div className="settings-row">
    <div className="settings-row-copy">
      {htmlFor ? <label htmlFor={htmlFor}>{label}</label> : <span>{label}</span>}
      {description && <small>{description}</small>}
    </div>
    {children != null && <div className="settings-row-control">{children}</div>}
  </div>;
}
