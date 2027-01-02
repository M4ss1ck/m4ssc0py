import { useState } from "preact/hooks";
import { api, Collision, Prompt } from "./api";
import { baseName, bytes } from "./format";
import { attempt } from "./store";

const date = (seconds: number | null) =>
  seconds === null
    ? "Date unknown"
    : new Date(seconds * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });

export function useConflict({ prompt }: { prompt: Prompt }) {
  const [forAll, setForAll] = useState(false);
  const answer = (choice: Collision) => attempt(api.answer(prompt.job, prompt.file, choice, forAll));
  const gap = (prompt.sourceModified ?? 0) - (prompt.targetModified ?? 0);
  const sides = [
    { name: "Yours", size: bytes(prompt.sourceSize), date: date(prompt.sourceModified), newer: gap > 0 },
    { name: prompt.target ? `In ${baseName(prompt.target)}` : "In the target", size: bytes(prompt.targetSize), date: date(prompt.targetModified), newer: gap < 0 },
  ];
  return { forAll, setForAll, answer, sides };
}

export function Conflict({ prompt }: { prompt: Prompt }) {
  const { forAll, setForAll, answer, sides } = useConflict({ prompt });
  return (
    <section class="view conflict" role="alert">
      <div>
        <h1>This file already exists</h1>
        <div class="path muted" title={prompt.name}>{prompt.name}</div>
      </div>
      <div class="versions">
        {sides.map((side) => (
          <div key={side.name}>
            <span class="muted">{side.name}</span>
            <strong>{side.size} {side.newer && <span class="ask">Newer</span>}</strong>
            <span>{side.date}</span>
          </div>
        ))}
      </div>
      <label class="check">
        <input type="checkbox" checked={forAll} onChange={(e) => setForAll(e.currentTarget.checked)} />
        Do the same for the rest of this job
      </label>
      <div class="row">
        <button type="button" class="primary" onClick={() => answer("overwrite")}>Overwrite</button>
        <button type="button" onClick={() => answer("rename")}>Keep both</button>
        <button type="button" onClick={() => answer("skip")}>Skip</button>
        <button type="button" class="quiet end" onClick={() => attempt(api.jobAction(prompt.job, "hold"))}>
          Decide later
        </button>
      </div>
    </section>
  );
}
