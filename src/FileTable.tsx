import { useEffect, useRef, useState } from "preact/hooks";
import { api, FileAction, FileRow, FileStatus, Job } from "./api";
import { baseName, bytes, count, visibleRange } from "./format";
import { attempt } from "./store";

const ROW = 26;
const RELOAD_EVERY = 250;
const TABS: [FileStatus | null, string][] = [
  [null, "All"],
  ["waiting", "Waiting"],
  ["copied", "Copied"],
  ["skipped", "Skipped"],
  ["failed", "Failed"],
];
const WORDS: Record<FileStatus, string> = {
  waiting: "Waiting",
  copied: "Copied",
  skipped: "Skipped",
  failed: "Failed",
};

/** Mount with the job's id as `key`: selection and filters belong to one job. */
export function FileTable({ job }: { job: Job }) {
  const scroller = useRef<HTMLDivElement>(null);
  const [filter, setFilter] = useState<FileStatus | null>(null);
  const [search, setSearch] = useState("");
  const [range, setRange] = useState({ offset: 0, limit: 40 });
  const [page, setPage] = useState({ total: 0, offset: 0, rows: [] as FileRow[] });
  // "all" means everything the filter and search match, loaded or not.
  const [picked, setPicked] = useState<Set<number> | "all">(new Set());

  const measure = (total = page.total) => {
    const el = scroller.current;
    if (!el) return;
    const next = visibleRange(el.scrollTop, el.clientHeight, ROW, total);
    setRange((r) => (r.offset === next.offset && r.limit === next.limit ? r : next));
  };
  useEffect(() => {
    const observer = new ResizeObserver(() => measure());
    observer.observe(scroller.current!);
    return () => observer.disconnect();
  }, [page.total]);

  const query = `${filter} ${range.offset} ${range.limit} ${search}`;
  const last = useRef({ query: "", at: 0, ticket: 0 });
  useEffect(() => {
    // Scrolling and filtering load at once. Progress reloads at most four times a second.
    const fresh = last.current.query !== query;
    const wait = fresh ? 0 : Math.max(0, last.current.at + RELOAD_EVERY - Date.now());
    const timer = setTimeout(() => {
      const ticket = last.current.ticket + 1;
      last.current = { query, at: Date.now(), ticket };
      api.listFiles(job.id, filter, search, range.offset, range.limit).then(
        ({ total, rows }) => {
          if (ticket === last.current.ticket) setPage({ total, rows, offset: range.offset });
        },
        () => {}, // The job was removed while the request was on its way.
      );
    }, wait);
    return () => clearTimeout(timer);
  }, [job.id, job.revision, job.status, query]);

  const show = (change: () => void) => {
    change();
    setPicked(new Set());
    if (scroller.current) scroller.current.scrollTop = 0;
    setRange((r) => ({ ...r, offset: 0 }));
  };

  const pickedCount = picked === "all" ? page.total : picked.size;
  const isPicked = (id: number) => picked === "all" || picked.has(id);
  const toggle = (id: number) => {
    setPicked((old) => {
      // Unticking one row of "all" keeps the rest of the loaded rows.
      const next = new Set(old === "all" ? page.rows.map((r) => r.id) : old);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  };
  const act = (action: FileAction) => {
    const selection = picked === "all" ? { filter: filter ?? undefined, search } : { ids: [...picked].sort((a, b) => a - b) };
    attempt(api.fileAction(job.id, action, selection).then(() => setPicked(new Set())));
  };

  const total = { ...job.counts, all: job.totalFiles };
  const below = Math.max(0, page.total - page.offset - page.rows.length);

  const several = job.spec.targets.length > 1;

  return (
    <section class="files" aria-label="Files">
      {pickedCount > 0 && (
        <div class="row picked">
          <span>{count(pickedCount)} selected</span>
          <button type="button" onClick={() => act("copyNext")}>Copy next</button>
          <button type="button" onClick={() => act("skip")}>Skip</button>
          <button type="button" title="Queue skipped or failed files again" onClick={() => act("putBack")}>
            Put back
          </button>
          <button type="button" class="quiet" onClick={() => setPicked(new Set())}>Clear</button>
        </div>
      )}
      <div class="row tabs" hidden={pickedCount > 0}>
        {/* Empty groups would only crowd a small window. */}
        {TABS.filter(([value]) => value === null || value === filter || total[value] > 0).map(([value, name]) => (
          <button
            key={name}
            type="button"
            class="tab"
            aria-pressed={filter === value}
            onClick={() => show(() => setFilter(value))}
          >
            {name} <span>{count(total[value ?? "all"])}</span>
          </button>
        ))}
        <input
          type="search"
          aria-label="Find a file"
          placeholder="Find a file"
          value={search}
          onInput={(e) => {
            const text = e.currentTarget.value;
            show(() => setSearch(text));
          }}
        />
      </div>
      <div class="scroller" ref={scroller} onScroll={() => measure()}>
        <table aria-rowcount={page.total + 1}>
          <thead>
            <tr>
              <th scope="col" class="c-pick">
                <input
                  type="checkbox"
                  aria-label="Select every file shown"
                  checked={page.total > 0 && pickedCount === page.total}
                  onChange={(e) => setPicked(e.currentTarget.checked ? "all" : new Set())}
                />
              </th>
              <th scope="col">File</th>
              {several && <th scope="col" class="c-target">Target</th>}
              <th scope="col" class="c-size">Size</th>
              <th scope="col" class="c-state">State</th>
            </tr>
          </thead>
          <tbody>
            {page.offset > 0 && <tr aria-hidden="true" style={{ height: `${page.offset * ROW}px` }} />}
            {page.rows.map((row) => {
              const state = row.active ? "Copying" : row.upNext ? "Up next" : WORDS[row.status];
              return (
                <tr key={row.id} class={`file ${row.status} ${row.active ? "active" : ""}`}>
                  <td>
                    <input
                      type="checkbox"
                      aria-label={`Select ${row.name}`}
                      checked={isPicked(row.id)}
                      onChange={() => toggle(row.id)}
                    />
                  </td>
                  <td class="c-name" title={row.name}><bdi>{row.name}</bdi></td>
                  {several && <td title={row.target ?? undefined}>{baseName(row.target ?? "")}</td>}
                  <td class="c-size">{bytes(row.size)}</td>
                  <td title={row.detail ?? undefined}>{row.detail ?? state}</td>
                </tr>
              );
            })}
            {below > 0 && <tr aria-hidden="true" style={{ height: `${below * ROW}px` }} />}
          </tbody>
        </table>
        {page.total === 0 && job.status !== "scanning" && (
          <p class="muted empty">{search ? "No file matches your search." : "No files here."}</p>
        )}
      </div>
    </section>
  );
}
