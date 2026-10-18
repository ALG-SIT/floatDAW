// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { handleNativeTextEdit } from "./nativeTextEdit";

afterEach(() => { document.body.replaceChildren(); vi.restoreAllMocks(); });

describe("native text undo routing", () => {
  it("uses the focused search field in whichever window owns this document", () => {
    document.execCommand = vi.fn(() => true);
    const search = document.createElement("input");
    search.type = "search";
    document.body.append(search);
    search.focus();
    expect(handleNativeTextEdit("edit.undo")).toBe(true);
    expect(document.execCommand).toHaveBeenCalledWith("undo");
    expect(handleNativeTextEdit("edit.redo")).toBe(true);
    expect(document.execCommand).toHaveBeenCalledWith("redo");
    expect(handleNativeTextEdit("project.save")).toBe(false);
  });

  it("leaves project undo available when a non-text control is focused", () => {
    document.execCommand = vi.fn(() => true);
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    document.body.append(checkbox);
    checkbox.focus();
    expect(handleNativeTextEdit("edit.undo")).toBe(false);
    expect(document.execCommand).not.toHaveBeenCalled();
  });

  it("handles multiline text and contenteditable areas", () => {
    document.execCommand = vi.fn(() => true);
    const area = document.createElement("textarea");
    document.body.append(area);
    area.focus();
    expect(handleNativeTextEdit("edit.undo")).toBe(true);
    const editable = document.createElement("div");
    editable.contentEditable = "true";
    editable.setAttribute("contenteditable", "true");
    editable.tabIndex = 0;
    document.body.append(editable);
    editable.focus();
    expect(handleNativeTextEdit("edit.redo")).toBe(true);
  });
});
