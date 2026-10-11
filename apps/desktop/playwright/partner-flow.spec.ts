import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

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
    const originalTransformCallback = internals.transformCallback.bind(internals);
    internals.transformCallback = (callback) => {
      const id = originalTransformCallback(callback);
      callbacks.set(id, callback);
      return id;
    };
    let attempt = 0;
    internals.invoke = async (command, args = {}) => {
      if (command === "get_app_settings") return { ...await original(command, args) as object, ai: { provider: "ollama", model: "fixture", cloud_consent: false, jev_enabled: false } };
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
          route: { mode: "answer_only", project_summary: false, selection_detail: false, timeline_structure: false, plugin_catalog: false, action_catalog: false, command_schema: false, source: "fallback", reason: "Fixture route", confidence: null },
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
  await page.getByRole("button", { name: "AI Partner", exact: true }).click();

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
  await input.evaluate((textarea) => {
    textarea.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
    textarea.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "確定" }));
    textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", keyCode: 13, bubbles: true }));
  });
  await expect(page.locator(".ai-magic-wait")).toHaveCount(0);
  await expect(page.locator(".role-user")).toHaveCount(0);
  await input.evaluate((textarea) => textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", keyCode: 229, bubbles: true })));
  await expect(page.locator(".ai-magic-wait")).toHaveCount(0);
  await page.waitForTimeout(130);
  await input.fill("Explain the mix");
  await input.press("Enter");
  await expect(page.locator(".ai-magic-wait")).toBeVisible();
  await expect(page.locator(".ai-magic-wave span")).toHaveCount(7);
  await expect(page.locator(".partner-live-plan")).toContainText("Measure kick and bass overlap");
  await expect(page.locator(".partner-decision-summary")).toContainText("Check the frequency balance");
  await expectComposerInsidePane();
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

  const toggle = page.getByRole("button", { name: "AI Partner", exact: true });
  const pane = page.locator(".ai-pane");
  const editor = page.locator(".editor-pane");
  const assertNoOverlap = async (width: number, height: number, screenshot: string) => {
    await page.setViewportSize({ width, height });
    if (!(await pane.isVisible())) await toggle.click();
    await pane.getByRole("tab", { name: "Partner", exact: true }).click();
    const [paneBox, editorBox, timelineBox, composerBox] = await Promise.all([
      pane.boundingBox(), editor.boundingBox(), editor.locator(".timeline-section").boundingBox(), pane.locator(".ai-chat-composer").boundingBox(),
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
  await expect(editor).toHaveCSS("width", "1280px");
  await assertNoOverlap(1920, 1200, "partner-sidebar-1920x1200.png");
});

test("lists external proposals compactly with no production forms and keeps the composer reachable without an AI provider", async ({ page }, testInfo) => {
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
      if (command === "get_app_settings") return { ...await original(command, args) as object, ai: { provider: null, model: null, cloud_consent: false, jev_enabled: false } };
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
  await page.getByRole("button", { name: "AI Partner", exact: true }).click();

  const pane = page.locator(".partner-panel");
  const composer = pane.locator(".ai-chat-composer");
  await expect(composer).toBeVisible();
  await expect(pane.locator(".ai-not-configured p")).toHaveText("AI Partner is not configured.");
  await expect(composer.getByRole("button", { name: "Send" })).toBeDisabled();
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
  await expect(composer).toBeInViewport();
  const [composerBox, paneBox] = await Promise.all([composer.boundingBox(), pane.boundingBox()]);
  expect(composerBox!.y + composerBox!.height).toBeLessThanOrEqual(paneBox!.y + paneBox!.height);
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
      route: { mode: "answer_only", project_summary: false, selection_detail: false, timeline_structure: false, plugin_catalog: false, action_catalog: false, command_schema: false, source: "fallback", reason: "Fixture route", confidence: null },
      proposal_status: "not_requested",
      validation_errors: [],
      plan_artifacts: sessionId ? [{ stage: "production_session", status: "completed", content: { session_id: sessionId } }] : [],
    });
    const capture = (window as unknown as { __PARTNER_TEST_CAPTURE__: Record<string, unknown> }).__PARTNER_TEST_CAPTURE__ = {};
    window.__TAURI_INTERNALS__!.invoke = async (command, args = {}) => {
      if (command === "get_app_settings") return { ...await original(command, args) as object, ai: { provider: "ollama", model: "fixture", cloud_consent: false, jev_enabled: false } };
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
  await page.getByRole("button", { name: "AI Partner", exact: true }).click();
  const pane = page.locator(".partner-panel");
  const prompt = pane.locator(".ai-chat-composer textarea");

  // Empty state offers example requests that fill the single chat box.
  const suggestion = pane.locator(".partner-suggestion").first();
  await expect(suggestion).toBeVisible();
  await suggestion.click();
  await expect(prompt).toHaveValue(/chorus/i);

  await prompt.fill("Write a chorus at 130 BPM and keep the drums");
  await prompt.press("Enter");
  const reply = pane.locator(".role-model").last();
  await expect(reply).toContainText("Here are two chorus ideas.");
  const work = reply.getByTestId("partner-work");
  await expect(work).toBeVisible();
  await work.locator(".partner-work-brief > summary").click();
  await expect(work).toContainText("130 BPM");
  await expect(work).toContainText("Write chords");
  await expect(reply.locator(".ai-route-details, .ai-plan-artifacts")).toHaveCount(0);

  const boxes = work.getByRole("checkbox");
  await expect(boxes).toHaveCount(2);
  await expect(work.getByRole("button", { name: "Apply 2 changes" })).toBeEnabled();
  await page.screenshot({ path: testInfo.outputPath("partner-turn-work.png") });

  await page.locator(".context-tabs").getByRole("tab", { name: "History", exact: true }).click();
  await page.locator(".context-tabs").getByRole("tab", { name: "Partner", exact: true }).click();
  await expect(pane.locator(".role-model").last().getByTestId("partner-work")).toBeVisible();

  await pane.locator(".role-model").last().getByRole("button", { name: "Apply 2 changes" }).click();
  await expect(pane.locator(".role-model").last()).toContainText("Applied to the project");
  await expect.poll(() => page.evaluate(() => (window as unknown as { __PARTNER_TEST_CAPTURE__: { merge?: { change_ids?: string[] } } }).__PARTNER_TEST_CAPTURE__.merge?.change_ids)).toEqual(["pad", "chords"]);

  await prompt.fill("What key is this?");
  await prompt.press("Enter");
  await expect(pane.locator(".role-model").last()).toContainText("It is in A minor.");
  await expect(pane.locator(".role-model").last().getByTestId("partner-work")).toHaveCount(0);
});
