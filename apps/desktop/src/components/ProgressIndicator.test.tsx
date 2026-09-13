// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { ProgressIndicator } from "./ProgressIndicator";

describe("ProgressIndicator", () => {
  function render(value?: number, variant: "ring" | "bar" = "ring") {
    const container = document.createElement("div");
    container.innerHTML = renderToStaticMarkup(<ProgressIndicator label="Import audio" value={value} variant={variant} />);
    return container.querySelector('[role="progressbar"]')!;
  }
  it.each([undefined, NaN, Infinity])("does not invent a percentage for %s", value => {
    const progress = render(value);
    expect(progress.hasAttribute("aria-valuenow")).toBe(false);
    expect(progress.classList.contains("is-indeterminate")).toBe(true);
    expect(progress.getAttribute("aria-label")).toBe("Import audio");
  });
  it.each(["ring", "bar"] as const)("exposes backend progress for %s without changing geometry", variant => {
    const waiting = render(undefined, variant);
    const running = render(.42, variant);
    expect(running.getAttribute("aria-valuenow")).toBe("42");
    expect(waiting.classList.contains(`progress-${variant}`)).toBe(true);
    expect(running.classList.contains(`progress-${variant}`)).toBe(true);
  });
  it.each([[-.3, "0"], [1.2, "100"]] as const)("bounds a finite fraction %s", (value, expected) => {
    expect(render(value).getAttribute("aria-valuenow")).toBe(expected);
  });
});
