import type { Job } from "./api";
import { percent, traceShape } from "./format";

export function SpeedGraph({ job }: { job: Job }) {
  const pct = percent(job);
  const shape = traceShape(job.trace, pct);
  const step = shape.length > 1 ? pct / (shape.length - 1) : 0;
  const line = shape.map((h, i) => `${(i * step).toFixed(2)},${(100 - h * 85).toFixed(1)}`).join(" ");
  return (
    <svg class="graph" viewBox="0 0 100 100" preserveAspectRatio="none" role="img" aria-label={`${pct}% complete, with the copy speed so far`}>
      <rect class="graph-done" width={pct} height="100" />
      {shape.length > 1 && <polygon class="graph-speed" points={`0,100 ${line} ${pct},100`} />}
    </svg>
  );
}
