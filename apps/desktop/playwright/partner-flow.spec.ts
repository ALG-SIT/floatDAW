import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";
import { openContextPanel } from "./workspaceHelpers";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

async function runPaletteAction(page: import("@playwright/test").Page, command: string) {
  await page.getByRole("button", { name: "Commands", exact: true }).click();
  const palette = page.locator(".command-palette");
  await palette.getByRole("combobox").fill(command);
  await palette.getByRole("option", { name: new RegExp(command) }).click();
}

for (const provider of ["gemini", "chatgpt_plan"] as const) {
  test(`sends the first ${provider} message without a second confirmation`, async ({ page }) => {
    await installTauriFixture(page);
    await page.addInitScript((provider) => {
      const internals = window.__TAURI_INTERNALS__!;
      const original = internals.invoke.bind(internals);
      internals.invoke = ((command, args, options) => {
        if (command === "get_app_settings") {
          return original<object>(command, args, options).then(settings => ({
            ...settings,
            ai: { provider, model: "fixture" },
          }));
        }
        if (command === "chat_ai") {
          window.dispatchEvent(new CustomEvent("test-chat-ai", { detail: args }));
          return Promise.reject(new Error("Test transport stopped before network"));
        }
        return original(command, args, options);
      }) as typeof internals.invoke;
      window.addEventListener("test-chat-ai", event => {
        document.documentElement.dataset.chatAi = JSON.stringify((event as CustomEvent).detail);
      });
    }, provider);
    await page.goto("/");
    await page.getByRole("button", { name: /^Empty project/ }).click();
    await openContextPanel(page);
    const input = page.locator(".ai-chat-composer textarea");
    await input.fill("First message");
    await input.press("Enter");
    await expect(page.locator("html")).toHaveAttribute("data-chat-ai", /First message/);
    const payload = JSON.parse((await page.locator("html").getAttribute("data-chat-ai"))!);
    expect(payload).toMatchObject({ provider, model: "fixture" });
    await expect(page.getByRole("dialog", { name: "Cloud context consent" })).toHaveCount(0);
  });
}

