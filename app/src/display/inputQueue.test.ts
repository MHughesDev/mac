import { describe, expect, it } from "vitest";
import { InputQueue } from "./inputQueue";

describe("InputQueue", () => {
  it("sends in order, one at a time, even when an earlier call is slower", async () => {
    const q = new InputQueue();
    const log: string[] = [];
    const op = (name: string, ms: number) => ({
      run: async () => {
        log.push(`start ${name}`);
        await new Promise((r) => setTimeout(r, ms));
        log.push(`end ${name}`);
      },
    });
    q.push(op("down", 20));
    q.push(op("up", 0));
    await q.idle();
    expect(log).toEqual(["start down", "end down", "start up", "end up"]);
  });

  it("merges queued pointer moves into the last one but keeps clicks", async () => {
    const q = new InputQueue();
    const sent: string[] = [];
    let release!: () => void;
    const gate = new Promise<void>((r) => {
      release = r;
    });
    q.push({ run: async () => void (await gate) }); // holds the queue while the rest pile up
    for (const p of ["1,1", "2,2", "3,3"]) q.push({ coalesceKey: "move", run: async () => void sent.push(`move ${p}`) });
    q.push({ run: async () => void sent.push("click") });
    for (const p of ["4,4", "5,5"]) q.push({ coalesceKey: "move", run: async () => void sent.push(`move ${p}`) });
    release();
    await q.idle();
    expect(sent).toEqual(["move 3,3", "click", "move 5,5"]);
  });

  it("reports a failure and carries on", async () => {
    const errors: unknown[] = [];
    const q = new InputQueue((e) => errors.push(e));
    const sent: string[] = [];
    q.push({ run: () => Promise.reject(new Error("closed")) });
    q.push({ run: async () => void sent.push("next") });
    await q.idle();
    expect(errors).toHaveLength(1);
    expect(sent).toEqual(["next"]);
  });
});
