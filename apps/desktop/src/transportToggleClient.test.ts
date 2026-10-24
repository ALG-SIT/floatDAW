import { describe, expect, it } from "vitest";
import { MAX_ATTEMPTS, TransportToggleCancelled, TransportToggleClient, type TransportBackend } from "./transportToggleClient";

/** A fake backend with the ledger rules: tickets must be registered, ids replay, retired tickets are refused. */
function fakeBackend() {
  const live = new Set<string>();
  const results = new Map<string, boolean>();
  let generation = 0; let playing = false;
  const log: string[] = [];
  const gate = { current: null as Promise<void> | null };
  const fail = { next: 0, afterCommit: false };
  const registerGate = { current: null as Promise<void> | null };
  const releaseGate = { current: null as Promise<void> | null };
  const releaseFails = { value: false };
  const backend: TransportBackend = {
    async register() { if (registerGate.current) await registerGate.current; const t = `t${++generation}`; live.add(t); log.push(`register ${t}`); return t; },
    async release(ticket) {
      if (releaseGate.current) await releaseGate.current;
      if (releaseFails.value) throw new Error("backend unavailable");
      if (!live.delete(ticket)) throw new Error("unknown ticket");
      log.push(`release ${ticket}`);
    },
    async toggle(id) {
      const ticket = id.split(":")[0];
      if (!live.has(ticket)) throw new Error("unknown ticket");
      if (!results.has(id)) { playing = !playing; results.set(id, playing); log.push(`toggle ${id}`); }
      const result = results.get(id)!;
      if (gate.current) await gate.current;
      if (fail.next > 0) { fail.next -= 1; if (fail.afterCommit || true) throw new Error("ack lost"); }
      return { playing: result };
    },
  };
  return { backend, live, log, gate, fail, registerGate, releaseGate, releaseFails, state: () => playing };
}

