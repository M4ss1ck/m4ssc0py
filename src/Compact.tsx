import { useEffect, useRef, useState } from "preact/hooks";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, Job } from "./api";
import { amount, canRun, files, Focus, focus, place, windowTitle } from "./compact";
import { useConflict } from "./Conflict";
import { baseName, count, jobName, percent, timeLeft } from "./format";
import { attempt, useStore } from "./store";

const CLOSE_AFTER = 4;

/** The small window a paste opens: one job, its progress, and a way to the full window. */
export function Compact() {
  const { queue, watched } = useStore();
  const shown = focus(queue, watched);
  const title = windowTitle(shown, queue);
  useEffect(() => void getCurrentWindow().setTitle(title), [title]);
  useEffect(() => () => void getCurrentWindow().setTitle("m4ssc0py"), []);

  if (queue.prompt) return <CompactConflict key={`${queue.prompt.job} ${queue.prompt.file}`} prompt={queue.prompt} />;
  if (!shown) return <div class="compact"><div class="actions"><Advanced /></div></div>;
  return canRun(shown.job) ? <Progress {...shown} /> : <Outcome key={shown.job.id} {...shown} />;
}

function Advanced({ job }: { job?: number }) {
  return (
    <button type="button" class="quiet mode" onClick={() => openAdvanced(job)}>
      <svg viewBox="0 0 14 14" aria-hidden="true"><path d="M8 2h4v4M12 2 8 6M6 12H2V8M2 12l4-4" /></svg>
      Advanced
    </button>
  );
}

function openAdvanced(job?: number) {
  useStore.getState().show(job ?? "queue");
  attempt(api.setCompact(false));
}

const Bar = ({ value, look = "" }: { value: number | null; look?: string }) => (
  <span
    class={`bar ${value === null ? "bar-unknown" : look}`}
    role="progressbar"
    aria-label="Progress"
    aria-valuemin={0}
    aria-valuemax={100}
    aria-valuenow={value ?? undefined}
  >
    <span style={value === null ? undefined : { width: `${value}%` }} />
  </span>
);

function Progress({ job, others, before }: Focus) {
  const { queue } = useStore();
  const { paused, notice } = queue;
  const scanning = job.status === "scanning";
  const pct = percent(job);
  const line = paused ? notice ?? `Paused, ${amount(job)}` : scanning ? "Listing files" : amount(job);
  const cancel = async () => {
    await api.jobAction(job.id, "cancel");
    // A pause with nothing left to resume would only hold back the next paste.
    if (paused && !others) await api.setPaused(false);
  };
  return (
    <section class="compact">
      <header>
        <h1 class="path" title={job.spec.sources.join("\n")}>
          {job.spec.operation === "move" ? "Moving" : "Copying"} {jobName(job.spec.sources)}
        </h1>
        {!scanning && <strong>{pct}%</strong>}
      </header>
      <div class="line muted">
        <span class="path" title={job.spec.targets.join("\n")}>to {place(job.spec.targets)}</span>
        {others > 0 && (
          <button type="button" class="link" onClick={() => openAdvanced()}>
            {before > 0 ? `${count(before)} ${before === 1 ? "job" : "jobs"} before this one` : `${count(others)} more waiting`}
          </button>
        )}
      </div>
      <Bar value={scanning && !paused ? null : pct} look={paused ? "bar-done" : ""} />
      <div class="line">
        <span class="path" title={line}>{line}</span>
        {!paused && !scanning && job.secondsLeft !== null && <span class="muted">{timeLeft(job.secondsLeft)}</span>}
      </div>
      <div class="actions">
        <Advanced />
        {paused ? (
          <>
            <button type="button" onClick={() => attempt(cancel())}>Cancel</button>
            <button type="button" class="primary" onClick={() => attempt(api.setPaused(false))}>Resume</button>
          </>
        ) : (
          <>
            <button type="button" onClick={() => attempt(api.setPaused(true))}>Pause</button>
            <button type="button" onClick={() => attempt(cancel())}>Cancel</button>
          </>
        )}
      </div>
    </section>
  );
}

/** Why the first file failed. The rest are in the full window. */
function useReason(job: Job) {
  const [reason, setReason] = useState("");
  const { failed } = job.counts;
  useEffect(() => {
    if (!failed) return;
    api.listFiles(job.id, "failed", "", 0, 1).then(
      ({ rows: [row] }) => row && setReason(`${baseName(row.name)}: ${row.detail ?? "unknown error"}`),
      () => {},
    );
  }, [job.id, job.revision]);
  return reason;
}