test("keeps the one-screen conversation and composer reachable through waiting, retry, and long replies", async ({ page }, testInfo) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__! as unknown as {
      invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>;
      transformCallback: (callback: (message: unknown) => void) => number;
    };
    const original = internals.invoke.bind(internals);
    const callbacks = new Map<number, (message: unknown) => void>();
    const eventHandlers = new Map<string, (message: unknown) => void>();
    (window as unknown as { __PARTNER_TEST_PROGRESS__: (payload: Record<string, unknown>) => void; __PARTNER_TEST_REQUEST_ID__: string }).__PARTNER_TEST_PROGRESS__ = payload => {
      eventHandlers.get("float://ai-progress")?.({ event: "float://ai-progress", id: 1, payload });
    };
    const originalTransformCallback = internals.transformCallback.bind(internals);
    internals.transformCallback = (callback) => {
      const id = originalTransformCallback(callback);
      callbacks.set(id, callback);
      return id;
    };
    let attempt = 0;
    internals.invoke = async (command, args = {}) => {
      if (command === "get_app_settings") return { ...await original(command, args) as object, ai: { provider: "ollama", model: "fixture" } };
      if (command === "plugin:event|listen") {
        const event = String(args.event);
        const handler = Number(args.handler);
        const callback = callbacks.get(handler);
        if (callback) eventHandlers.set(event, callback);
        return handler;
      }
      if (command === "chat_ai") {
        attempt++;
        const requestId = String(args.requestId);
        (window as unknown as { __PARTNER_TEST_REQUEST_ID__: string }).__PARTNER_TEST_REQUEST_ID__ = requestId;
        eventHandlers.get("float://ai-progress")?.({ event: "float://ai-progress", id: 1, payload: {
          request_id: requestId,
          stage: "partner_plan_updated",
          plan: [
            { text: "Measure kick and bass overlap", status: "in_progress" },
            { text: "Adjust the low end", status: "pending" },
          ],
          summary: "Check the frequency balance before changing levels.",
        } });
        await new Promise<void>(resolve => window.addEventListener("finish-test-reply", () => resolve(), { once: true }));
        if (attempt === 1) throw new Error("timeout");
        return {
          response: { text: "## Mix notes\n\n" + "Detailed explanation.\n\n".repeat(50) + "Final recommendation.", proposed_batch: null },
          route: { mode: "answer_only", project_summary: false, selection_detail: false, timeline_structure: false, plugin_catalog: false, action_catalog: false, command_schema: false, source: "llm", reason: "Fixture route", confidence: null },
          proposal_status: "not_requested",
          validation_errors: [],
          plan_artifacts: [],
        };
      }
      if (command === "agent_call") {
        const payload = args as { method: string };
        switch (payload.method) {
          case "list_production_sessions": return [];
          case "list_production_skills": return [{ id: "production", name: "Production", description: "Shared production workflow", version: "1.0.0", child_skill_ids: [], content_hash: "fixture" }];
          case "get_project_overview": return { revision: 0, sample_rate: 48_000, length_samples: 96_000 };
          case "read_production_skill": return { summary: { id: "production", version: "1.0.0" }, content: "# Production workflow\n\nFixture workflow." };
          default: throw new Error(`Unexpected agent_call: ${payload.method}`);
        }
      }
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await openContextPanel(page);

  const composer = page.locator(".ai-chat-composer");
  const pane = page.locator(".partner-panel");
  const input = composer.locator("textarea");
  const expectComposerInsidePane = async () => {
    const [composerBox, paneBox] = await Promise.all([composer.boundingBox(), pane.boundingBox()]);
    expect(composerBox).not.toBeNull();
    expect(paneBox).not.toBeNull();
    expect(composerBox!.y).toBeGreaterThanOrEqual(paneBox!.y);
    expect(composerBox!.y + composerBox!.height).toBeLessThanOrEqual(paneBox!.y + paneBox!.height);
  };
  await input.fill("IME composition");
  // WebKit delivers compositionend and the confirming keydown in separate tasks, so yield between them.
  await input.evaluate(async (textarea) => {
    const nextTask = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
    textarea.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
    textarea.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "確定" }));
    await nextTask();
    textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", keyCode: 13, bubbles: true }));
    textarea.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", keyCode: 13, bubbles: true }));
  });
  await expect(page.locator(".ai-magic-wait")).toHaveCount(0);
  await expect(page.locator(".role-user")).toHaveCount(0);
  await input.evaluate((textarea) => {
    textarea.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
    textarea.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "確定" }));
    textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", keyCode: 229, bubbles: true }));
    textarea.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", keyCode: 229, bubbles: true }));
  });
  await expect(page.locator(".ai-magic-wait")).toHaveCount(0);
  await input.evaluate((textarea) => {
    textarea.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
    textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "2", keyCode: 50, isComposing: true, bubbles: true }));
    textarea.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "2" }));
    textarea.dispatchEvent(new KeyboardEvent("keyup", { key: "2", keyCode: 50, bubbles: true }));
    textarea.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
    textarea.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "候補" }));
    document.body.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
  });
  await expect(page.locator(".ai-magic-wait")).toHaveCount(0);
  // Past the confirmation window, an Enter after compositionend is an intentional send.
  await input.evaluate(async (textarea) => {
    const wait = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
    textarea.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
    textarea.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "確定" }));
    await wait(150);
    textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", keyCode: 13, bubbles: true }));
    textarea.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", keyCode: 13, bubbles: true }));
  });
  await expect(page.locator(".ai-magic-wait")).toBeVisible();
  await expect(page.locator(".role-user")).toHaveCount(1);
  await input.fill("Explain the mix");
  await input.press("Enter");
  await expect(page.locator(".ai-magic-wait")).toBeVisible();
  await expect(page.locator(".ai-magic-wave span")).toHaveCount(7);
  await expect(page.locator(".partner-live-plan")).toContainText("Measure kick and bass overlap");
  await expect(page.locator(".partner-decision-summary")).toContainText("Check the frequency balance");
  await expectComposerInsidePane();
  const scroller = pane.locator(".chat-messages-list");
  const largePlan = Array.from({ length: 12 }, (_, index) => ({
    text: `Step ${index + 1}: inspect the current balance, confirm the relevant tracks, and choose a safe adjustment. `.repeat(2),
    status: index === 0 ? "in_progress" as const : "pending" as const,
  }));
  await page.evaluate((plan) => {
    const testWindow = window as unknown as {
      __PARTNER_TEST_PROGRESS__: (payload: Record<string, unknown>) => void;
      __PARTNER_TEST_REQUEST_ID__: string;
    };
    testWindow.__PARTNER_TEST_PROGRESS__({
      request_id: testWindow.__PARTNER_TEST_REQUEST_ID__,
      stage: "partner_plan_updated",
      plan,
      summary: "Review the full plan before changing levels.",
    });
  }, largePlan);
  await expect(page.locator(".partner-live-plan")).toContainText("Step 12:");
  await expect.poll(() => scroller.evaluate(node => node.scrollHeight - node.clientHeight - node.scrollTop)).toBeLessThan(24);
  await scroller.evaluate(node => { node.scrollTop = 40; node.dispatchEvent(new Event("scroll")); });
  await page.evaluate((plan) => {
    const testWindow = window as unknown as {
      __PARTNER_TEST_PROGRESS__: (payload: Record<string, unknown>) => void;
      __PARTNER_TEST_REQUEST_ID__: string;
    };
    testWindow.__PARTNER_TEST_PROGRESS__({
      request_id: testWindow.__PARTNER_TEST_REQUEST_ID__,
      stage: "partner_plan_updated",
      plan: plan.map((step, index) => ({ ...step, text: `Updated ${step.text}` , status: index === 1 ? "in_progress" : "pending" })),
      summary: "The current step changed while the earlier message was open.",
    });
  }, largePlan);
  await expect.poll(() => scroller.evaluate(node => node.scrollTop)).toBe(40);
  await page.evaluate(() => {
    const testWindow = window as unknown as {
      __PARTNER_TEST_PROGRESS__: (payload: Record<string, unknown>) => void;
      __PARTNER_TEST_REQUEST_ID__: string;
    };
    testWindow.__PARTNER_TEST_PROGRESS__({
      request_id: testWindow.__PARTNER_TEST_REQUEST_ID__,
      stage: "measure_mix",
      summary: "Measured the bass balance before changing levels.",
    });
  });
  await expect(page.locator(".partner-decision-summary")).toContainText("Measured the bass balance");
  await page.evaluate(() => {
    const testWindow = window as unknown as {
      __PARTNER_TEST_PROGRESS__: (payload: Record<string, unknown>) => void;
      __PARTNER_TEST_REQUEST_ID__: string;
    };
    testWindow.__PARTNER_TEST_PROGRESS__({
      request_id: testWindow.__PARTNER_TEST_REQUEST_ID__,
      stage: "validation",
    });
  });
  await expect(page.locator(".partner-decision-summary")).toContainText("Measured the bass balance");
  await page.evaluate(() => {
    const testWindow = window as unknown as {
      __PARTNER_TEST_PROGRESS__: (payload: Record<string, unknown>) => void;
      __PARTNER_TEST_REQUEST_ID__: string;
    };
    testWindow.__PARTNER_TEST_PROGRESS__({
      request_id: testWindow.__PARTNER_TEST_REQUEST_ID__,
      stage: "partner_plan_updated",
      plan: [{ text: "Recheck the updated balance", status: "in_progress" }],
    });
  });
  await expect(page.locator(".partner-live-plan")).toContainText("Recheck the updated balance");
  await expect(page.locator(".partner-live-plan")).not.toContainText("Measure kick and bass overlap");
  await expect(page.locator(".partner-decision-summary")).toHaveCount(0);
  await page.screenshot({ path: testInfo.outputPath("partner-wait.png") });

  await page.evaluate(() => window.dispatchEvent(new Event("finish-test-reply")));
  await expect(page.locator(".chat-messages-list [role=alert]")).toBeVisible();
  await expectComposerInsidePane();
  await page.locator(".ai-error-container button").click();
  await expect(page.locator(".ai-magic-wait")).toBeVisible();
  await expect(page.locator(".role-user")).toHaveCount(1);
  await page.evaluate(() => window.dispatchEvent(new Event("finish-test-reply")));
  await expect(page.locator(".role-model")).toContainText("Final recommendation.");
  await expect(pane.locator(".ai-route-details, .ai-plan-artifacts")).toHaveCount(0);
  await input.fill("Follow up");
  await input.press("Enter");
  await expect(page.locator(".ai-magic-wait")).toBeVisible();
  const scroll = pane.locator(".chat-messages-list");
  await scroll.evaluate(node => { node.scrollTop = 50; node.dispatchEvent(new Event("scroll")); });
  await page.locator(".context-tabs").getByRole("tab", { name: "History", exact: true }).click();
  await expect(page.locator(".ai-pane")).toBeVisible();
  await page.locator(".context-tabs").getByRole("tab", { name: "Partner", exact: true }).click();
  await expect(page.locator(".ai-magic-wait")).toBeVisible();
  await expect.poll(() => scroll.evaluate(node => node.scrollTop)).toBe(50);
  await expectComposerInsidePane();
  await page.evaluate(() => window.dispatchEvent(new Event("finish-test-reply")));
  await expect(page.locator(".ai-magic-wait")).toHaveCount(0);
  await expectComposerInsidePane();
  await expect(page.locator(".role-model h2").first()).toHaveText("Mix notes");

  await scroll.evaluate(node => { node.scrollTop = node.scrollHeight; });
  await expect(composer).toBeInViewport();
  await page.screenshot({ path: testInfo.outputPath("partner-long-reply.png") });
});

