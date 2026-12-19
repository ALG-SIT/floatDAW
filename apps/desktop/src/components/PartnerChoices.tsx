import { useEffect, useRef, useState, type ReactNode } from "react";
import { useI18n } from "../i18n";
import type { AcpConfig, AcpModel } from "../acp";
import { Icon } from "./Icon";
import "./partner-redesign.css";

const levels = ["low", "medium", "high", "xhigh"];
const suffix = /(?:\s*\((low|medium|high|xhigh)\)|-(low|medium|high|xhigh))$/i;
const labels = new Map(
  Object.entries({
    none: "オフ",
    on: "オン",
    minimal: "最小",
    low: "低",
    medium: "中",
    high: "高",
    xhigh: "特高",
    max: "最大",
    ultra: "超高",
    default: "既定",
  }),
);
const hints = new Map(
  Object.entries({
    "read-only": "読み取りのみを許可します",
    "workspace-write": "作業フォルダー内の編集を許可します",
    agent: "実行内容を自動で審査します",
    "agent-full-access": "ファイル操作とコマンド実行を許可します",
    default: "操作の前に許可を求めます",
    acceptEdits: "ファイル編集を自動で許可します",
    plan: "編集せずに計画を立てます",
    auto: "エージェントが許可を判断します",
    bypassPermissions: "個別の許可を求めずに実行します",
    auto_edit: "ファイル編集を自動で許可します",
    yolo: "すべての操作を自動で許可します",
  }),
);
const permissions = new Map(
  Object.entries({
    "read-only": "読み取りのみ",
    "workspace-write": "作業場所のみ",
    agent: "自動審査",
    "agent-full-access": "フルアクセス",
    default: "毎回確認",
    acceptEdits: "編集は自動",
    plan: "計画",
    auto: "自動",
    bypassPermissions: "フルアクセス",
    auto_edit: "編集は自動",
    yolo: "すべて自動",
    ask: "毎回確認",
    edits: "編集は自動",
    all: "すべて許可",
  }),
);
export function modelFamilies(model: AcpModel) {
  const items = model.options.map((item) => {
    const match = item.name.match(suffix) ?? item.value.match(suffix);
    const level = (match?.[1] ?? match?.[2])?.toLowerCase();
    const family = level
      ? `${item.group ?? item.value.split("/").slice(0, -1).join("/")}:${item.value.match(suffix) ? item.value.replace(suffix, "") : item.name.replace(suffix, "")}`
      : item.value;
    return { ...item, level, family };
  });
  const selected = items.find((item) => item.value === model.current);
  const families = new Map<string, typeof items>();
  for (const item of items) families.set(item.family, [...(families.get(item.family) ?? []), item]);
  const options = Array.from(families.values(), (group) => {
    const item = group.find((o) => o.level === selected?.level) ?? group[0];
    return group.length > 1 ? { ...item, name: item.name.replace(suffix, "") } : item;
  });
  const variants = selected?.level ? families.get(selected.family) : undefined;
  const effort =
    variants && variants.length > 1
      ? {
          ...model,
          options: variants
            .map((item) => ({ value: item.value, name: item.level! }))
            .sort((a, b) => levels.indexOf(a.name) - levels.indexOf(b.name)),
        }
      : null;
  return { options, effort };
}
function Mark({ provider }: { provider: string }) {
  return (
    <svg
      width="15"
      height="15"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      aria-hidden="true"
    >
      {/claude|anthropic/i.test(provider) ? (
        <path stroke="#d96e52" strokeLinecap="round" d="M12 3v18M3 12h18M5.6 5.6l12.8 12.8M18.4 5.6 5.6 18.4" />
      ) : /gemini|antigravity/i.test(provider) ? (
        <path fill="#7694ed" stroke="none" d="M12 0Q13 11 24 12Q13 13 12 24Q11 13 0 12Q11 11 12 0" />
      ) : provider === "OpenCode" ? (
        <path d="M4 3h16v18H4zM9 8h6v8H9z" />
      ) : (
        <>
          <circle cx="12" cy="12" r="8" />
          <path d="M12 4v16M5 8l14 8M5 16l14-8" />
        </>
      )}
    </svg>
  );
}
export function PartnerChoices({
  provider,
  model,
  configs,
  disabled,
  onModel,
  onConfig,
  onNew,
  onDisconnect,
  onOpen,
  children,
  launch,
}: {
  provider: string;
  model: AcpModel | null;
  configs: AcpConfig[];
  disabled: boolean;
  onModel: (value: string) => void;
  onConfig: (id: string, value: string) => void;
  onNew?: () => void;
  /** Offered as a menu item when the connection can be closed from here (ACP). */
  onDisconnect?: () => void;
  onOpen?: (open: boolean) => void;
  children?: ReactNode;
  launch?: { current: string; change: (value: string) => void };
}) {
  const { language, t } = useI18n();
  const ja = language === "ja";
  const [query, setQuery] = useState("");
  const root = useRef<HTMLDetailsElement>(null);
  useEffect(() => {
    const close = (event: PointerEvent) => {
      if (root.current && event.target instanceof Node && !root.current.contains(event.target))
        root.current.open = false;
    };
    document.addEventListener("pointerdown", close);
    return () => document.removeEventListener("pointerdown", close);
  }, []);
  const control = configs.find((c) => ["thought_level", "reasoning"].includes(c.category));
  const families = !control && model ? modelFamilies(model) : null;
  const effort = control ?? families?.effort;
  const options = families?.options ?? model?.options ?? [];
  const current = options.find((item) => item.value === model?.current)?.name || model?.current || provider;
  const mode =
    configs.find((c) => c.category === "permission") ?? (!launch && configs.find((c) => c.category === "mode"));
  const other = configs.filter((c) => c !== control && c !== mode);
  const policy: AcpModel | undefined = launch
    ? {
        id: "launch",
        current: launch.current,
        options: [
          { value: "default", name: ja ? "既定" : "Default" },
          { value: "ask", name: "Ask" },
          { value: "edits", name: "Auto edit" },
          { value: "all", name: "Allow all" },
        ],
      }
    : mode || undefined;
  const chosen = policy?.options.find((item) => item.value === policy.current);
  const modeName = (item: { value: string; name: string }) =>
    ja && !(launch && item.value === "default") ? (permissions.get(item.value) ?? item.name) : item.name;
  const nonDefault = chosen && chosen.value !== ({ Codex: "agent", "Claude Agent": "auto" }[provider] ?? "default");
  const levelName = (item: { value: string; name: string }) =>
    ja ? (labels.get(control ? item.value : item.name) ?? item.name) : item.name;
  const index = effort?.options.findIndex((o) => o.value === effort.current) ?? -1;
  const groups = new Map<string, AcpModel["options"]>();
  for (const item of options) {
    const group = item.group || (item.value.includes("/") ? item.value.split("/")[0] : "");
    if (!`${group} ${item.name} ${item.value}`.toLowerCase().includes(query.trim().toLowerCase())) continue;
    if (!groups.has(group)) groups.set(group, []);
    groups.get(group)?.push(item);
  }
  const change = (value: string) => (control ? onConfig(control.id, value) : onModel(value));
  return (
    <>
      <button
        type="button"
        className="partner-plus"
        disabled={disabled || !onNew}
        aria-label={t("aiP.newChat")}
        onClick={onNew}
      >
        <Icon name="plus" size={17} />
      </button>
      <details
        className="acp-config-menu partner-model-picker"
        ref={root}
        onToggle={(event) => {
          setQuery("");
          onOpen?.(event.currentTarget.open);
        }}
        onKeyDown={(event) => {
          event.stopPropagation();
          if (event.key === "Escape") {
            event.preventDefault();
            event.currentTarget.open = false;
            event.currentTarget.querySelector("summary")?.focus();
          }
          if (event.key === "Enter" && event.target instanceof HTMLInputElement) event.preventDefault();
        }}
      >
        <summary role="button" className="partner-model-trigger" aria-label={t("partF.switch")} title={current}>
          <Mark provider={provider} />
          <span>{current}</span>
          {effort && index >= 0 && <small>{levelName(effort.options[index])}</small>}
          {nonDefault && <small>{modeName(chosen)}</small>}
          <Icon name="chevronDown" size={12} />
        </summary>
        <div className="acp-config-popover partner-model-popover">
          <b>{t("acp.model")}</b>
          {options.length > 5 && (
            <input
              type="search"
              aria-label={ja ? "モデルを検索" : "Search models"}
              placeholder={ja ? "モデルを検索" : "Search models"}
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
          )}
          <div className="model-list">
            {Array.from(groups, ([group, items]) => (
              <div key={group}>
                {group && <small>{group}</small>}
                {items.map((item) => (
                  <button
                    type="button"
                    className="partner-model-option"
                    key={item.value}
                    title={item.value}
                    disabled={disabled}
                    aria-pressed={item.value === model?.current}
                    onClick={() => onModel(item.value)}
                  >
                    <Mark provider={provider} />
                    <span>{item.name}</span>
                    {item.value === model?.current && <Icon name="check" size={14} />}
                  </button>
                ))}
              </div>
            ))}
            {query && !groups.size && t("partF.noModels")}
          </div>
          <b>
            {ja ? "推論の強さ" : "Reasoning effort"}
            {effort && index >= 0 && <output>{levelName(effort.options[index])}</output>}
          </b>
          {effort ? (
            <div className="effort-rail">
              <input
                type="range"
                aria-label={control?.name || (ja ? "推論の強さ" : "Reasoning effort")}
                aria-valuetext={index >= 0 ? levelName(effort.options[index]) : undefined}
                min={0}
                max={effort.options.length - 1}
                step={1}
                value={index}
                disabled={disabled}
                onChange={(event) => change(effort.options[event.target.valueAsNumber].value)}
              />
              <div>
                {effort.options.map((item) => (
                  <button
                    type="button"
                    key={item.value}
                    disabled={disabled}
                    aria-pressed={item.value === effort.current}
                    onClick={() => change(item.value)}
                  >
                    {levelName(item)}
                  </button>
                ))}
              </div>
            </div>
          ) : (
            <small>{ja ? "このモデルでは調整できません" : "Not adjustable for this model"}</small>
          )}
          {policy && (
            <>
              <b>{ja ? "権限" : "Permissions"}</b>
              <div className="policy-list">
                {policy.options.map((item) => (
                  <button
                    type="button"
                    key={item.value}
                    aria-pressed={item.value === policy.current}
                    disabled={disabled}
                    onClick={() => {
                      if (launch) launch.change(item.value);
                      else onConfig(policy.id, item.value);
                    }}
                  >
                    {modeName(item)}
                  </button>
                ))}
              </div>
              <small>
                {launch
                  ? ja
                    ? "変更時にOpenCodeを再起動します"
                    : "Changes restart OpenCode"
                  : (ja && hints.get(chosen?.value ?? "")) || chosen?.description || chosen?.name}
              </small>
            </>
          )}
          {!!other.length && (
            <details>
              <summary>{ja ? "その他の設定" : "Other settings"}</summary>
              {other.map((item) => (
                <label key={item.id}>
                  {item.name}
                  <select
                    disabled={disabled}
                    value={item.current}
                    onChange={(event) => onConfig(item.id, event.target.value)}
                  >
                    {item.options.map((o) => (
                      <option key={o.value} value={o.value}>
                        {o.name}
                      </option>
                    ))}
                  </select>
                </label>
              ))}
            </details>
          )}
          {children}
          <small>{ja ? "選んだ設定は次の会話にも引き継ぎます" : "Selections carry over to new conversations."}</small>
          {onNew && (
            <button
              className="partner-model-option"
              type="button"
              disabled={disabled}
              onClick={() => {
                if (root.current) root.current.open = false;
                onNew();
              }}
            >
              {t("aiP.otherNew")}
            </button>
          )}
          {onDisconnect && (
            <button
              className="partner-model-option"
              type="button"
              disabled={disabled}
              onClick={() => {
                if (root.current) root.current.open = false;
                onDisconnect();
              }}
            >
              {t("acp.disconnect")}
            </button>
          )}
        </div>
      </details>
    </>
  );
}
