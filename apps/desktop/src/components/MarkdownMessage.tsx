import type { ElementType, ReactNode } from "react";

interface MarkdownMessageProps {
  children: string;
}

function safeHref(value: string): string | null {
  const href = value.trim();
  if (/^(https?:|mailto:|#)/i.test(href)) return href;
  return null;
}

function isWordChar(ch: string | undefined): boolean {
  return Boolean(ch && /[\p{L}\p{N}]/u.test(ch));
}

function findClosing(text: string, marker: string, start: number): number {
  let pos = start + marker.length;
  while (pos < text.length) {
    const idx = text.indexOf(marker, pos);
    if (idx === -1) return -1;
    if ((marker === "_" || marker === "__") && isWordChar(text[idx + marker.length])) {
      pos = idx + 1;
      continue;
    }
    return idx;
  }
  return -1;
}

function isTableRow(line: string): boolean {
  const trimmed = line.trim();
  return trimmed.includes("|") && !trimmed.startsWith("```") && trimmed.replace(/\|/g, "").trim().length > 0;
}

function isTableSeparator(line: string): boolean {
  const trimmed = line.trim();
  if (!trimmed.includes("|")) return false;
  const cells = splitTableRow(trimmed);
  return cells.length > 0 && cells.every((cell) => /^:?-{2,}:?$/.test(cell.trim()));
}

function splitTableRow(line: string): string[] {
  const trimmed = line.trim();
  const cells: string[] = [];
  let cell = "";
  let cursor = 0;
  while (cursor < trimmed.length) {
    const ch = trimmed[cursor];
    if (ch === "\\" && cursor + 1 < trimmed.length) {
      const next = trimmed[cursor + 1];
      cell += next === "|" ? next : ch + next;
      cursor += 2;
      continue;
    }
    if (ch === "`") {
      let end = cursor;
      while (trimmed[end] === "`") end += 1;
      const marker = trimmed.slice(cursor, end);
      const close = trimmed.indexOf(marker, end);
      if (close !== -1) {
        cell += trimmed.slice(cursor, close + marker.length).replace(/\\\|/g, "|");
        cursor = close + marker.length;
        continue;
      }
    }
    if (ch === "|") {
      cells.push(cell.trim());
      cell = "";
    } else {
      cell += ch;
    }
    cursor += 1;
  }
  cells.push(cell.trim());
  if (trimmed.startsWith("|") && cells[0] === "") cells.shift();
  if (trimmed.endsWith("|") && cells[cells.length - 1] === "") cells.pop();
  return cells;
}

function renderInline(text: string, keyPrefix: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  let cursor = 0;
  let textStart = 0;
  let key = 0;

  const pushText = (end: number) => {
    if (end > textStart) nodes.push(text.slice(textStart, end));
  };

  while (cursor < text.length) {
    const at = text[cursor];
    let marker = "";
    let kind: "code" | "link" | "strong" | "emphasis" | "strike" | null = null;

    if (at === "`") {
      marker = "`";
      kind = "code";
    } else if (text.startsWith("**", cursor) || (text.startsWith("__", cursor) && !isWordChar(text[cursor - 1]))) {
      marker = text.slice(cursor, cursor + 2);
      kind = "strong";
    } else if (text.startsWith("~~", cursor)) {
      marker = "~~";
      kind = "strike";
    } else if (at === "*" || (at === "_" && !isWordChar(text[cursor - 1]))) {
      marker = at;
      kind = "emphasis";
    } else if (at === "[") {
      const labelEnd = text.indexOf("](", cursor + 1);
      if (labelEnd !== -1) {
        const urlEnd = text.indexOf(")", labelEnd + 2);
        if (urlEnd !== -1) {
          pushText(cursor);
          const label = text.slice(cursor + 1, labelEnd);
          const href = safeHref(text.slice(labelEnd + 2, urlEnd));
          nodes.push(href ? (
            <a key={`${keyPrefix}-${key++}`} href={href} target="_blank" rel="noreferrer">
              {renderInline(label, `${keyPrefix}-link`)}
            </a>
          ) : renderInline(label, `${keyPrefix}-invalid-link`));
          cursor = urlEnd + 1;
          textStart = cursor;
          continue;
        }
      }
    }

    if (!kind) {
      cursor += 1;
      continue;
    }

    const close = findClosing(text, marker, cursor);
    if (close <= cursor + marker.length || (kind === "emphasis" && /\s/.test(text[cursor + 1] ?? ""))) {
      cursor += marker.length;
      continue;
    }

    pushText(cursor);
    const content = text.slice(cursor + marker.length, close);
    const elementKey = `${keyPrefix}-${key++}`;
    if (kind === "code") nodes.push(<code key={elementKey}>{content}</code>);
    else if (kind === "strong") nodes.push(<strong key={elementKey}>{renderInline(content, elementKey)}</strong>);
    else if (kind === "strike") nodes.push(<del key={elementKey}>{renderInline(content, elementKey)}</del>);
    else nodes.push(<em key={elementKey}>{renderInline(content, elementKey)}</em>);
    cursor = close + marker.length;
    textStart = cursor;
  }

  pushText(text.length);
  return nodes;
}

function isBlockStart(line: string): boolean {
  return /^\s*(#{1,6})\s+/.test(line)
    || /^\s*```/.test(line)
    || /^\s*>/.test(line)
    || /^\s*[-*+]\s+/.test(line)
    || /^\s*\d+[.)]\s+/.test(line)
    || /^\s*(---+|\*\*\*+|___+)\s*$/.test(line);
}

export function MarkdownMessage({ children }: MarkdownMessageProps) {
  const lines = children.replace(/\r\n?/g, "\n").split("\n");
  const blocks: ReactNode[] = [];
  let index = 0;
  let key = 0;

  while (index < lines.length) {
    const line = lines[index];
    if (!line.trim()) {
      index += 1;
      continue;
    }

    const fence = line.match(/^\s*```\s*([\w+-]*)\s*$/);
    if (fence) {
      const codeLines: string[] = [];
      index += 1;
      while (index < lines.length && !/^\s*```\s*$/.test(lines[index])) {
        codeLines.push(lines[index]);
        index += 1;
      }
      if (index < lines.length) index += 1;
      blocks.push(
        <pre key={`block-${key++}`}>
          <code className={fence[1] ? `language-${fence[1]}` : undefined}>{codeLines.join("\n")}</code>
        </pre>,
      );
      continue;
    }

    const heading = line.match(/^\s*(#{1,6})\s+(.+?)\s*$/);
    if (heading) {
      const level = heading[1].length;
      const headingTags: ElementType[] = ["h1", "h2", "h3", "h4", "h5", "h6"];
      const Heading = headingTags[level - 1];
      blocks.push(<Heading key={`block-${key++}`}>{renderInline(heading[2].replace(/\s+#+$/, ""), `heading-${key}`)}</Heading>);
      index += 1;
      continue;
    }

    if (/^\s*(---+|\*\*\*+|___+)\s*$/.test(line)) {
      blocks.push(<hr key={`block-${key++}`} />);
      index += 1;
      continue;
    }

    if (isTableRow(line) && index + 1 < lines.length && isTableSeparator(lines[index + 1])) {
      const headers = splitTableRow(line);
      index += 2;
      const rows: string[][] = [];
      while (index < lines.length && isTableRow(lines[index]) && !isTableSeparator(lines[index])) {
        rows.push(splitTableRow(lines[index]));
        index += 1;
      }
      const tableKey = key++;
      blocks.push(
        <table key={`block-${tableKey}`} className="markdown-table">
          <thead>
            <tr>
              {headers.map((header, colIdx) => (
                <th key={`th-${tableKey}-${colIdx}`}>{renderInline(header, `th-${tableKey}-${colIdx}`)}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((row, rowIdx) => (
              <tr key={`tr-${tableKey}-${rowIdx}`}>
                {headers.map((_, colIdx) => (
                  <td key={`td-${tableKey}-${rowIdx}-${colIdx}`}>
                    {renderInline(row[colIdx] ?? "", `td-${tableKey}-${rowIdx}-${colIdx}`)}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>,
      );
      continue;
    }

    if (/^\s*>/.test(line)) {
      const quoteLines: string[] = [];
      while (index < lines.length && /^\s*>/.test(lines[index])) {
        quoteLines.push(lines[index].replace(/^\s*>\s?/, ""));
        index += 1;
      }
      blocks.push(<blockquote key={`block-${key++}`}>{renderInline(quoteLines.join("\n"), `quote-${key}`)}</blockquote>);
      continue;
    }

    const unordered = line.match(/^\s*[-*+]\s+(.+)$/);
    const ordered = line.match(/^\s*(\d+)[.)]\s+(.+)$/);
    if (unordered || ordered) {
      const items: string[] = [];
      const startNum = ordered ? Number.parseInt(ordered[1], 10) : 1;
      const pattern = ordered ? /^\s*\d+[.)]\s+(.+)$/ : /^\s*[-*+]\s+(.+)$/;
      while (index < lines.length) {
        const item = lines[index].match(pattern);
        if (!item) break;
        items.push(item[1]);
        index += 1;
      }
      const List = ordered ? "ol" : "ul";
      blocks.push(
        <List key={`block-${key++}`} {...(ordered && startNum !== 1 ? { start: startNum } : {})}>
          {items.map((item, itemIndex) => <li key={`${key}-${itemIndex}`}>{renderInline(item, `item-${key}-${itemIndex}`)}</li>)}
        </List>,
      );
      continue;
    }

    const paragraph: string[] = [line];
    index += 1;
    while (
      index < lines.length
      && lines[index].trim()
      && !isBlockStart(lines[index])
      && !(isTableRow(lines[index]) && index + 1 < lines.length && isTableSeparator(lines[index + 1]))
    ) {
      paragraph.push(lines[index]);
      index += 1;
    }
    blocks.push(
      <p key={`block-${key++}`}>
        {paragraph.flatMap((part, partIndex) => partIndex === 0
          ? renderInline(part, `paragraph-${key}`)
          : [<br key={`paragraph-${key}-${partIndex}`} />, ...renderInline(part, `paragraph-${key}-${partIndex}`)])}
      </p>,
    );
  }

  return <div className="markdown-message">{blocks}</div>;
}
