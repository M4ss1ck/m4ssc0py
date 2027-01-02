import { describe, expect, it } from "vitest";
import { bytes, dropIndex, jobLabel, jobName, percent, timeLeft, traceShape, visibleRange } from "./format";

describe("format", () => {
  it("prints sizes without rolling over to 1000", () => {
    expect([0, 999, 1000, 999_949, 999_950, 5e12].map(bytes)).toEqual([
      "0 B", "999 B", "1.0 KB", "999.9 KB", "1.0 MB", "5.0 TB",
    ]);
  });
  it("prints the time left", () => {
    expect([5, 90, 3570, 3600, 5400].map(timeLeft)).toEqual([
      "less than a minute left", "2 min left", "1 h left", "1 h left", "1 h 30 min left",
    ]);
  });
  it("names jobs from unix and windows paths", () => {
    expect(jobName(["/home/a/photos/"])).toBe("photos");
    expect(jobName(["C:\\data\\x", "D:\\y"])).toBe("x and 1 more");
  });
  it("only shows 100% when the job is done", () => {
    const job = { doneBytes: 10, totalBytes: 10, totalFiles: 2, counts: { waiting: 1, copied: 1, skipped: 0, failed: 0 } };
    expect(percent({ ...job, status: "running" })).toBe(99);
    expect(percent({ ...job, status: "done" })).toBe(100);
    expect(percent({ ...job, status: "running", totalBytes: 0 })).toBe(50);
    expect(percent({ ...job, status: "scanning", totalBytes: 0, totalFiles: 0 })).toBe(0);
  });
  it("fills gaps in the speed graph", () => {
    expect(traceShape([0, 10, 0, 20, 0, 0], 67)).toEqual([0.5, 0.5, 0.5, 1, 1]);
    expect(traceShape([0, 0], 100)).toEqual([0, 0]);
  });
  it("finds where a dragged job lands", () => {
    const middles = [10, 30, 50];
    expect(dropIndex(middles, 0, 5)).toBe(0);
    expect(dropIndex(middles, 0, 60)).toBe(2);
    expect(dropIndex(middles, 2, 0)).toBe(0);
    expect(dropIndex(middles, 1, 32)).toBe(1);
  });
  it("loads only the rows in view", () => {
    expect(visibleRange(0, 320, 32, 100_000)).toEqual({ offset: 0, limit: 30 });
    expect(visibleRange(32_000, 320, 32, 100_000)).toEqual({ offset: 990, limit: 30 });
    expect(visibleRange(32_000, 320, 32, 5)).toEqual({ offset: 0, limit: 30 });
  });

  it("says when a job is paused, unless something else stops it", () => {
    const job = {
      doneBytes: 4, totalBytes: 10, totalFiles: 1, error: null,
      counts: { waiting: 1, copied: 0, skipped: 0, failed: 0 },
    };
    expect(jobLabel({ ...job, status: "running" }, false, false)).toBe("40%");
    expect(jobLabel({ ...job, status: "running" }, false, true)).toBe("Paused at 40%");
    expect(jobLabel({ ...job, status: "queued" }, false, true)).toBe("Paused");
    expect(jobLabel({ ...job, status: "running" }, true, true)).toBe("Needs answer");
    expect(jobLabel({ ...job, status: "held" }, false, true)).toBe("On hold");
    expect(jobLabel({ ...job, status: "done" }, false, true)).toBe("Done");
  });
});