test("docks the context sidebar beside the editor at compact and wide desktop sizes", async ({ page }, testInfo) => {
  await installTauriFixture(page);
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();

  const toggle = page.locator(".context-toggle");
  const pane = page.locator(".ai-pane");
  const editor = page.locator(".editor-pane");
  const assertNoOverlap = async (width: number, height: number, screenshot: string) => {
    await page.setViewportSize({ width, height });
    if (!(await pane.isVisible())) await openContextPanel(page);
    await expect(toggle).toBeVisible();
    await pane.getByRole("tab", { name: "Partner", exact: true }).click();
    const [paneBox, editorBox, timelineBox, composerBox] = await Promise.all([
      pane.boundingBox(), editor.boundingBox(), editor.locator(".timeline-section").boundingBox(), pane.locator(".aiP-chooser").boundingBox(),
    ]);
    expect(paneBox).not.toBeNull();
    expect(editorBox).not.toBeNull();
    expect(timelineBox).not.toBeNull();
    expect(composerBox).not.toBeNull();
    expect(editorBox!.x + editorBox!.width).toBeLessThanOrEqual(paneBox!.x);
    expect(timelineBox!.x + timelineBox!.width).toBeLessThanOrEqual(paneBox!.x);
    expect(composerBox!.y).toBeGreaterThanOrEqual(paneBox!.y);
    expect(composerBox!.y + composerBox!.height).toBeLessThanOrEqual(paneBox!.y + paneBox!.height);

    const resize = page.locator(".resizer-right");
    const previousWidth = Number(await resize.getAttribute("aria-valuenow"));
    await resize.focus();
    await resize.press("ArrowLeft");
    await expect(resize).toHaveAttribute("aria-valuenow", String(previousWidth + 10));
    await expect.poll(async () => (await pane.boundingBox())!.width).toBeGreaterThan(paneBox!.width);
    await resize.evaluate(element => element.blur());
    await page.screenshot({ path: testInfo.outputPath(screenshot) });
  };

  await assertNoOverlap(1280, 800, "partner-sidebar-1280x800.png");
  await toggle.click();
  await expect(pane).toBeHidden();
  const closedEditor = await editor.boundingBox();
  expect(closedEditor).not.toBeNull();
  expect(closedEditor!.x).toBe(8);
  expect(closedEditor!.x + closedEditor!.width).toBe(1272);
  await assertNoOverlap(1920, 1200, "partner-sidebar-1920x1200.png");
});

