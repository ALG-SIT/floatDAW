import { describe, expect, it } from "vitest";
import { pluginVendorGroup, splitPluginVendor } from "./pluginVendor";

describe("splitPluginVendor", () => {
  it("最初の「:」でメーカーと製品に分ける", () => {
    expect(splitPluginVendor("Apple: AUDelay")).toEqual({ vendor: "Apple", product: "AUDelay" });
    expect(splitPluginVendor("Native Instruments: Kontakt: Multi")).toEqual({ vendor: "Native Instruments", product: "Kontakt: Multi" });
  });
  it("区切りがなければメーカー無し", () => {
    expect(splitPluginVendor("Kontakt")).toEqual({ vendor: null, product: "Kontakt" });
    expect(pluginVendorGroup("Kontakt", "その他")).toBe("その他");
    expect(pluginVendorGroup("Apple: AUDelay", "その他")).toBe("Apple");
  });
  it("片側が空の「:」はメーカー無しとして扱う", () => {
    expect(splitPluginVendor(": Foo").vendor).toBeNull();
    expect(splitPluginVendor("Foo:").vendor).toBeNull();
  });
});
