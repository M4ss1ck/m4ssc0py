import type { Job, Snapshot } from "./api";
import { baseName, bytes, count, percent } from "./format";

/** It has work left, and nothing but the whole queue being paused stops it. */
export const canRun = (job: Pick<Job, "status">) =>
  job.status === "scanning" || job.status === "queued" || job.status === "running";

export interface Focus {
  job: Job;
  /** Other jobs with work left. */
  others: number;
  /** Jobs that have to finish before this one starts. */
  before: number;
  /** All the work ended well, so there is nothing left to tell. */
  clean: boolean;
}

const failed = (job: Job) => job.counts.failed > 0 || (job.status === "held" && job.error !== null);

/** The one job the compact window shows. `watched` are the jobs that ran while it was open. */
export function focus(queue: Pick<Snapshot, "jobs" | "paused" | "prompt">, watched: number[]): Focus | null {
  const open = queue.jobs.filter(canRun);
  const isWatched = (job: Job) => watched.includes(job.id);
  if (open.length) {
    const asking = open.find((j) => j.id === queue.prompt?.job);
    // A paste can land behind an old queue that waits to be resumed.
    const mine = queue.paused ? open.find(isWatched) : undefined;
    const job = asking ?? mine ?? open[0];
    return { job, others: open.length - 1, before: open.indexOf(job), clean: false };
  }
  const ended = queue.jobs.filter(isWatched);
  // Bad news first: it must not hide behind a later job that went well.
  const job = ended.find(failed) ?? ended.find((j) => j.status === "held") ?? ended[ended.length - 1];
  // An earlier job that the user cancelled is no news to them.
  return job ? { job, others: 0, before: 0, clean: job.status === "done" && !failed(job) } : null;
}

/** Adds the jobs that are running or about to. */
export function watch(watched: number[], pasted: number[], queue: Pick<Snapshot, "jobs" | "paused">): number[] {
  const running = queue.paused ? [] : queue.jobs.filter(canRun).map((j) => j.id);
  const next = new Set([...watched, ...pasted, ...running]);
  return next.size === watched.length ? watched : [...next];
}

/** Bytes say little about empty files, so those are counted. */
export function amount(job: Job): string {
  return job.totalBytes > 0
    ? `${bytes(job.doneBytes)} of ${bytes(job.totalBytes)}`
    : `${count(job.totalFiles - job.counts.waiting)} of ${files(job.totalFiles)}`;
}

export const files = (n: number) => `${count(n)} ${n === 1 ? "file" : "files"}`;

export const place = (targets: string[]) =>
  targets.length > 1 ? `${targets.length} targets` : baseName(targets[0] ?? "");

/** For the title bar, and so for the taskbar. */
export function windowTitle(shown: Focus | null, queue: Pick<Snapshot, "paused" | "prompt">): string {
  if (!shown) return "m4ssc0py";
  const { job } = shown;
  if (queue.prompt) return "Needs answer";
  if (canRun(job) && queue.paused) return `Paused at ${percent(job)}%`;
  switch (job.status) {
    case "scanning": return "Listing files";
    case "held": return job.error ? "Stopped" : "On hold";
    case "cancelled": return "Cancelled";
    case "done": return job.counts.failed ? `${count(job.counts.failed)} failed` : "Done";
    default: return `${percent(job)}% ${job.spec.operation === "move" ? "moved" : "copied"}`;
  }
}