test("clamps the stored context width to the viewport and restores it on a wider window", async ({ page }) => {
  await installTauriFixture(page);
  await page.setViewportSize({ width: 1920, height: 1000 });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  const pane = page.locator(".ai-pane");
  const editor = page.locator(".editor-pane");
  await openContextPanel(page);

  const separator = page.locator(".resizer-right");
  const separatorBox = await separator.boundingBox();
  expect(separatorBox).not.toBeNull();
  await page.mouse.move(separatorBox!.x + separatorBox!.width / 2, separatorBox!.y + 100);
  await page.mouse.down();
  // The workspace island ends 8px inside the viewport; measure the dock from
  // that content edge rather than the browser window edge.
  await page.mouse.move(1920 - 8 - 600 - 4, separatorBox!.y + 100);
  await page.mouse.up();
  await expect(separator).toHaveAttribute("aria-valuenow", "600");
  expect(await page.evaluate(() => localStorage.getItem("float-context-width"))).toBe("600");

  await page.setViewportSize({ width: 960, height: 800 });
  await expect(pane).toBeHidden();
  // At compact widths the Browser and Context Dock share one slot. Reveal the dock
  // explicitly so this assertion measures its compact clamp rather than a hidden splitter.
  if (!(await pane.isVisible())) await openContextPanel(page);
  await expect(pane).toBeVisible();
  await expect(separator).toHaveAttribute("aria-valuenow", "432");
  await expect(separator).toHaveAttribute("aria-valuemax", "432");
  const [narrowPane, narrowEditor] = await Promise.all([pane.boundingBox(), editor.boundingBox()]);
  expect(narrowPane).not.toBeNull();
  expect(narrowEditor).not.toBeNull();
  expect(narrowPane!.width).toBeLessThanOrEqual(432);
  expect(narrowEditor!.width).toBeGreaterThanOrEqual(504);
  expect(narrowEditor!.x + narrowEditor!.width).toBeLessThanOrEqual(narrowPane!.x);

  await separator.focus();
  await separator.press("ArrowLeft");
  await expect(separator).toHaveAttribute("aria-valuenow", "432");
  expect(await page.evaluate(() => localStorage.getItem("float-context-width"))).toBe("600");
  const narrowSeparatorBox = await separator.boundingBox();
  expect(narrowSeparatorBox).not.toBeNull();
  await page.mouse.move(narrowSeparatorBox!.x + narrowSeparatorBox!.width / 2, narrowSeparatorBox!.y + 100);
  await page.mouse.down();
  await page.mouse.move(narrowSeparatorBox!.x - 10, narrowSeparatorBox!.y + 100);
  await page.mouse.up();
  await expect(separator).toHaveAttribute("aria-valuenow", "432");
  expect(await page.evaluate(() => localStorage.getItem("float-context-width"))).toBe("600");

  await page.locator(".context-toggle").click();
  await expect(pane).toBeHidden();
  await page.setViewportSize({ width: 1920, height: 1000 });
  await openContextPanel(page);
  await expect(pane).toBeVisible();
  await expect(separator).toHaveAttribute("aria-valuenow", "600");
  await expect(separator).toHaveAttribute("aria-valuemax", "600");
  await expect.poll(async () => (await pane.boundingBox())!.width).toBeGreaterThan(590);

  await page.setViewportSize({ width: 960, height: 800 });
  await expect(separator).toHaveAttribute("aria-valuenow", "432");
  await expect(separator).toHaveAttribute("aria-valuemax", "432");
  await separator.focus();
  await separator.press("ArrowRight");
  await expect(separator).toHaveAttribute("aria-valuenow", "422");
  expect(await page.evaluate(() => localStorage.getItem("float-context-width"))).toBe("422");
  await page.setViewportSize({ width: 1920, height: 1000 });
  await expect(separator).toHaveAttribute("aria-valuenow", "422");
});

