// @vitest-environment jsdom
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { I18nProvider } from "../i18n";
import { ChatgptPlanSettings } from "./ChatgptPlanSettings";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
// @ts-expect-error React act environment
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
let cleanup = () => {};
afterEach(() => { cleanup(); invoke.mockReset(); });
it("signs in, shows the welcome once, and signs out", async () => {
  const signedOut = { signedIn: false, email: null, planAllowed: false, welcomeShown: false };
  const signedIn = { signedIn: true, email: "person@example.com", planAllowed: true, welcomeShown: false };
  invoke.mockImplementation(async (cmd: string) => cmd === "chatgpt_plan_status" ? signedOut : cmd === "chatgpt_plan_sign_in" ? signedIn : cmd === "chatgpt_plan_sign_out" ? { remoteRevocationConfirmed: false } : undefined);
  const container = document.createElement("div"); document.body.appendChild(container);
  const root = createRoot(container); cleanup = () => { act(() => root.unmount()); container.remove(); };
  await act(async () => root.render(<I18nProvider initialLanguage="en"><ChatgptPlanSettings /></I18nProvider>));
  const click = async (label: string) => { const button = [...container.querySelectorAll("button")].find(b => b.textContent === label); expect(button).toBeTruthy(); await act(async () => button!.click()); };
  await click("Continue with ChatGPT");
  expect(invoke).toHaveBeenCalledWith("chatgpt_plan_sign_in", { reconsent: false });
  expect(container.textContent).toContain("person@example.com");
  expect(container.textContent).toContain("You're using your ChatGPT plan");
  await click("Got it");
  expect(invoke).toHaveBeenCalledWith("chatgpt_plan_acknowledge_welcome");
  expect(container.textContent).not.toContain("You're using your ChatGPT plan");
  await click("Sign out");
  expect(container.textContent).toContain("Remote sign-out could not be confirmed");
});
it("offers reauthorization when plan use is not allowed", async () => {
  invoke.mockImplementation(async (cmd: string) => cmd === "chatgpt_plan_status" ? { signedIn: true, email: "a@example.com", planAllowed: false, welcomeShown: false } : undefined);
  const container = document.createElement("div"); document.body.appendChild(container);
  const root = createRoot(container); cleanup = () => { act(() => root.unmount()); container.remove(); };
  await act(async () => root.render(<I18nProvider initialLanguage="en"><ChatgptPlanSettings /></I18nProvider>));
  expect(container.textContent).not.toContain("You're using your ChatGPT plan");
  const button = [...container.querySelectorAll("button")].find(b => b.textContent === "Allow ChatGPT plan use");
  expect(button).toBeTruthy(); await act(async () => button!.click());
  expect(invoke).toHaveBeenCalledWith("chatgpt_plan_sign_in", { reconsent: true });
});
it("does not repeat the welcome and opens usage with the fixed command", async () => {
  invoke.mockImplementation(async (cmd: string) => cmd === "chatgpt_plan_status" ? { signedIn: true, email: "a@example.com", planAllowed: true, welcomeShown: true } : undefined);
  const container = document.createElement("div"); document.body.appendChild(container);
  const root = createRoot(container); cleanup = () => { act(() => root.unmount()); container.remove(); };
  await act(async () => root.render(<I18nProvider initialLanguage="en"><ChatgptPlanSettings /></I18nProvider>));
  expect(container.textContent).not.toContain("You're using your ChatGPT plan");
  const button = [...container.querySelectorAll("button")].find(b => b.textContent === "Manage usage");
  expect(button).toBeTruthy(); await act(async () => button!.click());
  expect(invoke).toHaveBeenCalledWith("open_chatgpt_usage");
});

it("cancels an in-flight sign-in when settings unmount", async () => {
  const signedOut = { signedIn: false, email: null, planAllowed: false, welcomeShown: false };
  let finishSignIn!: (status: typeof signedOut) => void;
  const signIn = new Promise<typeof signedOut>(resolve => { finishSignIn = resolve; });
  invoke.mockImplementation(async (cmd: string) => cmd === "chatgpt_plan_status" ? signedOut : cmd === "chatgpt_plan_sign_in" ? signIn : undefined);
  const container = document.createElement("div");
  const root = createRoot(container);
  cleanup = () => act(() => root.unmount());
  await act(async () => root.render(<I18nProvider initialLanguage="en"><ChatgptPlanSettings /></I18nProvider>));
  await act(async () => container.querySelector("button")!.click());
  expect(invoke).toHaveBeenCalledWith("chatgpt_plan_sign_in", { reconsent: false });
  expect(invoke).not.toHaveBeenCalledWith("chatgpt_plan_cancel_sign_in");
  await act(async () => root.render(null));
  expect(invoke).toHaveBeenCalledWith("chatgpt_plan_cancel_sign_in");
  await act(async () => finishSignIn(signedOut));
  expect(invoke.mock.calls.filter(([cmd]) => cmd === "chatgpt_plan_cancel_sign_in")).toHaveLength(1);
});
