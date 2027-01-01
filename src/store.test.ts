import { beforeEach, describe, expect, it } from "vitest";
import type { Job, Snapshot } from "./api";
import { migrate, useStore } from "./store";

const queue = (...ids: number[]): Snapshot => ({
  jobs: ids.map((id) => ({ id }) as Job),
  paused: false, speedLimit: 0, speed: 0, notice: null, active: null, prompt: null,
});
const s = () => useStore.getState();

describe("store", () => {
  beforeEach(() => useStore.setState(useStore.getInitialState(), true));

  it("returns to the queue when the open job is removed, but leaves the form open", () => {
    s().setQueue(queue(1, 2));
    expect(s().view).toBe("new");
    s().show(2);
    s().setQueue(queue(1, 2));
    expect(s().view).toBe(2);
    s().setQueue(queue(1));
    expect(s().view).toBe("queue");
  });

  it("keeps sources unique and recent ones first", () => {
    s().addSources(["/a", "/b", "/a"]);
    s().addSources(["/a"]);
    expect(s().sourcePaths).toEqual(["/a", "/b"]);
    expect(s().sourceHistory).toEqual(["/a", "/b"]);
  });

  it("collects several targets and keeps them unique", () => {
    s().addTargets(["/a", "/b"]);
    s().addTargets(["/a"]);
    expect(s().targetPaths).toEqual(["/a", "/b"]);
  });

  it("carries over the single target that older versions saved", () => {
    expect(migrate({ targetPath: "/old", blacklist: [] })).toEqual({ targetPaths: ["/old"], blacklist: [] });
    expect(migrate({ targetPath: "" })).toEqual({ targetPaths: [] });
  });

  it("clears the sources and the move choice after adding a job", () => {
    s().addSources(["/a"]);
    s().addTargets(["/t"]);
    s().setForm({ operation: "move", verify: true });
    s().jobAdded();
    expect(s()).toMatchObject({
      view: "queue", sourcePaths: [], operation: "copy", verify: true, targetPaths: ["/t"], targetHistory: ["/t"],
    });
  });
});
