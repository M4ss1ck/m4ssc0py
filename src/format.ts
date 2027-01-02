import type { Job } from "./api";

const UNITS = ["B", "KB", "MB", "GB", "TB", "PB"];

/** Decimal units, as disks and the speed limits use them. */
export function bytes(n: number): string {
  let unit = 0;
  // 999.95 would round up to "1000.0", so it belongs to the next unit already.
  while (n >= 999.95 && unit < UNITS.length - 1) {
    n /= 1000;
    unit++;
  }
  return `${unit === 0 ? Math.round(n) : n.toFixed(1)} ${UNITS[unit]}`;
}

export function timeLeft(seconds: number): string {
  if (seconds < 60) return "less than a minute left";
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min left`;
  const hours = Math.floor(minutes / 60);
  return minutes % 60 ? `${hours} h ${minutes % 60} min left` : `${hours} h left`;
}

export const count = (n: number) => n.toLocaleString("en-US");

export function baseName(path: string): string {
  return path.split(/[/\\]/).filter(Boolean).pop() ?? path;
}

export function jobName(sources: string[]): string {
  const first = baseName(sources[0] ?? "");
  return sources.length > 1 ? `${first} and ${sources.length - 1} more` : first;
}

export const targetsLabel = (targets: string[]) =>
  targets.length > 1 ? `${targets.length} targets: ${targets.map(baseName).join(", ")}` : (targets[0] ?? "");

export function percent(job: Pick<Job, "status" | "doneBytes" | "totalBytes" | "counts" | "totalFiles">): number {
  if (job.status === "done") return 100;
  const [done, total] =
    job.totalBytes > 0
      ? [job.doneBytes, job.totalBytes]
      : [job.totalFiles - job.counts.waiting, job.totalFiles];
  // 100% is only for finished jobs.
  return total > 0 ? Math.min(99, Math.floor((done / total) * 100)) : 0;
}

/** The state of a job in a few words. */
export function jobLabel(
  job: Parameters<typeof percent>[0] & Pick<Job, "error">,
  asking: boolean,
  paused: boolean,
): string {
  if (asking) return "Needs answer";
  const { failed } = job.counts;
  switch (job.status) {
    case "scanning": return "Listing files";
    case "queued": return paused ? "Paused" : "Waiting";
    case "running": return paused ? `Paused at ${percent(job)}%` : `${percent(job)}%`;
    case "held": return job.error ? "Stopped" : "On hold";
    case "cancelled": return "Cancelled";
    case "done": return failed ? `${count(failed)} failed` : "Done";
  }
}

/** Heights from 0 to 1 for the speed graph, up to `pct`. Gaps repeat the speed before them. */
export function traceShape(trace: number[], pct: number): number[] {
  const shown = trace.slice(0, Math.ceil((pct / 100) * trace.length));
  const peak = Math.max(...shown, 1);
  let last = shown.find((v) => v > 0) ?? 0;
  return shown.map((v) => (last = v || last) / peak);
}

/** Where a dragged row lands, given the middle of every row and the pointer. */
export function dropIndex(middles: number[], from: number, y: number): number {
  return middles.filter((middle, i) => i !== from && middle < y).length;
}

/** The slice of rows to load for a scroll position. */
export function visibleRange(scrollTop: number, height: number, row: number, total: number) {
  const spare = 10;
  const offset = Math.max(0, Math.min(total, Math.floor(scrollTop / row)) - spare);
  return { offset, limit: Math.ceil(height / row) + spare * 2 };
}
