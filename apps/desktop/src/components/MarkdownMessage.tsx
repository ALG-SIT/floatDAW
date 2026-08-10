import type { ElementType, ReactNode } from "react";

interface MarkdownMessageProps {
  children: string;
}

function safeHref(value: string): string | null {
  const href = value.trim();
  if (/^(https?:|mailto:|#)/i.test(href)) return href;
  return null;
}

function findClosing(text: string, marker: string, start: number): number {
  return text.indexOf(marker, start + marker.length);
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
    } else if (text.startsWith("**", cursor) || text.startsWith("__", cursor)) {
      marker = text.slice(cursor, cursor + 2);
      kind = "strong";
    } else if (text.startsWith("~~", cursor)) {
      marker = "~~";
      kind = "strike";
    } else if (at === "*" || at === "_") {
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

    const heading = line.match(/^\s*(#{1,6})\s+(.+?)\s*#*\s*$/);
    if (heading) {
      const level = heading[1].length;
      const headingTags: ElementType[] = ["h1", "h2", "h3", "h4", "h5", "h6"];
      const Heading = headingTags[level - 1];
      blocks.push(<Heading key={`block-${key++}`}>{renderInline(heading[2], `heading-${key}`)}</Heading>);
      index += 1;
      continue;
    }

    if (/^\s*(---+|\*\*\*+|___+)\s*$/.test(line)) {
      blocks.push(<hr key={`block-${key++}`} />);
      index += 1;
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
    const ordered = line.match(/^\s*\d+[.)]\s+(.+)$/);
    if (unordered || ordered) {
      const items: string[] = [];
      const pattern = ordered ? /^\s*\d+[.)]\s+(.+)$/ : /^\s*[-*+]\s+(.+)$/;
      while (index < lines.length) {
        const item = lines[index].match(pattern);
        if (!item) break;
        items.push(item[1]);
        index += 1;
      }
      const List = ordered ? "ol" : "ul";
      blocks.push(
        <List key={`block-${key++}`}>
          {items.map((item, itemIndex) => <li key={`${key}-${itemIndex}`}>{renderInline(item, `item-${key}-${itemIndex}`)}</li>)}
        </List>,
      );
      continue;
    }

    const paragraph: string[] = [line];
    index += 1;
    while (index < lines.length && lines[index].trim() && !isBlockStart(lines[index])) {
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
