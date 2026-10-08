import { expect, test } from "@playwright/test";
import { installTauriFixture } from "./tauriFixture";

test.use({ launchOptions: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] } });

test("keeps the one-screen conversation and composer reachable through waiting, retry, and long replies", async ({ page }, testInfo) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    let attempt = 0;
    window.__TAURI_INTERNALS__!.invoke = async (command, args) => {
      if (command === "get_app_settings") return { ...await original(command, args) as object, ai: { provider: "ollama", model: "fixture", cloud_consent: false, jev_enabled: false } };
      if (command === "chat_ai") {
        attempt++;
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
  await input.fill("Explain the mix");
  await input.press("Enter");
  await expect(page.locator(".ai-magic-wait")).toBeVisible();
  await expect(page.locator(".ai-magic-wave span")).toHaveCount(7);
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
  await input.fill("Follow up");
  await input.press("Enter");
  await expect(page.locator(".ai-magic-wait")).toBeVisible();
  const scroll = pane.locator(".partner-content-scroll");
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

test("keeps proposals, production workflow, and composer reachable in one view without an AI provider", async ({ page }, testInfo) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    const session = {
      session_id: "session-fixture",
      revision: 1,
      goal: "Fixture production session",
      constraints: ["Keep the verse restrained"],
      plan: ["Check the verse balance"],
      skill_versions: { production: "1.0.0" },
      records: [],
    };
    const branch = {
      branch_id: "branch-fixture",
      revision: 1,
      session_id: session.session_id,
      base_revision: 0,
      batch: { label: "Verse texture", commands: [] },
      changes: [{ change_id: "change-fixture", label: "Add verse texture", depends_on: [], command_indices: [0], references: [], produces: [] }],
    };
    const draft = {
      draft_id: "draft-fixture",
      session_id: session.session_id,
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
    const longSkill = "# Production workflow\n\n" + "Use the project session and work branch to evaluate changes.\n\n".repeat(35);
    (window as unknown as { __PARTNER_TEST_CAPTURE__: Record<string, unknown> }).__PARTNER_TEST_CAPTURE__ = {};
    window.__TAURI_INTERNALS__!.invoke = async (command, args = {}) => {
      if (command === "list_drafts") return [draft];
      if (command === "get_app_settings") return { ...await original(command, args) as object, ai: { provider: null, model: null, cloud_consent: false, jev_enabled: false } };
      if (command === "agent_call") {
        const payload = args as { method: string };
        switch (payload.method) {
          case "list_production_sessions": return [session];
          case "get_production_session": return session;
          case "list_work_branches": return [branch];
          case "get_work_branch": return branch;
          case "list_production_skills": return [{ id: "production", name: "Production", description: "Shared production workflow", version: "1.0.0", child_skill_ids: [], content_hash: "fixture" }];
          case "read_production_skill": return { summary: { id: "production", version: "1.0.0" }, content: longSkill };
          case "get_project_overview": return { revision: 0, sample_rate: 48_000, length_samples: 96_000 };
          default: throw new Error(`Unexpected agent_call: ${payload.method}`);
        }
      }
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
  await expect(pane.locator(".partner-view-tabs")).toHaveCount(0);
  await expect(composer).toBeVisible();
  await expect(pane.locator(".ai-not-configured p")).toHaveText("AI Partner is not configured.");
  await expect(composer.getByRole("button", { name: "Send" })).toBeDisabled();

  const production = page.getByTestId("partner-production-details");
  const proposals = page.getByTestId("partner-proposals-details");
  await expect(production).not.toHaveAttribute("open", "");
  await expect(proposals).not.toHaveAttribute("open", "");
  await expect(production.locator("[data-testid=production-panel]")).toBeHidden();
  await expect(proposals.locator(".proposal-card")).toBeHidden();

  await expect(composer).toBeInViewport();
  await production.locator(":scope > summary").click();
  await expect(production.getByRole("heading", { name: "Production session" })).toBeVisible();
  await expect(production.locator(".production-panel p strong")).toHaveText("Fixture production session");
  await expect(production.locator(".production-skill-details > summary")).toContainText("Production skills");
  const skillDetails = production.locator(".production-skill-details");
  await expect(skillDetails.locator(".production-skill-document")).toBeHidden();
  await skillDetails.locator(":scope > summary").click();
  await expect(skillDetails.locator(".production-skill-document")).toBeVisible();
  await expect(production.getByText("Add verse texture")).toBeVisible();
  await page.screenshot({ path: testInfo.outputPath("partner-production-expanded.png") });
  const scroll = pane.locator(".partner-content-scroll");
  await scroll.evaluate(node => { node.scrollTop = node.scrollHeight; });
  await expect(composer).toBeInViewport();
  await skillDetails.locator(":scope > summary").click();
  await expect(skillDetails.locator(".production-skill-document")).toBeHidden();
  await production.locator(":scope > summary").click();
  await expect(production.locator("[data-testid=production-panel]")).toBeHidden();

  await proposals.locator(":scope > summary").click();
  const card = proposals.locator('[data-proposal-id="draft-fixture"]');
  await expect(card).toBeVisible();
  const plan = card.locator(".ai-plan-editor");
  const choices = plan.getByRole("checkbox");
  await expect(choices).toHaveCount(2);
  await choices.nth(0).uncheck();
  await choices.nth(1).check();
  await plan.getByRole("button", { name: "Update and revalidate plan" }).click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { __PARTNER_TEST_CAPTURE__: { editDraftPlan?: { enabledCommandIndices?: number[] } } }).__PARTNER_TEST_CAPTURE__.editDraftPlan?.enabledCommandIndices)).toEqual([1]);

  await scroll.evaluate(node => { node.scrollTop = node.scrollHeight; });
  await expect(composer).toBeInViewport();
  await expect(composer).toBeInViewport();
  await page.screenshot({ path: testInfo.outputPath("partner-proposal-expanded.png") });
});

test("AI session artifacts focus only new sessions and preserve a manual selection across other runs", async ({ page }) => {
  await installTauriFixture(page);
  await page.addInitScript(() => {
    const original = window.__TAURI_INTERNALS__!.invoke;
    const sessions = [
      { session_id: "session-a", revision: 1, goal: "Session A", constraints: [], plan: [], skill_versions: {}, records: [] },
      { session_id: "session-b", revision: 1, goal: "Session B", constraints: [], plan: [], skill_versions: {}, records: [] },
      { session_id: "session-c", revision: 1, goal: "Session C", constraints: [], plan: [], skill_versions: {}, records: [] },
    ];
    const result = (text: string, sessionId?: string) => ({
      response: { text, proposed_batch: null },
      route: { mode: "answer_only", project_summary: false, selection_detail: false, timeline_structure: false, plugin_catalog: false, action_catalog: false, command_schema: false, source: "fallback", reason: "Fixture route", confidence: null },
      proposal_status: "not_requested",
      validation_errors: [],
      plan_artifacts: sessionId ? [{ stage: "production_session", status: "completed", content: { session_id: sessionId } }] : [],
    });
    let cancelPending: (() => void) | null = null;
    window.__TAURI_INTERNALS__!.invoke = async (command, args = {}) => {
      if (command === "get_app_settings") return { ...await original(command, args) as object, ai: { provider: "ollama", model: "fixture", cloud_consent: false, jev_enabled: false } };
      if (command === "chat_ai") {
        const messages = (args as { messages: Array<{ role: string; content: string }> }).messages;
        const prompt = messages.at(-1)?.content ?? "";
        if (prompt === "Generate session A") return result("Session A created.", "session-a");
        if (prompt === "Unrelated question") return result("No production session needed.");
        if (prompt === "Fail without a new session") throw new Error("timeout");
        if (prompt === "Cancel without a new session") return new Promise((_resolve, reject) => {
          cancelPending = () => reject(new Error("cancelled"));
        });
        if (prompt === "Generate session C") return result("Session C created.", "session-c");
        throw new Error(`Unexpected prompt: ${prompt}`);
      }
      if (command === "cancel_ai_request") {
        cancelPending?.();
        cancelPending = null;
        return null;
      }
      if (command === "agent_call") {
        const payload = args as { method: string; params?: { session_id?: string } };
        switch (payload.method) {
          case "list_production_sessions": return sessions;
          case "get_production_session": return sessions.find((item) => item.session_id === payload.params?.session_id) ?? sessions[0];
          case "list_work_branches": return [];
          case "list_production_skills": return [{ id: "production", name: "Production", description: "Shared production workflow", version: "1.0.0", child_skill_ids: [], content_hash: "fixture" }];
          case "get_project_overview": return { revision: 0, sample_rate: 48_000, length_samples: 96_000 };
          case "read_production_skill": return { summary: { id: "production", version: "1.0.0" }, content: "Fixture workflow." };
          default: throw new Error(`Unexpected agent_call: ${payload.method}`);
        }
      }
      return original(command, args);
    };
  });

  await page.goto("/");
  await page.getByRole("button", { name: /^Empty project/ }).click();
  await page.getByRole("button", { name: "AI Partner", exact: true }).click();
  const production = page.getByTestId("partner-production-details");
  await production.locator(":scope > summary").click();
  const sessionSelect = production.getByRole("combobox", { name: "Production session" });
  const composer = page.locator(".ai-chat-composer");
  const prompt = composer.locator("textarea");
  const ask = async (question: string) => {
    await prompt.fill(question);
    await prompt.press("Enter");
  };

  await ask("Generate session A");
  await expect(page.locator(".role-model").last()).toContainText("Session A created.");
  await expect(sessionSelect).toHaveValue("session-a");

  await sessionSelect.selectOption("session-b");
  await page.locator(".context-tabs").getByRole("tab", { name: "History", exact: true }).click();
  await page.locator(".context-tabs").getByRole("tab", { name: "Partner", exact: true }).click();
  await expect(sessionSelect).toHaveValue("session-b");

  await ask("Unrelated question");
  await expect(page.locator(".role-model").last()).toContainText("No production session needed.");
  await expect(sessionSelect).toHaveValue("session-b");

  await ask("Fail without a new session");
  await expect(page.locator(".chat-messages-list [role=alert]")).toBeVisible();
  await expect(sessionSelect).toHaveValue("session-b");

  await ask("Cancel without a new session");
  await expect(page.locator(".ai-magic-wait")).toBeVisible();
  await page.locator(".ai-wait-cancel").click();
  await expect(page.locator(".ai-magic-wait")).toHaveCount(0);
  await expect(sessionSelect).toHaveValue("session-b");

  await ask("Generate session C");
  await expect(page.locator(".role-model").last()).toContainText("Session C created.");
  await expect(sessionSelect).toHaveValue("session-c");
});