describe("TransportToggleClient lifecycle", () => {
  it("100 open/press/close cycles leave no live ticket", async () => {
    const f = fakeBackend();
    for (let n = 0; n < 100; n += 1) {
      const client = new TransportToggleClient(f.backend);
      await client.toggle();
      await client.close();
      expect(f.live.size).toBe(0);
    }
  });

  it("presses are sent in order, one at a time, and share one ticket", async () => {
    const f = fakeBackend();
    let release!: () => void;
    f.gate.current = new Promise<void>(resolve => { release = resolve; });
    const client = new TransportToggleClient(f.backend);
    const first = client.toggle(); const second = client.toggle();
    await Promise.resolve(); await new Promise(r => setTimeout(r, 5));
    expect(f.log.filter(l => l.startsWith("toggle"))).toHaveLength(1); // second not sent while the first ACK is pending
    f.gate.current = null; release();
    await Promise.all([first, second]);
    expect(f.log.filter(l => l.startsWith("toggle"))).toEqual(["toggle t1:1", "toggle t1:2"]);
    expect(f.log.filter(l => l.startsWith("register"))).toHaveLength(1);
    expect(f.state()).toBe(false);
  });

  it("an ambiguous failure retries the SAME id and toggles exactly once", async () => {
    const f = fakeBackend();
    f.fail.next = 1;
    const client = new TransportToggleClient(f.backend);
    await client.toggle();
    expect(f.log.filter(l => l.startsWith("toggle"))).toEqual(["toggle t1:1"]);
    expect(f.state()).toBe(true);
  });

  it("close cancels unsent presses (they never reach the backend) and retires the ticket exactly once", async () => {
    const f = fakeBackend();
    let release!: () => void;
    f.gate.current = new Promise<void>(resolve => { release = resolve; });
    const client = new TransportToggleClient(f.backend);
    const inflight = client.toggle(); const queued = client.toggle(); const queued2 = client.toggle();
    await new Promise(r => setTimeout(r, 5));
    const closing = client.close();
    f.gate.current = null; release();
    await closing;
    await expect(inflight).resolves.toBeTruthy();
    await expect(queued).rejects.toBeInstanceOf(TransportToggleCancelled);
    await expect(queued2).rejects.toBeInstanceOf(TransportToggleCancelled);
    expect(f.log.filter(l => l.startsWith("toggle"))).toEqual(["toggle t1:1"]);
    expect(f.log.filter(l => l.startsWith("release"))).toEqual(["release t1"]);
    await expect(client.toggle()).rejects.toBeInstanceOf(TransportToggleCancelled);
    await client.close(); // idempotent
    expect(f.log.filter(l => l.startsWith("release"))).toHaveLength(1);
  });

  it("a refused ticket (project switched) is not re-registered for the failed press, only for the next one", async () => {
    const f = fakeBackend();
    const client = new TransportToggleClient(f.backend);
    await client.toggle();
    f.live.clear(); // the backend project changed: the old ticket is retired
    await expect(client.toggle()).rejects.toThrow("unknown ticket");
    expect(f.log.filter(l => l.startsWith("register"))).toHaveLength(1); // no automatic re-register
    expect(f.log.filter(l => l.startsWith("toggle"))).toHaveLength(1);    // and nothing re-sent to the new project
    await client.toggle();                                                  // next NEW press gets a new ticket
    expect(f.log.filter(l => l.startsWith("register"))).toHaveLength(2);
    expect(f.log.filter(l => l.startsWith("toggle"))).toEqual(["toggle t1:1", "toggle t2:3"]);
  });

  it("a persistent failure is attempted a bounded number of times then surfaced", async () => {
    const f = fakeBackend();
    f.fail.next = 99;
    const client = new TransportToggleClient(f.backend);
    await expect(client.toggle()).rejects.toThrow("ack lost");
    expect(f.fail.next).toBe(99 - MAX_ATTEMPTS);
    expect(f.log.filter(l => l.startsWith("toggle"))).toEqual(["toggle t1:1"]); // same id every attempt: one commit
  });

  const count = (log: string[], prefix: string) => log.filter(l => l.startsWith(prefix)).length;
  const deferred = () => { let open!: () => void; const promise = new Promise<void>(r => { open = r; }); return { promise, open }; };

  it("persistent ambiguous ACK failure + close x100 retires every ticket (live 0, releases 100)", async () => {
    const f = fakeBackend();
    for (let n = 0; n < 100; n += 1) {
      f.fail.next = MAX_ATTEMPTS;
      const client = new TransportToggleClient(f.backend);
      await expect(client.toggle()).rejects.toThrow("ack lost");
      await client.close();
    }
    expect(f.live.size).toBe(0);
    expect(count(f.log, "release")).toBe(100);
  });

  it("retry exhaustion retires the ticket by itself; the next NEW press gets a fresh ticket and the old id is never resent", async () => {
    const f = fakeBackend();
    f.fail.next = MAX_ATTEMPTS;
    const client = new TransportToggleClient(f.backend);
    await expect(client.toggle()).rejects.toThrow("ack lost");
    expect(f.live.size).toBe(0); // released without close()
    expect(f.log.filter(l => l.startsWith("toggle"))).toEqual(["toggle t1:1"]);
    await client.toggle();
    expect(f.log.filter(l => /^(register|release)/.test(l))).toEqual(["register t1", "release t1", "register t2"]);
    expect(f.log.filter(l => l.startsWith("toggle"))).toEqual(["toggle t1:1", "toggle t2:2"]);
    await client.close();
    expect(f.live.size).toBe(0);
  });

  it("a retired ticket rejects any retry of its ids (retire is final)", async () => {
    const f = fakeBackend();
    f.fail.next = MAX_ATTEMPTS;
    const client = new TransportToggleClient(f.backend);
    await expect(client.toggle()).rejects.toThrow("ack lost");
    const before = f.state();
    await expect(f.backend.toggle("t1:1")).rejects.toThrow("unknown ticket");
    expect(f.state()).toBe(before);
  });

  it("close while the ACK is lost: the committed press is retried with the same id, queued presses are cancelled, ticket released once", async () => {
    const f = fakeBackend();
    const gate = deferred();
    f.gate.current = gate.promise;
    f.fail.next = MAX_ATTEMPTS;
    const client = new TransportToggleClient(f.backend);
    const inflight = client.toggle(); const queued = client.toggle(); const queued2 = client.toggle();
    inflight.catch(() => undefined);
    await new Promise(r => setTimeout(r, 5));
    const closing = client.close();
    f.gate.current = null; gate.open();
    await closing;
    await expect(inflight).rejects.toThrow("ack lost");
    await expect(queued).rejects.toBeInstanceOf(TransportToggleCancelled);
    await expect(queued2).rejects.toBeInstanceOf(TransportToggleCancelled);
    expect(f.log.filter(l => l.startsWith("toggle"))).toEqual(["toggle t1:1"]);
    expect(f.state()).toBe(true); // toggled exactly once despite 3 attempts
    expect(count(f.log, "release")).toBe(1);
    expect(f.live.size).toBe(0);
  });

  it("concurrent and repeated close() calls wait for the same settlement", async () => {
    const f = fakeBackend();
    const client = new TransportToggleClient(f.backend);
    await client.toggle();
    const release = deferred();
    f.releaseGate.current = release.promise;
    let settled = 0;
    const first = client.close().then(() => { settled += 1; });
    const second = client.close().then(() => { settled += 1; });
    await new Promise(r => setTimeout(r, 5));
    expect(settled).toBe(0); // release still pending: neither call returned early
    release.open();
    await Promise.all([first, second]);
    expect(settled).toBe(2);
    await client.close();
    expect(f.live.size).toBe(0);
    expect(count(f.log, "release")).toBe(1);
  });

  it("close during a pending registration cancels the press and still releases the late ticket", async () => {
    const f = fakeBackend();
    const gate = deferred();
    f.registerGate.current = gate.promise;
    const client = new TransportToggleClient(f.backend);
    const pending = client.toggle();
    pending.catch(() => undefined);
    await new Promise(r => setTimeout(r, 5));
    const closing = client.close();
    gate.open();
    await closing;
    await expect(pending).rejects.toBeInstanceOf(TransportToggleCancelled);
    expect(count(f.log, "toggle")).toBe(0);
    expect(f.live.size).toBe(0);
    expect(count(f.log, "release")).toBe(1);
  });

  it("when the backend is unavailable the release failure is contained: close settles and the ticket is forgotten", async () => {
    const f = fakeBackend();
    f.fail.next = MAX_ATTEMPTS;
    f.releaseFails.value = true;
    const client = new TransportToggleClient(f.backend);
    await expect(client.toggle()).rejects.toThrow("ack lost");
    await expect(client.close()).resolves.toBeUndefined();
    expect(count(f.log, "release")).toBe(0); // native lifecycle is the last guarantee
    expect(count(f.log, "toggle")).toBe(1);
  });

  it("reopening after close starts from a fresh ticket and fresh sequence space", async () => {
    const f = fakeBackend();
    const a = new TransportToggleClient(f.backend);
    f.fail.next = MAX_ATTEMPTS;
    await expect(a.toggle()).rejects.toThrow("ack lost");
    await a.close();
    const b = new TransportToggleClient(f.backend);
    await b.toggle();
    expect(f.log.filter(l => l.startsWith("toggle"))).toEqual(["toggle t1:1", "toggle t2:1"]);
    await b.close();
    expect(f.live.size).toBe(0);
  });
});