test("embedded Library preserves the saved context width when the viewport is constrained", async ({ page }) => {
  await installTauriFixture(page);
  await page.setViewportSize({ width: 1400, height: 900 });
  await page.addInitScript(() => {
    localStorage.setItem("float-browser-width", "400");
    localStorage.setItem("float-context-width", "600");
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await openContextPanel(page);
  if (!(await page.locator(".browser-pane").isVisible())) {
    await runPaletteAction(page, "Show Library Browser");
  }

  const pane = page.locator(".ai-pane");
  const separator = page.locator(".resizer-right");
  await expect(pane).toBeVisible();
  await expect(page.locator(".browser-pane")).toBeVisible();
  await expect(separator).toHaveAttribute("aria-valuenow", "464");
  await expect(separator).toHaveAttribute("aria-valuemax", "464");
  expect(await page.evaluate(() => localStorage.getItem("float-context-width"))).toBe("600");

  const [browserBox, editorBox, paneBox] = await Promise.all([
    page.locator(".browser-pane").boundingBox(), page.locator(".editor-pane").boundingBox(), pane.boundingBox(),
  ]);
  expect(browserBox).not.toBeNull(); expect(editorBox).not.toBeNull(); expect(paneBox).not.toBeNull();
  expect(browserBox!.x + browserBox!.width).toBeLessThanOrEqual(editorBox!.x);
  expect(editorBox!.x + editorBox!.width).toBeLessThanOrEqual(paneBox!.x);
  expect(editorBox!.width).toBeGreaterThanOrEqual(504);

  await separator.focus();
  await separator.press("ArrowLeft");
  await expect(separator).toHaveAttribute("aria-valuenow", "464");
  expect(await page.evaluate(() => localStorage.getItem("float-context-width"))).toBe("600");

  const box = await separator.boundingBox();
  expect(box).not.toBeNull();
  await page.mouse.move(box!.x + box!.width / 2, box!.y + 100);
  await page.mouse.down();
  await page.mouse.move(box!.x - 10, box!.y + 100);
  await page.mouse.up();
  await expect(separator).toHaveAttribute("aria-valuenow", "464");
  expect(await page.evaluate(() => localStorage.getItem("float-context-width"))).toBe("600");
});

test("command-palette Library opens without reserving the hidden context dock at compact widths", async ({ page }) => {
  await installTauriFixture(page);
  await page.setViewportSize({ width: 960, height: 800 });
  await page.goto("/");
  const emptyProjectButton = page.getByRole("button", { name: /^Empty project/ });
  await expect(emptyProjectButton).toBeVisible();
  await emptyProjectButton.click();

  const contextPane = page.locator(".ai-pane");
  if (!(await contextPane.isVisible())) await openContextPanel(page);
  await expect(page.locator(".context-toggle")).toBeVisible();
  await expect(contextPane).toBeVisible();
  const editor = page.locator(".editor-pane");
  const editorBeforeLibrary = (await editor.boundingBox())!.width;

  await runPaletteAction(page, "Show Library Browser");

  await expect(contextPane).toBeHidden();
  await expect(page.locator(".resizer-right")).toBeHidden();
  await expect(page.locator(".browser-pane")).toBeVisible();
  await expect.poll(async () => (await editor.boundingBox())!.width).toBeGreaterThan(editorBeforeLibrary);
  const editorBox = await editor.boundingBox();
  expect(editorBox).not.toBeNull();
  expect(editorBox!.width).toBeGreaterThanOrEqual(520);

  await runPaletteAction(page, "Hide Library Browser");
  await expect(page.locator(".browser-pane")).toBeHidden();
  await openContextPanel(page);
  await expect(contextPane).toBeVisible();
  await expect(page.locator(".resizer-right")).toBeVisible();
});

test("keeps History and Analysis content scrollable inside the context dock", async ({ page }) => {
  const prior_history = Array.from({ length: 32 }, (_, index) => ({
    history_entry_id: index + 1,
    revision: index + 1,
    actor: "user" as const,
    label: `Earlier edit ${index}`,
    command_kinds: ["set_track_param"],
    timestamp: index + 1,
  }));
  await installTauriFixture(page, { prior_history });
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    window.__TAURI_INTERNALS__!.invoke = async (command, args = {}) => {
      if (command === "analyze_project") {
        const state = (await original("query_state", {})) as { revision: number };
        return {
          revision: state.revision,
          range: { start_sample: 0, end_sample: 480_000 },
          project_end_sample: 480_000,
          truncated: false,
          fidelity: { status: "full" },
          analysis: {
            sample_rate: 48_000,
            channels: 2,
            frames: 480_000,
            loudness: { integrated_lufs: -9.2, max_short_term_lufs: -7.5, true_peak_dbtp: 0.4 },
            spectrum: { bands: { low_db: -12, low_mid_db: -18, mid_db: -22, high_mid_db: -28, high_db: -36 }, centroid_hz: 1800, crest_factor_db: 9.5 },
            diagnostics: { silence: [], clipping: [{ start_frame: 96_000, end_frame: 96_010 }] },
          },
          stereo: { correlation: 0.62, width_db: -8.1 },
        };
      }
      return original(command, args);
    };
  });
  await page.setViewportSize({ width: 960, height: 800 });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  const pane = await openContextPanel(page);

  await pane.getByRole("tab", { name: "History", exact: true }).click();
  const historyPanel = page.locator("#context-panel-history");
  await expect(historyPanel).toBeVisible();
  await expect(historyPanel).toHaveCSS("overflow-y", "auto");
  await historyPanel.getByRole("button", { name: /^Earlier sessions/ }).click();
  await historyPanel.evaluate(node => { node.scrollTop = node.scrollHeight; });
  await expect(historyPanel.getByText("Earlier edit 31")).toBeInViewport();

  await pane.getByRole("tab", { name: "Analysis", exact: true }).click();
  const analysisPanel = page.locator("#context-panel-analysis");
  await expect(analysisPanel).toBeVisible();
  await analysisPanel.locator(".analysis-run").click();
  await expect(analysisPanel.locator(".analysis-charts > section").first()).toBeVisible();
  await expect(analysisPanel).toHaveCSS("overflow-y", "auto");
  await analysisPanel.evaluate(node => { node.scrollTop = node.scrollHeight; });
  await expect(analysisPanel.locator(".analysis-charts > section").last()).toBeInViewport();
});

