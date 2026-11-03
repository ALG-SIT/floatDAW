import { readFileSync } from "node:fs";
import ts from "typescript";
import { describe, expect, it } from "vitest";
import { velocityColor } from "./velocityColor";

describe("velocityColor", () => {
  it("keeps the fixed palette outside the per-call function body", () => {
    const source = ts.createSourceFile("velocityColor.ts", readFileSync(new URL("./velocityColor.ts", import.meta.url), "utf8"), ts.ScriptTarget.Latest, true);
    const fn = source.statements.find((node): node is ts.FunctionDeclaration => ts.isFunctionDeclaration(node) && node.name?.text === "velocityColor");
    expect(fn?.body).toBeDefined();
    const palettes: ts.ArrayLiteralExpression[] = [];
    const visit = (node: ts.Node) => {
      if (ts.isArrayLiteralExpression(node) && node.elements.some((element) =>
        ts.isObjectLiteralExpression(element) && element.properties.some((property) =>
          ts.isPropertyAssignment(property) && property.name.getText(source) === "rgb"))) palettes.push(node);
      ts.forEachChild(node, visit);
    };
    visit(fn!.body!);
    expect(palettes, "palette literals inside velocityColor").toHaveLength(0);
  });
  it("maps low to cool and high to warm colors with interpolation", () => {
    expect(velocityColor(0)).toBe("rgb(55, 120, 190)");
    expect(velocityColor(64)).toBe("rgb(230, 196, 55)");
    expect(velocityColor(127)).toBe("rgb(225, 65, 45)");
    expect(velocityColor(32)).toBe("rgb(68, 165, 125)");
  });
  it("preserves the original interpolation for MIDI values and edge cases", () => {
    const stops = [
      { at: 0, rgb: [55, 120, 190] }, { at: 32, rgb: [68, 165, 125] },
      { at: 64, rgb: [230, 196, 55] }, { at: 96, rgb: [235, 125, 45] },
      { at: 127, rgb: [225, 65, 45] },
    ];
    const original = (velocity: number) => {
      const value = Math.max(0, Math.min(127, Number.isFinite(velocity) ? velocity : 0));
      const end = stops.findIndex((stop) => stop.at >= value);
      const upper = stops[Math.max(0, end)];
      const lower = stops[Math.max(0, end - 1)];
      const amount = upper.at === lower.at ? 0 : (value - lower.at) / (upper.at - lower.at);
      return `rgb(${lower.rgb.map((channel, index) => Math.round(channel + (upper.rgb[index] - channel) * amount)).join(", ")})`;
    };
    for (const value of [...Array.from({ length: 128 }, (_, i) => i), -1, 128, 0.5, 31.5, 63.5, 95.5, 126.5, NaN, Infinity, -Infinity]) {
      expect(velocityColor(value), `velocity ${value}`).toBe(original(value));
    }
  });
  it("clamps values at MIDI boundaries", () => {
    expect(velocityColor(-1)).toBe(velocityColor(0));
    expect(velocityColor(128)).toBe(velocityColor(127));
  });
});
