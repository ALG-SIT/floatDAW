import { readFileSync } from "node:fs";
import ts from "typescript";
import { expect, it } from "vitest";

it("places the toolbar directly in the full-width shell, not in a resizable pane", () => {
  const source = ts.createSourceFile("App.tsx", readFileSync(new URL("./App.tsx", import.meta.url), "utf8"), ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  let parentTag: string | undefined;
  const visit = (node: ts.Node) => {
    if (ts.isJsxElement(node) && node.openingElement.attributes.properties.some(prop => ts.isJsxAttribute(prop) && prop.name.getText(source) === "className" && prop.initializer && ts.isStringLiteral(prop.initializer) && prop.initializer.text === "workspace-toolbar")) {
      if (ts.isJsxElement(node.parent)) parentTag = node.parent.openingElement.tagName.getText(source);
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  expect(parentTag).toBe("main");
});
