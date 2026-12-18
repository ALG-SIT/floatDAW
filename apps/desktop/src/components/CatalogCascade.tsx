import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import "./catalog-cascade.css";
import { Icon } from "./Icon";

export interface CatalogChoice {
  key: string;
  label: string;
  title?: string;
  checked?: boolean;
  separator?: boolean;
  disabled?: boolean;
  children?: CatalogChoice[];
  choose?: () => void;
}

type Step = { key: string; top: number };

/** Keep the path by id, not by callback: a scan may replace products while open. */
export function CatalogCascade({ items, search, empty, anchor, query }: {
  query: string;
  items: CatalogChoice[]; search: ReactNode; empty: string;
  anchor: { top: number; left: number };
}) {
  const [path, setPath] = useState<Step[]>([]);
  const root = useRef<HTMLDivElement>(null);
  const timer = useRef<number | undefined>(undefined);
  const focus = useRef<number | null>(null);
  const restore = useRef<HTMLElement | null>(null);
  const compact = window.innerWidth < 670;
  const panes = [{ items, width: 179, top: anchor.top, label: "" }];
  for (const step of path) {
    const row = panes[panes.length - 1].items.find(item => item.key === step.key);
    if (!row?.children) break;
    panes.push({ items: row.children, width: row.children[0]?.choose ? 188 : 160, top: step.top, label: row.label });
  }
  const last = panes.length - 1;
  const cancel = () => window.clearTimeout(timer.current);
  useLayoutEffect(() => {
    window.clearTimeout(timer.current);
    setPath([]);
    const first = root.current?.querySelector<HTMLElement>(".catalog-pane");
    if (first) first.scrollTop = 0;
  }, [query]);
  useLayoutEffect(() => () => window.clearTimeout(timer.current), []);
  useLayoutEffect(() => {
    const nodes = root.current!.querySelectorAll<HTMLElement>(".catalog-pane");
    const leftward = anchor.left > window.innerWidth / 2 - 75;
    const visible = compact ? [nodes[last]] : [...nodes];
    const extent = visible.slice(1).reduce((sum, node) => sum + node.offsetWidth - 3, 0);
    let x = Math.max(6 + (leftward ? extent : 0), Math.min(anchor.left, window.innerWidth - nodes[0].offsetWidth - 6 - (leftward ? 0 : extent)));
    if (compact) x = Math.max(6, Math.min(anchor.left, window.innerWidth - nodes[last].offsetWidth - 6));
    nodes.forEach((node, i) => {
      if (compact && i !== last) return;
      if (!compact && i && leftward) x -= node.offsetWidth - 3;
      const positioned = compact || i === 0 ? root.current!.parentElement! : node;
      positioned.style.left = `${x}px`;
      positioned.style.top = `${Math.max(6, Math.min(compact ? anchor.top : panes[i].top, window.innerHeight - node.offsetHeight - 6))}px`;
      if (!leftward) x += node.offsetWidth - 3;
    });
    if (focus.current !== null) {
      const pane = nodes[focus.current];
      restore.current?.focus();
      restore.current = null;
      if (!pane?.contains(document.activeElement)) pane?.querySelector<HTMLElement>("button:not(:disabled)")?.focus();
      focus.current = null;
    }
  });
  const back = (depth: number) => {
    cancel();
    restore.current = root.current?.querySelectorAll(".catalog-pane")[depth - 1]?.querySelector<HTMLElement>('[aria-expanded="true"]') ?? null;
    focus.current = depth - 1;
    setPath(path.slice(0, depth - 1));
  };
  return <div ref={root} className="catalog-cascade">
    {panes.map((pane, depth) => <div key={depth} className="catalog-pane" hidden={compact && depth < last}
      style={{ width: pane.width }} onScroll={() => { cancel(); if (depth < last) setPath(path.slice(0, depth)); }}
      onKeyDown={event => {
        if (event.key === "ArrowLeft" && depth > 0) { event.preventDefault(); back(depth); return; }
        if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
        event.preventDefault();
        event.stopPropagation();
        const list = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
        const i = list.findIndex(button => button === event.target);
        list[event.key === "ArrowDown" ? (i + 1) % list.length : i <= 0 ? list.length - 1 : i - 1]?.focus();
      }}>
      {depth === 0 ? search : compact && <button type="button" onClick={() => back(depth)}><Icon name="chevronLeft" size={12} /> {pane.label}</button>}
      <div className="plugin-browser-group">
        {!pane.items.length && <p className="plugin-browser-empty">{empty}</p>}
        {pane.items.map(row => {
          const active = path[depth]?.key === row.key;
          const open = (button: HTMLButtonElement, keyboard = false) => {
            cancel();
            if (!button.isConnected) return;
            const next = path.slice(0, depth);
            if (row.children) {
              next.push({ key: row.key, top: button.getBoundingClientRect().top - 6 });
              if (keyboard) focus.current = depth + 1;
            }
            setPath(next);
          };
          return <button key={row.key} type="button" title={row.title ?? row.label} disabled={row.disabled}
            className={row.separator ? "separated" : undefined} aria-expanded={row.children ? active : undefined}
            onPointerEnter={event => {
              cancel();
              const button = event.currentTarget;
              if (!compact && event.pointerType === "mouse" && !active) timer.current = window.setTimeout(() => open(button), 105);
            }} onPointerLeave={cancel}
            onKeyDown={event => {
              if (event.key === "ArrowRight" && row.children) { event.preventDefault(); event.stopPropagation(); open(event.currentTarget, true); }
            }} onClick={event => row.choose ? row.choose() : open(event.currentTarget, compact || event.detail === 0)}>
            {row.checked && <span aria-hidden="true"><Icon name="check" size={12} /></span>}<span>{row.label}</span>{row.children && <i aria-hidden="true"><Icon name="chevronRight" size={12} /></i>}
          </button>;
        })}
      </div>
    </div>)}
  </div>;
}
