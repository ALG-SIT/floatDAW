import { describe, expect, it } from "vitest";
import { renderToString } from "react-dom/server";
import { AudioEventHistory } from "./AudioEventHistory";

describe("AudioEventHistory", () => {
  it("renders nothing when there are no audio events", () => {
    expect(renderToString(<AudioEventHistory events={[]} />)).toBe("");
  });

  it("shows a chevron toggle with the event count, popover closed by default", () => {
    const html = renderToString(<AudioEventHistory events={["xrun at 1.2s", "device changed"]} />);
    expect(html).toContain("audio-event-toggle");
    expect(html).toContain('data-icon="chevronUp"');
    expect(html).toContain("2");
    expect(html).toContain('aria-expanded="false"');
    expect(html).not.toContain("role=\"region\"");
  });
});
