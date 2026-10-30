import { installTheme } from "./theme";
import config from "./exhibitionPrompt.json";
import type {} from "./exhibition";
import { exhibitionLanguage, exhibitionText, exhibitionStatusText } from "./exhibitionLocale";

installTheme();
function element(id: string): HTMLElement {
  const node = document.getElementById(id);
  if (!(node instanceof HTMLElement)) throw new Error(`Missing exhibition element: ${id}`);
  return node;
}
function button(id: string): HTMLButtonElement {
  const node = element(id);
  if (!(node instanceof HTMLButtonElement)) throw new Error(`Missing button: ${id}`);
  return node;
}
const field = element("visitor-prompt");
const daw = element("daw");
if (!(field instanceof HTMLTextAreaElement) || !(daw instanceof HTMLIFrameElement)) throw new Error("Missing exhibition controls");
const promptField = field;
const frame = daw;
type Screen = "welcome" | "choice" | "request" | "studio";
interface Status { status: string; busy: boolean; cycle: number; tracks: number; title: string; description: string; runtimeId?: string; model?: string; step?: number; canReplay?: boolean; replaying?: boolean; mode?: string; demoAvailable?: boolean }
function decode(value: unknown): Status {
  if (typeof value !== "object" || value === null || !("status" in value) || typeof value.status !== "string" || !("busy" in value) || typeof value.busy !== "boolean" || !("cycle" in value) || typeof value.cycle !== "number" || !("tracks" in value) || typeof value.tracks !== "number" || !("title" in value) || typeof value.title !== "string" || !("description" in value) || typeof value.description !== "string") throw new Error("Invalid status");
  return { status: value.status, busy: value.busy, cycle: value.cycle, tracks: value.tracks, title: value.title, description: value.description,
    runtimeId: "runtimeId" in value && typeof value.runtimeId === "string" ? value.runtimeId : undefined,
    model: "model" in value && typeof value.model === "string" ? value.model : undefined,
    step: "step" in value && typeof value.step === "number" ? value.step : undefined,
    mode: "mode" in value && typeof value.mode === "string" ? value.mode : undefined,
    demoAvailable: "demoAvailable" in value && value.demoAvailable === true,
    canReplay: "canReplay" in value && value.canReplay === true, replaying: "replaying" in value && value.replaying === true };
}
let screen: Screen = "welcome";
let state: Status | undefined;
let pending = false;
let pendingStart = false;
let ownerCycle: number | undefined;
let mountedId: string | undefined;
let connected = false;
let language = exhibitionLanguage(localStorage.getItem("float-exhibition-language"));
const languageElement = element("language");
if (!(languageElement instanceof HTMLSelectElement)) throw new Error("Missing language control");
const languageControl = languageElement;
function translate() {
  const copy = exhibitionText[language];
  document.documentElement.lang = language;
  document.title = language === "en" ? "Float DAW Exhibition" : "Float DAW 作曲体験";
  languageControl.value = language;
  const labels: [string, string][] = [
    ["#welcome-title", copy.welcomeTitle], [".welcome-copy>p", copy.welcomeDescription],
    ["#begin", copy.begin], [".experience-note", copy.duration], ["#open-demo", copy.openDemo],
    [".demo-library small", copy.credit], [".welcome-footer span:first-child", copy.footer],
    ["#choice-title", copy.choiceTitle], ["#choice .lead", copy.choiceLead],
    ["#choice .back", copy.back], ["#request .back", copy.backChoice],
    ["#choose-default strong", copy.defaultTitle], ["#choose-default>span:not([class])", copy.defaultDescription],
    ["#choose-default .card-bottom", copy.defaultAction], ["#choose-request strong", copy.requestChoice],
    ["#choose-request>span:not([class])", copy.requestDescription], ["#choose-request .card-bottom", copy.requestAction],
    ["#request-title", copy.requestTitle], ["#request .lead", copy.requestLead],
    ["label[for=visitor-prompt]", copy.requestLabel], [".request-bottom p", copy.requestHint],
    ["#submit-request", copy.submit], ["#replay", copy.replay], ["#home", copy.home], ["#stop", copy.stop],
    ["#preparing p", copy.preparingPoem], ["#preparing small", copy.preparingHint],
  ];
  for (const [selector, text] of labels) {
    const node = document.querySelector(selector);
    if (node) node.textContent = text;
  }
  promptField.placeholder = copy.placeholder;
  element("default-prompt").textContent = copy.defaultPrefix + copy.defaultPrompt;
  document.querySelectorAll<HTMLButtonElement>("[data-prompt]").forEach((node, index) => {
    node.textContent = copy.suggestions[index] ?? ""; node.dataset.prompt = copy.prompts[index];
  });
  document.querySelectorAll(".steps li").forEach((node, index) => { node.textContent = copy.steps[index] ?? ""; });
  frame.title = language === "en" ? "Float DAW music workspace" : "実際のFloat DAWタイムライン";
}
languageControl.onchange = () => {
  language = exhibitionLanguage(languageControl.value);
  localStorage.setItem("float-exhibition-language", language);
  translate(); render();
};
function navigate(next: Screen) {
  screen = next;
  for (const id of ["welcome", "choice", "request", "studio"]) element(id).hidden = id !== next;
  element(`${next}-title`).focus({ preventScroll: true });
  element("notice").hidden = true;
  render();
}
function render() {
  const copy = exhibitionText[language];
  const busy = !connected || Boolean(state?.busy) || pending;
  button("begin").disabled = busy;
  button("open-demo").disabled = busy;
  button("open-demo").hidden = !state?.demoAvailable;
  button("choose-default").disabled = busy;
  button("choose-request").disabled = busy;
  button("submit-request").disabled = busy || !promptField.value.trim();
  promptField.disabled = pending;
  element("count").textContent = `${promptField.value.length} / ${config.maxLength}`;
  button("view-existing").hidden = !state?.runtimeId;
  button("view-existing").textContent = state?.busy ? copy.inProgress : copy.previous;
  if (screen !== "studio") return;
  const awaitingNew = ownerCycle !== undefined && state?.cycle !== ownerCycle;
  const active = pending || awaitingNew || Boolean(state?.busy);
  const localized = state ? exhibitionStatusText(language, state.status, state.step ?? 0, state.mode === "showcase") : undefined;
  element("studio-title").textContent = awaitingNew || pendingStart ? copy.preparing : localized?.[0] ?? state?.title ?? copy.preparing;
  element("description").textContent = awaitingNew || pendingStart ? copy.preparingDescription : localized?.[1] ?? state?.description ?? copy.offline;
  element("model").textContent = state?.model ?? "Codex / GPT-6 Luna · Fast";
  element("facts").textContent = !awaitingNew && state?.cycle ? `${state.tracks}${copy.parts} · DEMO ${state.cycle}` : "";
  button("stop").hidden = !active;
  button("stop").disabled = pending || !connected;
  button("home").hidden = active;
  button("replay").hidden = !state?.canReplay && !state?.replaying;
  button("replay").disabled = active || !connected;
  element("studio").classList.toggle("showcase", state?.mode === "showcase");
  const step = state?.status === "complete" ? 5 : ["playing", "analyzing"].includes(state?.status ?? "") ? 4 : state?.step ?? 0;
  document.querySelectorAll(".steps li").forEach((node, index) => { node.classList.toggle("active", index + 1 === step); node.classList.toggle("done", index + 1 < step); });
  const ready = !awaitingNew && !pendingStart && state?.runtimeId && state.status !== "starting";
  if (ready && state?.runtimeId && mountedId !== state.runtimeId) {
    // Only the initiating tab can claim ACP. Observers never auto-compose.
    const owner = state.cycle === ownerCycle && state.status === "composing";
    frame.src = `/?exhibitionDaw=1${owner ? "" : "&exhibitionReadOnly=1"}${state.mode === "showcase" ? "&exhibitionShowcase=1" : ""}&exhibitionLang=${language}`;
    mountedId = state.runtimeId;
  }
  frame.hidden = !ready;
  element("preparing").hidden = Boolean(ready);
}
async function act(name: "start" | "stop" | "replay" | "open-demo" | "home", prompt = "") {
  if (pending) return;
  pending = true; pendingStart = name === "start" || name === "open-demo"; render();
  try {
    const response = await fetch(`/exhibition/${name}`, { method: "POST", ...(name === "start" ? { headers: { "Content-Type": "application/json" }, body: JSON.stringify({ prompt: prompt || (language === "en" ? exhibitionText.en.defaultPrompt : ""), language }) } : {}) });
    if (!response.ok) throw new Error("action failed");
    if (name === "start") {
      const result: unknown = await response.json();
      if (typeof result !== "object" || result === null || !("ticket" in result) || typeof result.ticket !== "string" || !("cycle" in result) || typeof result.cycle !== "number") throw new Error("Invalid start response");
      window.__FLOAT_EXHIBITION_TICKET__ = result.ticket;
      ownerCycle = result.cycle;
      mountedId = undefined;
      frame.removeAttribute("src");
      navigate("studio");
    }
    if (name === "open-demo") {
      ownerCycle = undefined; mountedId = undefined;
      frame.removeAttribute("src"); navigate("studio");
    }
    if (name === "home") {
      ownerCycle = undefined; mountedId = undefined;
      window.__FLOAT_EXHIBITION_TICKET__ = undefined;
      frame.removeAttribute("src"); promptField.value = ""; navigate("welcome");
    }
    const update = await fetch("/exhibition/status");
    if (update.ok) state = decode(await update.json());
  } catch {
    element("notice").textContent = exhibitionText[language].connectionError;
    element("notice").hidden = false;
  } finally { pending = false; pendingStart = false; render(); }
}
button("begin").onclick = () => navigate("choice");
button("choose-default").onclick = () => void act("start");
button("choose-request").onclick = () => { navigate("request"); promptField.focus(); };
button("submit-request").onclick = () => void act("start", promptField.value);
button("home").onclick = () => void act("home");
button("open-demo").onclick = () => void act("open-demo");
button("view-existing").onclick = () => navigate("studio");
button("replay").onclick = () => void act("replay");
button("stop").onclick = () => void act("stop");
promptField.maxLength = config.maxLength;
promptField.addEventListener("input", render);
translate();
document.querySelectorAll<HTMLButtonElement>("[data-go]").forEach(node => { node.onclick = () => navigate(node.dataset.go === "choice" ? "choice" : "welcome"); });
document.querySelectorAll<HTMLButtonElement>("[data-prompt]").forEach(node => { node.onclick = () => { promptField.value = node.dataset.prompt ?? ""; render(); promptField.focus(); }; });
async function poll() {
  try { const response = await fetch("/exhibition/status"); if (!response.ok) throw new Error("offline"); state = decode(await response.json()); connected = true; }
  catch { connected = false; }
  render();
  if (!connected && screen === "studio") element("description").textContent = exhibitionText[language].offline;
  window.setTimeout(() => void poll(), 400);
}
render();
void poll();
