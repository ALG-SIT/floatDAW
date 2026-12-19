import { useState } from "react";
import { useI18n } from "../i18n";
import type { AcpPermission } from "../acp";
import { Icon } from "./Icon";

const actions = new Map(
  Object.entries({
    allow_once: "今回だけ許可",
    allow_always: "常に許可",
    reject_once: "拒否",
    reject_always: "今後も拒否",
  }),
);
const headings = new Map(Object.entries({ execute: "コマンドを実行", edit: "ファイルを編集", read: "ファイルを読む" }));
function changes(before: string, after: string) {
  const a = before.split("\n"),
    b = after.split("\n");
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start++;
  while (a.length > start && b.length > start && a.at(-1) === b.at(-1)) {
    a.pop();
    b.pop();
  }
  return [
    ...(before ? a.slice(start).map((line) => `− ${line}`) : []),
    ...(after ? b.slice(start).map((line) => `+ ${line}`) : []),
  ];
}
export function AcpPermissionCard({
  item,
  answer,
}: {
  item: AcpPermission;
  answer: (id: string, receipt: string) => Promise<void>;
}) {
  const { language, t } = useI18n();
  const ja = language === "ja";
  const [pending, setPending] = useState(false);
  const title = (ja && headings.get(item.kind)) || item.title || t("acp.permission");
  return (
    <section className="acp-permission" aria-label={t("acp.permission")}>
      <strong>
        <Icon name={item.kind === "execute" ? "terminal" : item.kind === "edit" ? "draw" : "folderOpen"} size={16} />
        {title}
      </strong>
      {item.title &&
        title !== item.title &&
        item.title !== item.command &&
        !item.locations.includes(item.title) &&
        !item.diffs.some((d) => d.path === item.title) && <small>{item.title}</small>}
      {item.description && <p>{item.description}</p>}
      {item.command && <pre>{item.command}</pre>}
      {item.diffs.map((diff, i) => (
        <div key={i}>
          {diff.path}
          <pre>
            {changes(diff.before, diff.after).map((line, j) => (
              <span key={j} data-add={line.startsWith("+")}>
                {line}
                {"\n"}
              </span>
            ))}
          </pre>
        </div>
      ))}
      {item.locations.map((path) => (
        <small key={path}>{path}</small>
      ))}
      {item.extra.length > 0 && (
        <details className="acp-permission-extra" open={!item.command && !item.diffs.length}>
          <summary>{ja ? "その他の入力" : "Other input"}</summary>
          <dl>
            {item.extra.map((field) => (
              <div key={field.key}>
                <dt>{field.key}</dt>
                <dd>
                  <pre>{field.value}</pre>
                </dd>
              </div>
            ))}
          </dl>
        </details>
      )}
      {!item.command && !item.diffs.length && !item.description && !item.locations.length && !item.extra.length && (
        <p>{ja ? "エージェントが詳細を送っていません" : "The agent sent no details."}</p>
      )}
      <div className="acp-actions">
        {item.options.map((option) => {
          const label = (ja && actions.get(option.kind ?? "")) || option.name;
          return (
            <button
              type="button"
              disabled={pending}
              data-kind={option.kind}
              key={option.id}
              onClick={() => {
                setPending(true);
                void answer(option.id, ja ? `${label}しました` : `Selected: ${label}`).finally(() => setPending(false));
              }}
            >
              {label}
            </button>
          );
        })}
      </div>
    </section>
  );
}