test("lists external proposals compactly with no production forms and keeps setup reachable without an AI provider", async ({ page }, testInfo) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    const draft = {
      draft_id: "draft-fixture",
      session_id: "external-session",
      label: "Chorus balance proposal",
      base_revision: 0,
      destructive: false,
      diff: { changes: [] },
      created_at_ms: 1,
      expires_at_ms: 9999999999999,
      status: "pending",
      execution_status: "preview_available",
      plan: [
        { command_index: 0, action_id: "set_track_param", label: "Raise chorus level", enabled: true },
        { command_index: 1, action_id: "set_track_param", label: "Widen chorus", enabled: false },
      ],
      scope_summary: "Project",
      strength: 1,
    };
    (window as unknown as { __PARTNER_TEST_CAPTURE__: Record<string, unknown> }).__PARTNER_TEST_CAPTURE__ = {};
    window.__TAURI_INTERNALS__!.invoke = async (command, args = {}) => {
      if (command === "list_drafts") return [draft];
      if (command === "get_app_settings") return { ...await original(command, args) as object, ai: { provider: null, model: null } };
      if (command === "agent_call") throw new Error(`Unexpected agent_call: ${(args as { method: string }).method}`);
      if (command === "edit_draft_plan") {
        (window as unknown as { __PARTNER_TEST_CAPTURE__: Record<string, unknown> }).__PARTNER_TEST_CAPTURE__.editDraftPlan = args;
        return null;
      }
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await openContextPanel(page);

  const pane = page.locator(".partner-panel");
  const composer = pane.locator(".ai-chat-composer");
  await expect(composer).toBeHidden();
  await expect(pane.getByText("Choose how to connect your AI Partner.")).toBeVisible();
  await expect(pane.locator(".aiP-setup-row")).toHaveCount(5);
  // The conversation is the only surface: no production/skills sections or goal/constraint forms.
  await expect(pane.getByTestId("partner-production-details")).toHaveCount(0);
  await expect(pane.getByTestId("partner-proposals-details")).toHaveCount(0);
  await expect(pane.getByText("Production skills")).toHaveCount(0);
  await expect(pane.locator(".partner-content-scroll textarea")).toHaveCount(0);

  const card = pane.locator('.partner-orphan-drafts [data-proposal-id="draft-fixture"]');
  await expect(card).toBeVisible();
  await expect(card).not.toContainText("external");
  const plan = card.locator(".ai-plan-editor");
  await expect(plan).toBeHidden();
  await expect(card.getByRole("button", { name: "Adopt" })).toBeVisible();
  await card.locator(".proposal-more > summary").click();
  const choices = plan.getByRole("checkbox");
  await expect(choices).toHaveCount(2);
  await choices.nth(0).uncheck();
  await choices.nth(1).check();
  await plan.getByRole("button", { name: "Update and revalidate plan" }).click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { __PARTNER_TEST_CAPTURE__: { editDraftPlan?: { enabledCommandIndices?: number[] } } }).__PARTNER_TEST_CAPTURE__.editDraftPlan?.enabledCommandIndices)).toEqual([1]);

  const scroll = pane.locator(".partner-content-scroll");
  await scroll.evaluate(node => { node.scrollTop = node.scrollHeight; });
  const setup = pane.locator(".aiP-chooser");
  await expect(setup).toBeInViewport();
  const [setupBox, paneBox] = await Promise.all([setup.boundingBox(), pane.boundingBox()]);
  expect(setupBox!.y + setupBox!.height).toBeLessThanOrEqual(paneBox!.y + paneBox!.height);
  await page.screenshot({ path: testInfo.outputPath("partner-proposal-expanded.png") });
});

