import { describe, expect, it } from "vitest";
import { buildImportStages, completedFileCount } from "./importProgress";

describe("buildImportStages", () => {
  it("keeps earlier stages done, marks the running one and leaves the rest pending", () => {
    const items = buildImportStages("resample");
    expect(items.map((item) => item.stage)).toEqual(["validate", "read", "decode", "resample", "write_proxy", "publish", "peaks"]);
    expect(items.map((item) => item.status)).toEqual(["done", "done", "done", "current", "pending", "pending", "pending"]);
  });
  it("finishes every stage on done", () => {
    expect(buildImportStages("done").every((item) => item.status === "done")).toBe(true);
  });
  it("starts nothing for unknown or failed stages", () => {
    expect(buildImportStages("failed").every((item) => item.status === "pending")).toBe(true);
    expect(buildImportStages(undefined).every((item) => item.status === "pending")).toBe(true);
  });
  it("counts finished files", () => {
    expect(completedFileCount(1)).toBe(0);
    expect(completedFileCount(3)).toBe(2);
  });
});