function Outcome({ job, clean }: Focus) {
  const byPaste = useStore((s) => s.frame?.byPaste ?? false);
  const reason = useReason(job);
  const { status, counts, spec } = job;
  const act = (action: "resume" | "retryFailed") => attempt(api.jobAction(job.id, action));
  const close = () => attempt(api.closeWindow(false));
  const moved = spec.operation === "move" ? "moved" : "copied";
  const pct = percent(job);
  const where = place(spec.targets);
  const arrived = `${count(counts.copied)} of ${files(job.totalFiles)} ${spec.targets.length > 1 ? "copied to" : counts.copied === 1 ? "is in" : "are in"} ${where}`;

  const leaves = clean && byPaste;
  const [left, setLeft] = useState(CLOSE_AFTER);
  useEffect(() => {
    if (!leaves) return setLeft(CLOSE_AFTER);
    const timer = setInterval(() => setLeft((n) => n - 1), 1000);
    return () => clearInterval(timer);
  }, [leaves]);
  useEffect(() => {
    if (leaves && left <= 0) close();
  }, [leaves, left]);

  const view =
    status === "held" && job.error
      ? { title: "Stopped", sub: arrived, line: job.error, look: "bar-bad" }
      : counts.failed > 0
        ? { title: `${files(counts.failed)} ${counts.failed === 1 ? "was" : "were"} not ${moved}`, sub: arrived, line: reason, look: "bar-bad" }
        : status === "done"
          ? {
              title: `${spec.operation === "move" ? "Moved" : "Copied"} ${jobName(spec.sources)}`,
              sub: `to ${where}`,
              line: `${files(counts.copied)}${counts.skipped ? `, ${count(counts.skipped)} skipped` : ""}`,
              look: "",
            }
          : { title: status === "held" ? "On hold" : "Cancelled", sub: arrived, line: amount(job), look: "bar-done" };

  return (
    <section class="compact" role="status">
      <header>
        <h1 class="path" title={spec.sources.join("\n")}>{view.title}</h1>
        {view.look !== "bar-bad" && <strong>{pct}%</strong>}
      </header>
      <div class="line muted"><span class="path" title={spec.targets.join("\n")}>{view.sub}</span></div>
      <Bar value={pct} look={view.look} />
      <div class="line">
        <span class="path" title={view.line}>{view.line}</span>
        {leaves && <span class="muted">Closing in {Math.max(left, 1)} s</span>}
      </div>
      <div class="actions">
        <Advanced job={clean ? undefined : job.id} />
        {status === "done" && counts.failed === 0 ? (
          <button type="button" onClick={close}>Close</button>
        ) : status === "cancelled" ? (
          <>
            <button type="button" onClick={() => act("resume")}>Start again</button>
            <button type="button" class="primary" onClick={close}>Close</button>
          </>
        ) : (
          <>
            <button type="button" onClick={close}>Close</button>
            {status === "held" ? (
              <button type="button" class="primary" onClick={() => act("resume")}>{job.error ? "Try again" : "Resume"}</button>
            ) : (
              <button type="button" class="primary" onClick={() => act("retryFailed")}>Retry {count(counts.failed)}</button>
            )}
          </>
        )}
      </div>
    </section>
  );
}

function CompactConflict(props: Parameters<typeof useConflict>[0]) {
  const { prompt } = props;
  const { forAll, setForAll, answer, sides } = useConflict(props);
  return (
    <section class="compact" role="alert">
      <h1>This file already exists</h1>
      <div class="path muted" title={prompt.name}>{prompt.name}</div>
      <div class="sides">
        {sides.map((side) => (
          <div key={side.name} class="side">
            <span class="muted path" title={side.name}>{side.name}</span>
            <strong>{side.size}</strong>
            <span class="path">{side.date}</span>
            <span class="ask">{side.newer && "Newer"}</span>
          </div>
        ))}
      </div>
      <label class="check">
        <input type="checkbox" checked={forAll} onChange={(e) => setForAll(e.currentTarget.checked)} />
        Do the same for the rest of this job
      </label>
      <div class="actions">
        <Advanced />
        <button type="button" onClick={() => answer("skip")}>Skip</button>
        <button type="button" onClick={() => answer("rename")}>Keep both</button>
        <button type="button" class="primary" onClick={() => answer("overwrite")}>Overwrite</button>
      </div>
    </section>
  );
}

/** Asked in both windows, because closing either one stops the work. */
export function CloseQuestion() {
  const { queue, watched, setClosing } = useStore();
  const shown = focus(queue, watched);
  const keep = useRef<HTMLButtonElement>(null);
  useEffect(() => keep.current?.focus(), []);
  if (!shown) return null;
  return (
    <section
      class="compact"
      role="alertdialog"
      aria-label="Close before it finishes?"
      onKeyDown={(e) => e.key === "Escape" && setClosing(false)}
    >
      <h1>Close before it finishes?</h1>
      <p class="muted reason">
        {jobName(shown.job.spec.sources)} is at {percent(shown.job)}%. What is left waits in the queue until you
        open m4ssc0py again and resume it.
      </p>
      <div class="actions">
        <span />
        <button type="button" onClick={() => attempt(api.closeWindow(true))}>Close</button>
        <button type="button" class="primary" ref={keep} onClick={() => setClosing(false)}>Keep open</button>
      </div>
    </section>
  );
}
