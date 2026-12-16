import { editConfirmationRequired, historyConfirmationCopy, readHistoryConfirmationCopy } from "./editConfirmation";
import { en } from "./locales/en";
import type { FloatAutomationApi } from "./automationTypes";

declare global {
  interface Window {
    __TAURI_INTERNALS__?: {
      invoke(cmd: string, args?: Record<string, unknown>, options?: unknown): Promise<unknown>;
      transformCallback(callback: (message: unknown) => void, once?: boolean): number;
      unregisterCallback(id: number): void;
      convertFileSrc(filePath: string, protocol?: string): string;
    };
    __FLOAT_AUTOMATION__?: FloatAutomationApi;
  }
}

export function camelToSnake(str: string): string {
  return str.replace(/[A-Z]/g, (letter) => `_${letter.toLowerCase()}`);
}

export function convertTopLevelArgs(args?: Record<string, unknown>): Record<string, unknown> {
  if (!args || typeof args !== "object" || Array.isArray(args)) {
    return {};
  }
  const converted: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(args)) {
    converted[camelToSnake(key)] = value;
  }
  return converted;
}

export function isRemoteBackendEnabled(): boolean {
  if (typeof window === "undefined") return false;
  try {
    return Boolean(import.meta.env?.VITE_FLOAT_REMOTE_BACKEND);
  } catch {
    return false;
  }
}

interface SseEventPayload {
  event: string;
  payload: unknown;
}

function browserApproval(message: string): boolean {
  try {
    return typeof window.confirm === "function" && window.confirm(message) === true;
  } catch {
    return false;
  }
}

const TRANSPORT_SOURCE_COMMANDS = new Set(["transport_register", "transport_release", "transport_toggle"]);

