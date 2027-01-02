import { useEffect, useState } from "preact/hooks";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { api, Snapshot } from "./api";
import { Conflict } from "./Conflict";
import { percent } from "./format";
import { JobForm } from "./JobForm";
import { JobPanel } from "./JobPanel";
import { QueueList } from "./QueueList";
import { Settings } from "./Settings";
import { attempt, useStore } from "./store";
import "@fontsource/ibm-plex-sans/latin-400.css";
import "@fontsource/ibm-plex-sans/latin-500.css";
import "@fontsource/ibm-plex-sans/latin-600.css";
import "./App.css";

const LIMITS = [0, 1e6, 5e6, 10e6, 25e6, 50e6, 100e6, 250e6];

/** Native file drops: onto the target field to add targets, anywhere else to add sources. */
function useFileDrop() {
  const [zone, setZone] = useState<"source" | "target" | null>(null);
  useEffect(() => {
    const zoneAt = ({ x, y }: { x: number; y: number }) => {
      const scale = window.devicePixelRatio;
      const hit = document.elementFromPoint(x / scale, y / scale);
      return hit?.closest("[data-drop=target]") ? "target" : "source";
    };
    const stop = getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (payload.type === "leave") return setZone(null);
      const over = zoneAt(payload.position);
      if (payload.type !== "drop") return setZone(over);
      setZone(null);
      const { addSources, addTargets, show } = useStore.getState();
      if (!payload.paths.length) return;
      if (over === "target") {
        addTargets(payload.paths);
      } else {
        addSources(payload.paths);
        show("new");
      }
    });
    return () => void stop.then((f) => f());
  }, []);
  return zone;
}

export default function App() {
  const { queue, view, error, setQueue, show, setError } = useStore();
  const zone = useFileDrop();

  useEffect(() => {
    const stop = listen<Snapshot>("queue-changed", (e) => setQueue(e.payload));
    // Listen first, then load, so no change falls in between.
    stop.then(api.state).then((first) => {
      setQueue(first);
      if (first.jobs.length) show("queue");
    }, setError);
    const pasted = listen("job-pasted", () => show("queue"));
    return () => {
      void stop.then((f) => f());
      void pasted.then((f) => f());
    };
  }, []);

  const job = queue.jobs.find((j) => j.id === view);
  const open = queue.jobs.filter((j) => j.status !== "done" && j.status !== "cancelled").length;
  const running = queue.jobs.find((j) => j.status === "running");
  const message = error ?? queue.notice;

  return (
    <div class="app">
      <header class="toolbar">
        <nav>
          <button type="button" aria-current={view === "new" ? "page" : undefined} onClick={() => show("new")}>
            New job
          </button>
          <button type="button" aria-current={view !== "new" && view !== "settings" ? "page" : undefined} onClick={() => show("queue")}>
            Queue {queue.prompt ? <span class="ask">needs answer</span> : open > 0 && <span>{open}</span>}
          </button>
          <button type="button" aria-current={view === "settings" ? "page" : undefined} onClick={() => show("settings")}>
            Settings
          </button>
        </nav>
        <select
          aria-label="Speed limit"
          title="Speed limit"
          value={queue.speedLimit}
          onChange={(e) => attempt(api.setSpeedLimit(Number(e.currentTarget.value)))}
        >
          {LIMITS.map((n) => <option key={n} value={n}>{n ? `Max ${n / 1e6} MB/s` : "Full speed"}</option>)}
        </select>
        <button type="button" disabled={!open && !queue.paused} onClick={() => attempt(api.setPaused(!queue.paused))}>
          {queue.paused ? "Resume" : "Pause"}
        </button>
        {running && <span class="overall" style={{ width: `${percent(running)}%` }} />}
      </header>

      <main>
        {view === "new" ? (
          <JobForm zone={zone} />
        ) : view === "settings" ? (
          <Settings />
        ) : queue.prompt ? (
          <Conflict key={`${queue.prompt.job} ${queue.prompt.file}`} prompt={queue.prompt} />
        ) : job ? (
          <JobPanel key={job.id} job={job} />
        ) : (
          <QueueList />
        )}
      </main>

      {message && (
        <p class={`banner ${error ? "bad" : ""}`} role="alert">
          <span>{message}</span>
          <button
            type="button"
            class="quiet"
            onClick={() => (error ? setError(null) : attempt(api.dismissNotice()))}
          >
            Dismiss
          </button>
        </p>
      )}
      {zone && view !== "new" && <div class="drop-hint">Drop to start a new job</div>}
    </div>
  );
}