test("each Partner turn shows the brief it derived and its alternatives inline, adoptable from the chat", async ({ page }, testInfo) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    const session = { session_id: "session-a", revision: 2, goal: "Write a chorus", constraints: ["130 BPM", "Keep the drums"], plan: ["Write chords", "Balance the mix"], skill_versions: {}, records: [] };
    const branch = {
      branch_id: "branch-a", revision: 1, session_id: "session-a", base_revision: 0,
      batch: { label: "Chorus ideas", commands: [] },
      changes: [
        { change_id: "pad", label: "Add pad track", depends_on: [], command_indices: [0], references: [], produces: [] },
        { change_id: "chords", label: "Write pad chords", depends_on: ["pad"], command_indices: [1], references: [], produces: [] },
      ],
    };
    const result = (text: string, sessionId?: string) => ({
      response: { text, proposed_batch: null },
      route: { mode: "answer_only", project_summary: false, selection_detail: false, timeline_structure: false, plugin_catalog: false, action_catalog: false, command_schema: false, source: "llm", reason: "Fixture route", confidence: null },
      proposal_status: "not_requested",
      validation_errors: [],
      plan_artifacts: sessionId ? [{ stage: "production_session", status: "completed", content: { session_id: sessionId } }] : [],
    });
    const capture = (window as unknown as { __PARTNER_TEST_CAPTURE__: Record<string, unknown> }).__PARTNER_TEST_CAPTURE__ = {};
    window.__TAURI_INTERNALS__!.invoke = async (command, args = {}) => {
      if (command === "get_app_settings") return { ...await original(command, args) as object, ai: { provider: "ollama", model: "fixture" } };
      if (command === "chat_ai") {
        const messages = (args as { messages: Array<{ role: string; content: string }> }).messages;
        const prompt = messages.at(-1)?.content ?? "";
        if (prompt === "Write a chorus at 130 BPM and keep the drums") return result("Here are two chorus ideas.", "session-a");
        if (prompt === "What key is this?") return result("It is in A minor.");
        throw new Error(`Unexpected prompt: ${prompt}`);
      }
      if (command === "agent_call") {
        const payload = args as { method: string; params?: Record<string, unknown> };
        switch (payload.method) {
          case "get_production_session": return session;
          case "list_work_branches": return [branch];
          case "get_work_branch": return branch;
          case "merge_work_branch": capture.merge = payload.params; return {};
          default: throw new Error(`Unexpected agent_call: ${payload.method}`);
        }
      }
      return original(command, args);
    };
  });

  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await openContextPanel(page);
  const pane = page.locator(".partner-panel");
  const prompt = pane.locator(".ai-chat-composer textarea");

  await expect(pane.locator(".partner-suggestion")).toHaveCount(0);
  await prompt.fill("Add an eight-bar chorus");

  await prompt.fill("Write a chorus at 130 BPM and keep the drums");
  await prompt.press("Enter");
  const reply = pane.locator(".role-model").last();
  await expect(reply).toContainText("Here are two chorus ideas.");
  const work = reply.getByTestId("partner-work");
  await expect(work).toBeVisible();
  // The derived brief is no longer shown (ADR-0110 作業中の表示); only the alternatives are.
  await expect(work.locator(".partner-work-brief")).toHaveCount(0);
  await expect(reply.locator(".ai-route-details, .ai-plan-artifacts")).toHaveCount(0);

  const boxes = work.getByRole("checkbox");
  await expect(boxes).toHaveCount(2);
  await expect(work.getByRole("button", { name: "Apply 2 changes" })).toBeEnabled();
  await page.screenshot({ path: testInfo.outputPath("partner-turn-work.png") });

  await page.locator(".context-tabs").getByRole("tab", { name: "History", exact: true }).click();
  await page.locator(".context-tabs").getByRole("tab", { name: "Partner", exact: true }).click();
  await expect(pane.locator(".role-model").last().getByTestId("partner-work")).toBeVisible();

  await pane.locator(".role-model").last().getByRole("button", { name: "Apply 2 changes" }).click();
  await expect(pane.locator(".role-model").last()).toContainText("Applied");
  await expect.poll(() => page.evaluate(() => (window as unknown as { __PARTNER_TEST_CAPTURE__: { merge?: { change_ids?: string[] } } }).__PARTNER_TEST_CAPTURE__.merge?.change_ids)).toEqual(["pad", "chords"]);

  await prompt.fill("What key is this?");
  await prompt.press("Enter");
  await expect(pane.locator(".role-model").last()).toContainText("It is in A minor.");
  await expect(pane.locator(".role-model").last().getByTestId("partner-work")).toHaveCount(0);
});

