import { save } from "@tauri-apps/plugin-dialog";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { api, Job, JobAction } from "./api";
import { baseName, bytes, count, jobName, percent } from "./format";
import { FileTable } from "./FileTable";
import { Menu } from "./Menu";
import { attempt, useStore } from "./store";

export function JobPanel({ job }: { job: Job }) {
  const { show, copyAgain, queue: { paused } } = useStore();
  const { spec, counts, status } = job;
  const act = (action: JobAction) => attempt(api.jobAction(job.id, action));
  const over = status === "done" || status === "cancelled";

  const leftOut = spec.gitignore ? [...spec.exclude, "what .gitignore lists"] : spec.exclude;

  const report = async () => {
    const path = await save({
      title: "Save report",
      defaultPath: `${jobName(spec.sources)}.csv`,
      filters: [{ name: "CSV", extensions: ["csv"] }],
    });
    if (path) await api.saveReport(job.id, path);
  };

  return (
    <div class="view job-view">
      <header class="row">
        <button type="button" class="quiet back" aria-label="Back to the queue" onClick={() => show("queue")}>‹</button>
        <div class="title" title={`${spec.operation === "move" ? "Move" : "Copy"} to ${spec.targets.join(", ")}`}>
          <h1 class="path">{jobName(spec.sources)}</h1>
        </div>
        <span class="muted">
          {status === "scanning"
            ? "Listing files"
            : `${paused && !over && status !== "held" ? "Paused, " : ""}${percent(job)}%, ${bytes(job.doneBytes)} of ${bytes(job.totalBytes)}`}
        </span>
        {counts.failed > 0 ? (
          <button type="button" class="primary" onClick={() => act("retryFailed")}>Retry {count(counts.failed)}</button>
        ) : status === "cancelled" ? (
          <button type="button" onClick={() => act("resume")}>Start again</button>
        ) : status === "held" ? (
          <button type="button" onClick={() => act("resume")}>Resume</button>
        ) : (
          !over && <button type="button" title="Let the other jobs run first" onClick={() => act("hold")}>Hold</button>
        )}
        <Menu label="More">
          {counts.failed > 0 && !over && (
            <button type="button" onClick={() => act(status === "held" ? "resume" : "hold")}>
              {status === "held" ? "Resume" : "Hold"}
            </button>
          )}
          {counts.failed > 0 && status === "cancelled" && (
            <button type="button" onClick={() => act("resume")}>Start again</button>
          )}
          {spec.targets.map((target) => (
            <button key={target} type="button" title={target} onClick={() => attempt(revealItemInDir(target))}>
              {spec.targets.length > 1 ? `Show ${baseName(target)}` : "Show target folder"}
            </button>
          ))}
          <button type="button" title="Uses what the form leaves out now" onClick={() => copyAgain(spec)}>
            New job from this one
          </button>
          <button type="button" disabled={status === "scanning"} onClick={() => attempt(report())}>Save report</button>
          {over ? (
            <button type="button" onClick={() => act("remove")}>Remove from queue</button>
          ) : (
            <button type="button" onClick={() => act("cancel")}>Cancel job</button>
          )}
        </Menu>
      </header>
      {job.error && <p class="bad path" role="alert" title={job.error}>{job.error}</p>}
      {leftOut.length > 0 && (
        <p class="muted path" title="Set when the job was added. To change it, choose More, New job from this one.">
          Leaves out {leftOut.join(", ")}
        </p>
      )}
      <FileTable job={job} />
    </div>
  );
}
