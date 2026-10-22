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

  let sseAbortController: AbortController | null = null;
  let sseConnected = false;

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

  function startSseStream() {
    if (sseConnected || sseAbortController) return;

    sseAbortController = new AbortController();
    const signal = sseAbortController.signal;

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

        if (!response.ok || !response.body) {
          throw new Error(`SSE connection failed with status ${response.status}`);
        }

        sseConnected = true;
        const reader = response.body.getReader();
        const decoder = new TextDecoder();
        let buffer = "";

        while (!signal.aborted) {
          const { value, done } = await reader.read();
          if (done) break;

          buffer += decoder.decode(value, { stream: true });
          const messages = buffer.split(/\r?\n\r?\n/);
          buffer = messages.pop() ?? "";

          for (const message of messages) {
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
      } catch (err) {
        if (!signal.aborted) {
          sseConnected = false;
          // Retry connection after delay
          setTimeout(connect, 1000);
        }
      } finally {
        sseConnected = false;
      }
    };

    void connect();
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

        startSseStream();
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
      const converted = convertTopLevelArgs(args);
      const headers: Record<string, string> = {
        "Content-Type": "application/json",
      };
      if (authToken) {
        headers.Authorization = `Bearer ${authToken}`;
      }

      const response = await fetch(`${baseUrl}/invoke/${cmd}`, {
        method: "POST",
        headers,
        body: JSON.stringify(converted),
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
          throw new Error(msg);
        }
        if ("result" in obj) {
          return obj.result;
        }
      }

      if (!response.ok) {
        throw new Error(`Command '${cmd}' failed with HTTP ${response.status}`);
      }

      return json;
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
