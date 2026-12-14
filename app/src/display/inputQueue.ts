// Input must reach the guest in the order it happened, but Tauri runs commands concurrently: a key-up could
// overtake its key-down. This queue sends one operation at a time, and merges a run of pointer moves into the last
// one (the guest only needs where the mouse ended up).

export interface QueuedOp {
  /** Pointer moves with the same `coalesceKey` replace each other while queued. */
  coalesceKey?: string;
  run: () => Promise<unknown>;
}

export class InputQueue {
  private queue: QueuedOp[] = [];
  private running = false;

  constructor(private onError: (e: unknown) => void = () => {}) {}

  push(op: QueuedOp): void {
    const last = this.queue[this.queue.length - 1];
    if (op.coalesceKey !== undefined && last?.coalesceKey === op.coalesceKey) {
      this.queue[this.queue.length - 1] = op;
    } else {
      this.queue.push(op);
    }
    void this.drain();
  }

  /** Resolves when everything queued so far has been sent. */
  async idle(): Promise<void> {
    while (this.running || this.queue.length > 0) {
      await new Promise((r) => setTimeout(r, 0));
    }
  }

  private async drain(): Promise<void> {
    if (this.running) return;
    this.running = true;
    try {
      for (;;) {
        const op = this.queue.shift();
        if (!op) break;
        try {
          await op.run();
        } catch (e) {
          this.onError(e);
        }
      }
    } finally {
      this.running = false;
    }
  }
}
