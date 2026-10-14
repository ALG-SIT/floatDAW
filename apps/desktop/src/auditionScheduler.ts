type SendNote = (instanceId: string, note: number, velocity: number) => void;

/** Coalesces same-pitch audition releases and releases all outstanding notes when the owner unmounts. */
export class AuditionScheduler {
  private readonly timers = new Map<string, { instanceId: string; note: number; timer: ReturnType<typeof setTimeout> }>();

  constructor(private readonly send: SendNote, private readonly durationMs = 180) {}

  audition(instanceId: string, note: number, velocity = 96) {
    const key = JSON.stringify([instanceId, note]);
    const previous = this.timers.get(key);
    if (previous) {
      clearTimeout(previous.timer);
      this.send(previous.instanceId, previous.note, 0);
    }
    this.timers.delete(key);
    this.send(instanceId, note, velocity);
    if (velocity > 0) {
      const timer = setTimeout(() => {
        this.timers.delete(key);
        this.send(instanceId, note, 0);
      }, this.durationMs);
      this.timers.set(key, { instanceId, note, timer });
    }
  }

  dispose() {
    for (const { instanceId, note, timer } of this.timers.values()) {
      clearTimeout(timer);
      this.send(instanceId, note, 0);
    }
    this.timers.clear();
  }
}