test("shows a Japanese UI fallback message when the classifier has no response language", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const internals = window.__TAURI_INTERNALS__!;
    const original = internals.invoke.bind(internals);
    internals.invoke = async (command, args = {}) => {
      if (command === "get_app_settings") {
        const settings = await original(command, args) as { general: object; ai: object };
        return { ...settings, general: { ...settings.general, language: "ja" }, ai: { ...settings.ai, provider: "ollama", model: "fixture" } };
      }
      if (command === "chat_ai") {
        return {
          response: { text: "I couldn't classify this request safely. Check the model connection and try again.", proposed_batch: null },
          route: {
            mode: "ask_clarifying_question",
            project_summary: false,
            selection_detail: false,
            timeline_structure: false,
            plugin_catalog: false,
            action_catalog: false,
            command_schema: false,
            source: "fallback",
            reason: "clarification_router_context_limit",
            confidence: null,
          },
          proposal_status: "not_requested",
          validation_errors: [],
          plan_artifacts: [],
        };
      }
      return original(command, args);
    };
  });

  await page.goto("/");
  await page.getByRole("button", { name: /^空のプロジェクト/ }).click();
  await openContextPanel(page);
  const input = page.locator(".ai-chat-composer textarea");
  await input.fill("続けてください");
  await input.press("Enter");

  const answer = page.locator(".role-model").last();
  await expect(answer).toContainText("会話が長くなりました。新しいチャットで依頼してください。");
  await expect(answer).not.toContainText("Check the model connection");
});


test("switches model from the composer without clearing the dialogue or sending selection context", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let model = "qwen3:30b";
    window.__TAURI_INTERNALS__!.invoke = async (command, args = {}) => {
      if (command === "get_app_settings") {
        const settings = await original(command, args) as import("../src/types").AppSettings;
        return { ...settings, ai: { ...settings.ai, provider: "ollama", model, endpoint: "http://127.0.0.1:11434" } };
      }
      if (command === "list_ai_models") return [{ id: "qwen3:30b" }, { id: "qwen3:8b" }];
      if (command === "set_app_settings") {
        const settings = (args as { settings: import("../src/types").AppSettings }).settings;
        model = settings.ai?.model ?? "";
        return;
      }
      if (command === "chat_ai") return {
        response: { text: "Using " + model, proposed_batch: null },
        route: { source: "llm", mode: "answer_only" }, validation_errors: [], plan_artifacts: [],
      };
      if (command === "ai_secret_source") return "missing";
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await openContextPanel(page);
  const composer = page.locator(".ai-chat-composer");
  const input = composer.locator("textarea");
  await input.fill("First question");
  await composer.getByRole("button", { name: "Send" }).click();
  await expect(page.getByText("Using qwen3:30b")).toBeVisible();
  const trigger = composer.getByRole("button", { name: "Switch model" });
  await trigger.click();
  const thinking = composer.getByRole("slider", { name: /Let the Partner think/ });
  await expect(thinking).toBeVisible();
  await thinking.press("Home");
  await expect(thinking).toHaveValue("0");
  await thinking.press("End");
  await expect(thinking).toHaveValue("1");
  await expect(thinking).toHaveAttribute("aria-valuetext", "on");
  await composer.getByRole("button", { name: "qwen3:8b", exact: true }).click();
  await expect(trigger).toContainText("qwen3:8b");
  await expect(thinking).toHaveAttribute("aria-valuetext", "on");
  await expect(page.getByText("Using qwen3:30b")).toBeVisible();
  await input.fill("Second question");
  const sent = page.evaluate(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    return new Promise<Record<string, unknown>>(resolve => {
      window.__TAURI_INTERNALS__!.invoke = (command, args = {}) => {
        if (command === "chat_ai") resolve(args);
        return original(command, args);
      };
    });
  });
  await composer.getByRole("button", { name: "Send" }).click();
  expect(await sent).toMatchObject({ provider: "ollama", model: "qwen3:8b", messages: [
    { role: "user", content: "First question" }, { role: "model", content: "Using qwen3:30b" }, { role: "user", content: "Second question" },
  ] });
  expect(await sent).not.toHaveProperty("scopeTrackId");
  expect(await sent).not.toHaveProperty("scopeClipId");
  await expect(page.getByText("Using qwen3:8b")).toBeVisible();
  await trigger.click();
  await expect(composer.getByRole("button", { name: "Gemini", exact: true })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "New conversation", exact: true }).click();
  await expect(page.getByRole("button", { name: /Ollama/ })).toBeVisible();
  await expect(page.locator(".aiP-services")).not.toContainText("qwen3");
});


test("lists models with a permitted ChatGPT sign-in even without an API key", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    window.__TAURI_INTERNALS__!.invoke = async (command, args = {}) => {
      if (command === "get_app_settings") return { ...await original<object>(command, args), ai: { provider: "chatgpt_plan", model: "account-default" } };
      if (command === "chatgpt_plan_status") return { signedIn: true, planAllowed: true };
      if (command === "ai_secret_source") return "missing";
      if (command === "list_ai_models" && args.provider === "chatgpt_plan") return [{ id: "account-next", name: "Account model" }];
      return original(command, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await openContextPanel(page);
  await page.getByRole("button", { name: "Switch model" }).click();
  await expect(page.getByRole("button", { name: "Account model" })).toBeVisible();
});
