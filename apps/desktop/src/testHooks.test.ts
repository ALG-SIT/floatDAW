import { resolveConfig } from "vite";
import { afterEach, describe, expect, it, vi } from "vitest";
import { frontendDeliveryFrozen, installTestHooks, testHooksEnabled } from "./testHooks";

describe("test-only projection delivery gate", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("freezes snapshots only when test hooks are compiled in and delivery is disabled", () => {
    vi.stubGlobal("__FLOAT_TEST_HOOKS__", true);
    vi.stubGlobal("window", {});
    expect(testHooksEnabled()).toBe(true);
    const hooks = installTestHooks(() => {});
    expect(hooks).toBeDefined();
    hooks!.setEventDelivery(false);
    expect(frontendDeliveryFrozen()).toBe(true);
    hooks!.reset();
    expect(frontendDeliveryFrozen()).toBe(false);
  });

  it("compiles the delivery gate out of the production Vite build", async () => {
    const config = await resolveConfig(
      { configFile: "vite.config.ts", mode: "production" },
      "build",
    );
    expect(config.define?.__FLOAT_TEST_HOOKS__).toBe("false");
  });
});
