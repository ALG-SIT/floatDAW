import { describe, expect, it } from "vitest";
import { renderToString } from "react-dom/server";
import { MarkdownMessage } from "./MarkdownMessage";

describe("MarkdownMessage", () => {
  it("renders common markdown blocks and inline formatting", () => {
    const html = renderToString(
      <MarkdownMessage>{"# Heading\n\n- **bold** item\n- `code`\n\n> quoted\n\n```ts\nconst answer = 42;\n```"}</MarkdownMessage>,
    );
    expect(html).toContain("<h1>Heading</h1>");
    expect(html).toContain("<strong>bold</strong>");
    expect(html).toContain("<code>code</code>");
    expect(html).toContain("<blockquote>quoted</blockquote>");
    expect(html).toContain("language-ts");
    expect(html).toContain("const answer = 42;");
  });

  it("does not create unsafe links or raw HTML", () => {
    const html = renderToString(
      <MarkdownMessage>{`[safe](https://example.com) [unsafe](javascript:alert(1)) <script>alert(1)</script>`}</MarkdownMessage>,
    );
    expect(html).toContain('href="https://example.com"');
    expect(html).not.toContain("javascript:");
    expect(html).not.toContain("<script>");
    expect(html).toContain("&lt;script&gt;alert(1)&lt;/script&gt;");
  });
});
