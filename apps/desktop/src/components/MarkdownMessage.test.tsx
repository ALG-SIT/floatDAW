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

  it("preserves snake_case identifiers without mangling into italics", () => {
    const html = renderToString(
      <MarkdownMessage>{"Updated set_track_mix and create_midi_part with _real emphasis_ here."}</MarkdownMessage>,
    );
    expect(html).toContain("set_track_mix");
    expect(html).toContain("create_midi_part");
    expect(html).toContain("<em>real emphasis</em>");
    expect(html).not.toContain("<em>track</em>");
  });

  it("renders markdown tables and ordered list start numbers", () => {
    const html = renderToString(
      <MarkdownMessage>{"| Track | Gain |\n| --- | --- |\n| Drums | -3.0 dB |\n\n3. Third step\n4. Fourth step"}</MarkdownMessage>,
    );
    expect(html).toContain('<table class="markdown-table">');
    expect(html).toContain("<th>Track</th>");
    expect(html).toContain("<td>Drums</td>");
    expect(html).toContain('<ol start="3">');
  });

  it("keeps literal pipes and code inside table cells", () => {
    const html = renderToString(
      <MarkdownMessage>{"| Pattern | Meaning |\n| --- | --- |\n| a\\|b | Either |\n| `c|d` | Code |"}</MarkdownMessage>,
    );
    expect(html).toContain("<td>a|b</td><td>Either</td>");
    expect(html).toContain("<td><code>c|d</code></td><td>Code</td>");
  });

  it("preserves musical sharps in headings and strips spaced closing hashes", () => {
    const html = renderToString(<MarkdownMessage>{"## Key C#\n## Lead F# ##"}</MarkdownMessage>);
    expect(html).toContain("<h2>Key C#</h2>");
    expect(html).toContain("<h2>Lead F#</h2>");
  });
});
