import { useRef, useState } from "preact/hooks";
import { api, Job } from "./api";
import { baseName, bytes, count, dropIndex, jobName, percent, targetsLabel, timeLeft } from "./format";
import { SpeedGraph } from "./SpeedGraph";
import { attempt, useStore } from "./store";

function label(job: Job, asking: boolean): string {
  if (asking) return "Needs answer";
  const { failed } = job.counts;
  switch (job.status) {
    case "scanning": return "Listing files";
    case "queued": return "Waiting";
    case "running": return `${percent(job)}%`;
    case "held": return job.error ? "Stopped" : "On hold";
    case "cancelled": return "Cancelled";
    case "done": return failed ? `${count(failed)} failed` : "Done";
  }
}

export function QueueList() {
  const { queue, show } = useStore();
  const list = useRef<HTMLOListElement>(null);
  const [drag, setDrag] = useState<{ from: number; to: number } | null>(null);
  const { jobs } = queue;

  // Pointer events, because native file drop turns off HTML drag and drop on Windows.
  const landing = (from: number, y: number) => {
    const rows = [...(list.current?.children ?? [])].map((li) => li.getBoundingClientRect());
    return dropIndex(rows.map((r) => r.top + r.height / 2), from, y);
  };
  const move = (job: Job, to: number) => {
    if (to >= 0 && to < jobs.length) attempt(api.moveJob(job.id, to));
  };

  return (
    <section class="view queue" aria-label="Queue">
      {jobs.length === 0 && <p class="muted">The queue is empty. Jobs you add run from top to bottom.</p>}
      <ol ref={list}>
        {jobs.map((job, i) => {
          const asking = queue.prompt?.job === job.id;
          const bad = job.counts.failed > 0 || job.error !== null;
          const active = queue.active?.job === job.id ? queue.active : null;
          const line =
            drag && drag.to === i && drag.to !== drag.from ? (drag.to > drag.from ? "line-after" : "line-before") : "";
          return (
            <li
              key={job.id}
              class={`job ${active ? "running" : ""} ${drag?.from === i ? "dragging" : ""} ${line}`}
            >
              <button
                type="button"
                class="handle"
                aria-label={`Reorder ${jobName(job.spec.sources)}. Use the up and down arrow keys.`}
                onPointerDown={(e) => {
                  e.currentTarget.setPointerCapture(e.pointerId);
                  setDrag({ from: i, to: i });
                }}
                onPointerMove={(e) => drag && setDrag({ ...drag, to: landing(drag.from, e.clientY) })}
                onPointerUp={() => {
                  if (drag && drag.to !== drag.from) move(jobs[drag.from], drag.to);
                  setDrag(null);
                }}
                onPointerCancel={() => setDrag(null)}
                onKeyDown={(e) => {
                  const step = e.key === "ArrowUp" ? -1 : e.key === "ArrowDown" ? 1 : 0;
                  if (step) {
                    e.preventDefault();
                    move(job, i + step);
                  }
                }}
              >
                <svg width="12" height="18" viewBox="0 0 12 18" aria-hidden="true">
                  {[3, 9].map((x) => [4, 9, 14].map((y) => <circle key={`${x}${y}`} cx={x} cy={y} r="1.3" />))}
                </svg>
              </button>
              <div class="job-body">
                <button type="button" class="job-line" title="Show files" onClick={() => show(job.id)}>
                  <strong>{jobName(job.spec.sources)}</strong>
                  <span class="muted path" title={job.spec.targets.join("\n")}>{targetsLabel(job.spec.targets)}</span>
                  <span class={asking ? "ask" : bad ? "bad" : "muted"}>{label(job, asking)}</span>
                </button>
                {active ? (
                  <>
                    <SpeedGraph job={job} />
                    <div class="stats">
                      <span>{bytes(job.doneBytes)} of {bytes(job.totalBytes)}</span>
                      <span>{queue.paused ? "Paused" : `${bytes(queue.speed)}/s`}</span>
                      {!queue.paused && job.secondsLeft !== null && <span>{timeLeft(job.secondsLeft)}</span>}
                    </div>
                    <div class="current">
                      <span class="path muted" title={active.name}>
                        {active.verifying ? "Verifying " : ""}{baseName(active.name)},{" "}
                        {active.size ? Math.min(100, Math.floor((active.done / active.size) * 100)) : 0}%
                        {active.others > 0 && ` and ${active.others} more`}
                      </span>
                      <button
                        type="button"
                        class="quiet"
                        onClick={() => attempt(api.skipCurrent(job.id, active.file))}
                      >
                        Skip file
                      </button>
                    </div>
                  </>
                ) : (
                  <span class={`bar ${bad ? "bar-bad" : job.status === "done" ? "bar-done" : ""}`}>
                    <span style={{ width: `${percent(job)}%` }} />
                  </span>
                )}
              </div>
            </li>
          );
        })}
      </ol>
      {jobs.some((j) => j.status === "done" || j.status === "cancelled") && (
        <button type="button" class="quiet clear" onClick={() => attempt(api.clearFinished())}>Clear finished</button>
      )}
    </section>
  );
}
