import { describe, expect, it } from "vitest";
import React from "react";
import { renderToString } from "react-dom/server";
import { PluginHealthIndicator } from "./App";
import type { PluginHealthView } from "./types";

describe("PluginHealthIndicator", () => {
  it("renders correctly for available status without clamp", () => {
    const healthEntry: PluginHealthView = {
      instance_id: "test-id",
      status: "available",
      latency_clamped: false,
      raw_latency: 0,
    };
    const html = renderToString(<PluginHealthIndicator healthEntry={healthEntry} />);
    expect(html).toContain("plugin-health available");
    expect(html).not.toContain("clamped");
    expect(html).toContain("Available");
    expect(html).toContain("running");
  });

  it("renders warning and raw latency when latency is clamped", () => {
    const healthEntry: PluginHealthView = {
      instance_id: "test-id",
      status: "available",
      latency_clamped: true,
      raw_latency: 5000,
    };
    const html = renderToString(<PluginHealthIndicator healthEntry={healthEntry} />);
    expect(html).toContain("plugin-health available clamped");
    expect(html).toContain("Available");
    expect(html).toContain("running");
    expect(html).toContain("Warning: 報告 latency 5000 samples / 補償上限 4096 samples");
  });

  it("renders correct detail for other statuses", () => {
    const healthEntry: PluginHealthView = {
      instance_id: "test-id",
      status: "crashed",
      latency_clamped: false,
      raw_latency: 0,
    };
    const html = renderToString(<PluginHealthIndicator healthEntry={healthEntry} />);
    expect(html).toContain("plugin-health crashed");
    expect(html).toContain("Not responding");
    expect(html).toContain("crashed or hung");
  });
});
