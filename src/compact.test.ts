import { beforeEach, describe, expect, it } from "vitest";
import type { Job, JobStatus, Snapshot } from "./api";
import { amount, focus, place, watch, windowTitle } from "./compact";
import { useStore } from "./store";

const job = (id: number, status: JobStatus, more: Partial<Job> = {}): Job => ({
  id, status, error: null, totalFiles: 10, totalBytes: 1000, doneBytes: 420, secondsLeft: null, trace: [], revision: 0,
  counts: { waiting: 6, copied: 4, skipped: 0, failed: 0 },
  spec: { sources: ["/a"], targets: ["/b"], exclude: [], gitignore: false, keepSourceDir: true, collision: "ask", operation: "copy", verify: false },
  ...more,
});
const failed = { counts: { waiting: 0, copied: 9, skipped: 0, failed: 1 } };
const queue = (jobs: Job[], more: Partial<Snapshot> = {}): Snapshot => ({
  jobs, paused: false, speedLimit: 0, speed: 0, notice: null, active: null, prompt: null, ...more,
});
const prompt = (id: number) => ({ job: id }) as Snapshot["prompt"];

describe("focus", () => {
  it("shows the first job with work left and counts the others", () => {
    const q = queue([job(1, "done"), job(2, "held"), job(3, "running"), job(4, "queued")]);
    expect(focus(q, [3, 4])).toMatchObject({ job: { id: 3 }, others: 1, before: 0, clean: false });
  });

  it("shows the job that asks", () => {
    expect(focus(queue([job(1, "queued"), job(2, "running")], { prompt: prompt(2) }), [])?.job.id).toBe(2);
  });

  it("shows a paste that waits behind a restored queue, and what is before it", () => {
    const jobs = [job(1, "queued"), job(2, "queued"), job(3, "queued")];
    expect(focus(queue(jobs, { paused: true }), [3])).toMatchObject({ job: { id: 3 }, before: 2 });
    expect(focus(queue(jobs), [3])).toMatchObject({ job: { id: 1 }, before: 0 });
  });

  it("ignores jobs that ended before the window opened", () => {
    expect(focus(queue([job(1, "done", failed)]), [])).toBeNull();
    expect(focus(queue([job(1, "done", failed), job(2, "done")]), [2])).toMatchObject({ job: { id: 2 }, clean: true });
  });

  it("is not clean after a failure, a cancel or a stop, and shows the failure first", () => {
    expect(focus(queue([job(1, "done", failed), job(2, "done")]), [1, 2])).toMatchObject({ job: { id: 1 }, clean: false });
    expect(focus(queue([job(1, "done"), job(2, "cancelled")]), [1, 2])).toMatchObject({ job: { id: 2 }, clean: false });
    expect(focus(queue([job(1, "held"), job(2, "done")]), [1, 2])).toMatchObject({ job: { id: 1 }, clean: false });
    expect(focus(queue([job(1, "held", { error: "gone" }), job(2, "done")]), [1, 2])).toMatchObject({ job: { id: 1 }, clean: false });
  });
});

it("is clean when the last job went well after an earlier one was cancelled", () => {
  expect(focus(queue([job(1, "cancelled"), job(2, "done")]), [1, 2])).toMatchObject({ job: { id: 2 }, clean: true });
});

describe("watch", () => {
  it("adds pastes and jobs that run, but not a restored queue", () => {
    const q = queue([job(1, "queued"), job(2, "done")]);
    expect(watch([], [2], q)).toEqual([2, 1]);
    expect(watch([], [2], { ...q, paused: true })).toEqual([2]);
  });
  it("returns the same list when nothing is new", () => {
    const list = [1];
    expect(watch(list, [1], queue([job(1, "running")]))).toBe(list);
  });
});

describe("texts", () => {
  const title = (j: Job, more: Partial<Snapshot> = {}) => {
    const q = queue([j], more);
    return windowTitle(focus(q, [j.id]), q);
  };
  it("names the state in the title bar", () => {
    expect(title(job(1, "running"))).toBe("42% copied");
    expect(title(job(1, "running", { spec: { ...job(1, "running").spec, operation: "move" } }))).toBe("42% moved");
    expect(title(job(1, "running"), { paused: true })).toBe("Paused at 42%");
    expect(title(job(1, "running"), { prompt: prompt(1) })).toBe("Needs answer");
    expect(title(job(1, "done", failed))).toBe("1 failed");
    expect(windowTitle(null, queue([]))).toBe("m4ssc0py");
  });
  it("counts files when there are no bytes", () => {
    expect(amount(job(1, "running"))).toBe("420 B of 1.0 KB");
    expect(amount(job(1, "running", { totalBytes: 0 }))).toBe("4 of 10 files");
  });
  it("names the target", () => {
    expect(place(["/media/Backup"])).toBe("Backup");
    expect(place(["/"])).toBe("/");
    expect(place(["/a", "/b"])).toBe("2 targets");
  });
});

describe("store", () => {
  beforeEach(() => useStore.setState(useStore.getInitialState(), true));
  const s = () => useStore.getState();

  it("remembers what ran while compact, and starts over in the full window", () => {
    s().setFrame({ compact: true, byPaste: true, pasted: [] });
    s().setQueue(queue([job(7, "running")]));
    expect(s().watched).toEqual([7]);
    s().setFrame({ compact: false, byPaste: true, pasted: [] });
    expect(s().watched).toEqual([]);
  });

  it("drops the question about closing when the work ends", () => {
    s().setClosing(true);
    s().setQueue(queue([job(1, "running")]));
    expect(s().closing).toBe(true);
    s().setQueue(queue([job(1, "done")]));
    expect(s().closing).toBe(false);
  });
});
