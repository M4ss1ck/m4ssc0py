import { open } from "@tauri-apps/plugin-dialog";
import { api, Collision, Operation } from "./api";
import { useState } from "preact/hooks";
import { baseName } from "./format";
import { Menu } from "./Menu";
import { attempt, useStore } from "./store";

const COLLISIONS: [Collision, string][] = [
  ["ask", "Ask me"],
  ["overwrite", "Overwrite it"],
  ["newer", "Overwrite if newer"],
  ["rename", "Keep both"],
  ["skip", "Skip it"],
];

export function JobForm({ zone }: { zone: "source" | "target" | null }) {
  const s = useStore();
  const recent = s.sourceHistory.filter((p) => !s.sourcePaths.includes(p)).slice(0, 3);

  const recentTargets = s.targetHistory.filter((p) => !s.targetPaths.includes(p)).slice(0, 4);
  const [draft, setDraft] = useState("");

  const browse = async (directory: boolean) => {
    const picked = await open({ directory, multiple: true, title: directory ? "Add folders" : "Add files" });
    if (picked) s.addSources(([] as string[]).concat(picked));
  };
  const browseTarget = async () => {
    const picked = await open({ directory: true, multiple: true, title: "Add target folders" });
    if (picked) s.addTargets(([] as string[]).concat(picked));
  };

  // A typed path counts as soon as it's there, so adding the job never ignores it.
  const typed = draft.trim();
  const addDraft = () => {
    if (typed) s.addTargets([typed]);
    setDraft("");
  };

  const addPattern = (input: HTMLInputElement) => {
    const pattern = input.value.trim();
    if (pattern && !s.blacklist.includes(pattern)) s.setForm({ blacklist: [...s.blacklist, pattern] });
    input.value = "";
  };

  const submit = (e: Event) => {
    e.preventDefault();
    const targets = typed ? [...s.targetPaths, typed] : s.targetPaths;
    addDraft();
    const add = api.addJob({
      sources: s.sourcePaths,
      targets,
      exclude: s.blacklist,
      gitignore: s.respectGitignore,
      keepSourceDir: s.includeSourceDir,
      collision: s.collisionMode,
      operation: s.operation,
      verify: s.verify,
    });
    attempt(add.then(() => s.jobAdded()));
  };

  return (
    <form class="view form" onSubmit={submit}>
      <div class="field">
        <span class="muted">From</span>
        <div class={`chips ${zone === "source" ? "dropping" : ""}`}>
          {s.sourcePaths.length === 0 && <span class="hint">Drop files or folders here</span>}
          {s.sourcePaths.map((path) => (
            <button key={path} type="button" class="chip" title={path} aria-label={`Remove ${path}`} onClick={() => s.removeSource(path)}>
              {baseName(path)} ×
            </button>
          ))}
        </div>
        <Menu label="Add">
          <button type="button" onClick={() => attempt(browse(false))}>Files</button>
          <button type="button" onClick={() => attempt(browse(true))}>Folder</button>
          {recent.length > 0 && <span class="muted">Recent</span>}
          {recent.map((path) => (
            <button key={path} type="button" class="recent" title={path} onClick={() => s.addSources([path])}>
              <bdi>{path}</bdi>
            </button>
          ))}
        </Menu>
      </div>

      <div class="field" data-drop="target">
        <label class="muted" for="target">To</label>
        <div class={`chips ${zone === "target" ? "dropping" : ""}`}>
          {s.targetPaths.map((path) => (
            <button
              key={path}
              type="button"
              class="chip"
              title={path}
              aria-label={`Remove ${path}`}
              onClick={() => s.setForm({ targetPaths: s.targetPaths.filter((p) => p !== path) })}
            >
              {baseName(path)} ×
            </button>
          ))}
          <input
            id="target"
            placeholder={s.targetPaths.length ? "Add another" : "Drop or type a folder"}
            value={draft}
            onInput={(e) => setDraft(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && typed) {
                e.preventDefault();
                addDraft();
              }
            }}
            onBlur={addDraft}
          />
        </div>
        <Menu label="Add">
          <button type="button" onClick={() => attempt(browseTarget())}>Folder</button>
          {recentTargets.length > 0 && <span class="muted">Recent</span>}
          {recentTargets.map((path) => (
            <button key={path} type="button" class="recent" title={path} onClick={() => s.addTargets([path])}>
              <bdi>{path}</bdi>
            </button>
          ))}
        </Menu>
      </div>

      <div class="field">
        <label class="muted" for="pattern">Leave out</label>
        <div class="chips">
          {s.blacklist.map((pattern) => (
            <button
              key={pattern}
              type="button"
              class="chip"
              aria-label={`Remove ${pattern}`}
              onClick={() => s.setForm({ blacklist: s.blacklist.filter((p) => p !== pattern) })}
            >
              {pattern} ×
            </button>
          ))}
          <input
            id="pattern"
            placeholder="Add, like *.tmp"
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                addPattern(e.currentTarget);
              }
            }}
            onBlur={(e) => addPattern(e.currentTarget)}
          />
        </div>
      </div>

      <div class="options">
        <select
          aria-label="Copy or move"
          value={s.operation}
          onChange={(e) => s.setForm({ operation: e.currentTarget.value as Operation })}
        >
          <option value="copy">Copy</option>
          <option value="move" disabled={s.targetPaths.length > 1}>Move</option>
        </select>
        <label class="exists">
          <span class="muted">If a file exists</span>
          <select
            value={s.collisionMode}
            onChange={(e) => s.setForm({ collisionMode: e.currentTarget.value as Collision })}
          >
            {COLLISIONS.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
          </select>
        </label>
      </div>
      <div class="options">
        <label>
          <input type="checkbox" checked={s.verify} onChange={(e) => s.setForm({ verify: e.currentTarget.checked })} />
          Verify copies
        </label>
        <label>
          <input
            type="checkbox"
            checked={s.includeSourceDir}
            onChange={(e) => s.setForm({ includeSourceDir: e.currentTarget.checked })}
          />
          Include source folder
        </label>
        <label>
          <input
            type="checkbox"
            checked={s.respectGitignore}
            onChange={(e) => s.setForm({ respectGitignore: e.currentTarget.checked })}
          />
          Respect .gitignore
        </label>
      </div>

      <button type="submit" class="primary submit" disabled={!s.sourcePaths.length || !(s.targetPaths.length || typed)}>
        Add to queue
      </button>
    </form>
  );
}