/** `browser:<uuid>`: 44 bytes, within the backend's raw source bound once it adds its own prefix. */
function newBrowserTransportSource(): string {
  const cryptoApi = globalThis.crypto;
  if (typeof cryptoApi?.randomUUID === "function") return `browser:${cryptoApi.randomUUID()}`;
  if (typeof cryptoApi?.getRandomValues !== "function") {
    throw new Error("Browser transport source requires Web Crypto");
  }
  // randomUUID is limited to secure contexts; build an RFC 4122 v4 id from random bytes instead.
  const bytes = cryptoApi.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
  return `browser:${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

export function installRemoteBackend(customUrl?: string, customToken?: string): boolean {
  if (typeof window === "undefined") return false;

  let backendUrl = customUrl;
  let token = customToken;

  if (!backendUrl) {
    try {
      backendUrl = import.meta.env?.VITE_FLOAT_REMOTE_BACKEND;
      token = import.meta.env?.VITE_FLOAT_REMOTE_TOKEN ?? "";
    } catch {
      backendUrl = undefined;
      token = undefined;
    }
  }

  if (!backendUrl) {
    return false;
  }

  // Remove trailing slash if present
  const baseUrl = backendUrl.replace(/\/+$/, "");
  const authToken = token ?? "";

  let callbackIdCounter = 0;
  const callbackTable = new Map<number, { fn: (message: unknown) => void; once: boolean }>();

  let listenerIdCounter = 0;
  // Map from event name -> Map of listenerId -> callbackId
  const eventListeners = new Map<string, Map<number, number>>();

  // One identity per install: the browser Space owner. The backend namespaces it; native windows need none.
  let transportSource: string | null = null;

  let sseAbortController: AbortController | null = null;
  let sseConnected = false;
  const sseReadyWaiters = new Set<() => void>();

  function dispatchToListeners(eventName: string, payload: unknown) {
    const listeners = eventListeners.get(eventName);
    if (!listeners || listeners.size === 0) return;

    for (const [listenerId, callbackId] of Array.from(listeners.entries())) {
      const cbEntry = callbackTable.get(callbackId);
      if (cbEntry) {
        try {
          cbEntry.fn({
            event: eventName,
            id: listenerId,
            payload,
          });
        } catch (err) {
          console.error(`[remoteBackend] Error in event listener for ${eventName}:`, err);
        }
        if (cbEntry.once) {
          callbackTable.delete(callbackId);
          listeners.delete(listenerId);
        }
      }
    }
  }

  function startSseStream(): Promise<void> {
    if (sseConnected) return Promise.resolve();
    const ready = new Promise<void>(resolve => { sseReadyWaiters.add(resolve); });
    if (sseAbortController) return ready;

    const controller = new AbortController();
    sseAbortController = controller;
    const signal = controller.signal;
    signal.addEventListener("abort", () => {
      if (sseAbortController === controller) {
        sseAbortController = null;
        sseConnected = false;
      }
    }, { once: true });

    const headers: Record<string, string> = {
      Accept: "text/event-stream",
    };
    if (authToken) {
      headers.Authorization = `Bearer ${authToken}`;
    }

    const connect = async () => {
      if (signal.aborted) return;
      try {
        const response = await fetch(`${baseUrl}/events`, {
          method: "GET",
          headers,
          signal,
        });

        if (signal.aborted) {
          await response.body?.cancel();
          return;
        }
        if (!response.ok || !response.body) {
          throw new Error(`SSE connection failed with status ${response.status}`);
        }

        const reader = response.body.getReader();
        const decoder = new TextDecoder();
        let buffer = "";

        while (!signal.aborted) {
          const { value, done } = await reader.read();
          if (done || signal.aborted) break;

          buffer += decoder.decode(value, { stream: true });
          const messages = buffer.split(/\r?\n\r?\n/);
          buffer = messages.pop() ?? "";

          for (const message of messages) {
            // http_events registers the subscriber before emitting this frame.
            // Headers alone do not acknowledge that the stream is usable.
            if (message.trim() === ": connected") {
              sseConnected = true;
              for (const resolve of sseReadyWaiters) resolve();
              sseReadyWaiters.clear();
            }
            if (!message.trim() || message.startsWith(":")) continue;

            const lines = message.split(/\r?\n/);
            let eventData = "";
            let customEventName: string | null = null;

            for (const line of lines) {
              if (line.startsWith("event:")) {
                customEventName = line.slice(6).trim();
              } else if (line.startsWith("data:")) {
                const dataPart = line.slice(5).trim();
                eventData = eventData ? `${eventData}\n${dataPart}` : dataPart;
              }
            }

            if (eventData) {
              try {
                const parsed = JSON.parse(eventData) as SseEventPayload | { type: string; [key: string]: unknown };
                if (typeof parsed === "object" && parsed !== null) {
                  if ("event" in parsed && typeof parsed.event === "string") {
                    dispatchToListeners(parsed.event, parsed.payload);
                  } else if (customEventName) {
                    dispatchToListeners(customEventName, parsed);
                  }
                }
              } catch (parseErr) {
                console.warn("[remoteBackend] Failed to parse SSE data JSON:", eventData, parseErr);
              }
            }
          }
        }
      } catch {
        // Read failures and clean EOF both end an unexpected connection.
      } finally {
        if (sseAbortController === controller) {
          sseConnected = false;
          if (!signal.aborted) {
            // Keep one controller/retry owner across attempts. A listen during
            // backoff waits for the next connected frame instead of starting twice.
            setTimeout(connect, 1000);
          } else {
            sseAbortController = null;
          }
        }
      }
    };

    void connect();
    return ready;
  }

  async function invokeRpc(cmd: string, body: string, keepalive = false): Promise<unknown> {
    const headers: Record<string, string> = {
      "Content-Type": "application/json",
    };
    if (authToken) {
      headers.Authorization = `Bearer ${authToken}`;
    }

    const response = await fetch(`${baseUrl}/invoke/${cmd}`, {
      method: "POST",
      headers,
      body,
      ...(keepalive ? { keepalive: true } : {}),
    });

    let json: unknown;
    try {
      json = await response.json();
    } catch {
      if (!response.ok) {
        throw new Error(`Command '${cmd}' failed with HTTP ${response.status}: ${response.statusText}`);
      }
      return null;
    }

    if (json && typeof json === "object") {
      const obj = json as Record<string, unknown>;
      if ("error" in obj && obj.error) {
        const errObj = obj.error as { message?: string } | string;
        const msg = typeof errObj === "object" && errObj.message ? errObj.message : String(errObj);
        throw Object.assign(new Error(msg), editConfirmationRequired(errObj));
      }
      if ("result" in obj) {
        return obj.result;
      }
    }

    if (!response.ok) {
      throw new Error(`Command '${cmd}' failed with HTTP ${response.status}`);
    }

    return json;
  }

  const internals = {
    transformCallback(callback: (message: unknown) => void, once = false): number {
      const id = ++callbackIdCounter;
      callbackTable.set(id, { fn: callback, once });
      return id;
    },

    unregisterCallback(id: number): void {
      callbackTable.delete(id);
    },

    convertFileSrc(filePath: string, protocol = "asset"): string {
      return `${protocol}://localhost/${encodeURIComponent(filePath)}`;
    },

    async invoke(cmd: string, args: Record<string, unknown> = {}): Promise<unknown> {
      // Handle special Tauri built-in / plugin commands
      if (cmd === "plugin:event|listen") {
        const eventName = String(args.event ?? "");
        const handlerId = Number(args.handler ?? 0);
        const listenerId = ++listenerIdCounter;

        let map = eventListeners.get(eventName);
        if (!map) {
          map = new Map();
          eventListeners.set(eventName, map);
        }
        map.set(listenerId, handlerId);

        await startSseStream();
        return listenerId;
      }

      if (cmd === "plugin:event|unlisten") {
        const eventName = String(args.event ?? "");
        const eventId = Number(args.eventId ?? args.event_id ?? 0);
        const map = eventListeners.get(eventName);
        if (map) {
          map.delete(eventId);
          if (map.size === 0) {
            eventListeners.delete(eventName);
          }
        }
        return null;
      }

      if (cmd === "pick_audio_file" || cmd === "pick_import_files") {
        const automation = window.__FLOAT_AUTOMATION__;
        if (automation?.nextFilePath) {
          const next = automation.nextFilePath;
          automation.nextFilePath = undefined;
          return cmd === "pick_import_files" ? [next] : next;
        }
        // The HTTP backend has no native dialog; behave like a dismissed picker.
        if (cmd === "pick_import_files") return [];
      }

      // Standard command dispatch over HTTP
      if (cmd === "duplicate_tracks") {
        for (const [canonical, legacy] of [["track_ids", "trackIds"], ["base_revision", "baseRevision"], ["include_clips", "includeClips"]]) {
          if (Object.hasOwn(args, canonical) && Object.hasOwn(args, legacy)
            && JSON.stringify(args[canonical]) !== JSON.stringify(args[legacy])) {
            throw new Error(`conflicting params ${canonical} and ${legacy}`);
          }
        }
      }
      const converted = convertTopLevelArgs(args);
      if (TRANSPORT_SOURCE_COMMANDS.has(cmd)) {
        transportSource ??= newBrowserTransportSource();
        converted.source = transportSource; // never the caller's own value
      }
      if (cmd === "duplicate_tracks") {
        const revision = converted.base_revision;
        if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 0) {
          throw new Error("Duplicate tracks requires a valid target revision");
        }
      }
      // The Draft card's Adopt click approves state loss only when that card showed the
      // warning, just like the native handler. The raw automation RPC still defaults to no.
      if (cmd === "adopt_draft") {
        converted.approve = converted.acknowledged_warning === true;
        delete converted.acknowledged_warning;
      }
      if (cmd === "undo" || cmd === "redo") {
        const { confirmation_copy, ...scope } = converted;
        const copy = readHistoryConfirmationCopy(confirmation_copy) ?? historyConfirmationCopy(cmd, key => en[key]);
        // Snapshot caller data before the read, and never refresh the target after a decision.
        const original: unknown = JSON.parse(JSON.stringify(scope));
        if (!original || typeof original !== "object" || Array.isArray(original)) {
          throw new Error("History approval requires an object payload");
        }
        const state = await invokeRpc("query_state", "{}");
        const revision = "base_revision" in original ? original.base_revision
          : state && typeof state === "object" && "revision" in state ? state.revision : undefined;
        if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 0) {
          throw new Error("History approval requires a valid target revision");
        }
        const unapproved = JSON.stringify({ ...original, base_revision: revision, approve: false });
        const approved = JSON.stringify({ ...original, base_revision: revision, approve: true });
        try {
          return await invokeRpc(cmd, unapproved);
        } catch (error) {
          const confirmation = editConfirmationRequired(error);
          if (!confirmation) throw error;
          const plugins = confirmation.unavailable_plugins;
          const reason = plugins.length > 0
            ? copy.unavailable.replaceAll("{plugins}", () => plugins.join(", "))
            : copy.generic;
          const target = copy.revision.replaceAll("{revision}", String(revision));
          if (!browserApproval(`${copy.title}\n${reason}\n${target}`)) return null;
          return invokeRpc(cmd, approved);
        }
      }
      let body = JSON.stringify(converted);
      if (cmd === "confirm_destructive") {
        const revision = converted.base_revision;
        if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 0) {
          throw new Error("Destructive approval requires a valid target revision");
        }
        const batch = converted.batch;
        if (!batch || typeof batch !== "object" || !("label" in batch) || !("commands" in batch)) {
          throw new Error("Destructive approval requires an exact batch");
        }
        // Serialize before asking: caller mutations during the decision cannot replace its scope.
        const { confirmation_reason: confirmationReason, ...scope } = converted;
        const reason = typeof confirmationReason === "string" ? `\n${confirmationReason}` : "";
        body = JSON.stringify({ ...scope, approve: true });
        const message = `Apply destructive edit?${reason}\nTarget revision: ${revision}\nBatch label: ${JSON.stringify(batch.label)}\nActions:\n${JSON.stringify(batch.commands, null, 2)}`;
        if (!browserApproval(message)) return null;
      }
      // A release may be sent while the page closes, so it must outlive it.
      return invokeRpc(cmd, body, cmd === "transport_release");
    },
  };

  window.__TAURI_INTERNALS__ = internals;
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener(_event: string, _eventId: number) {
      // Handled in plugin:event|unlisten invoke
    },
  };

  return true;
}
