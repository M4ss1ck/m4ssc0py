import { create } from "zustand";
import { persist } from "zustand/middleware";
import { canRun, watch } from "./compact";
import type { Collision, Frame, JobSpec, Operation, Snapshot } from "./api";

const HISTORY = 10;
const remember = (list: string[], path: string) =>
  [path, ...list.filter((p) => p !== path)].slice(0, HISTORY);

export type View = "new" | "queue" | "settings" | number;

interface State {
  /** The backend owns the queue. This is its latest snapshot. */
  queue: Snapshot;
  /** The window shows one thing at a time. A number is the job with that id. */
  view: View;
  error: string | null;
  /** Unknown until the backend answers. */
  frame: Frame | null;
  /** Jobs that ran while the compact window was open. It shows how they ended. */
  watched: number[];
  /** The user tried to close the window with work left. */
  closing: boolean;

  sourcePaths: string[];
  targetPaths: string[];
  sourceHistory: string[];
  targetHistory: string[];
  blacklist: string[];
  respectGitignore: boolean;
  includeSourceDir: boolean;
  collisionMode: Collision;
  operation: Operation;
  verify: boolean;

  setQueue: (queue: Snapshot) => void;
  show: (view: View) => void;
  setError: (error: unknown) => void;
  setFrame: (frame: Frame) => void;
  setClosing: (closing: boolean) => void;
  addSources: (paths: string[]) => void;
  removeSource: (path: string) => void;
  addTargets: (paths: string[]) => void;
  jobAdded: () => void;
  /** Fills the form with the folders of a job, to add it again with the current options. */
  copyAgain: (spec: JobSpec) => void;
  setForm: (
    values: Partial<
      Pick<
        State,
        | "targetPaths"
        | "blacklist"
        | "respectGitignore"
        | "includeSourceDir"
        | "collisionMode"
        | "operation"
        | "verify"
      >
    >,
  ) => void;
}

/** Version 0 stored a single `targetPath` string. */
export function migrate(persisted: unknown): State {
  const { targetPath, ...rest } = persisted as Partial<State> & { targetPath?: string };
  return { ...rest, targetPaths: rest.targetPaths ?? (targetPath ? [targetPath] : []) } as State;
}

export const useStore = create<State>()(
  persist(
    (set) => ({
      queue: { jobs: [], paused: false, speedLimit: 0, speed: 0, notice: null, active: null, prompt: null },
      view: "new",
      error: null,
      frame: null,
      watched: [],
      closing: false,

      sourcePaths: [],
      targetPaths: [],
      sourceHistory: [],
      targetHistory: [],
      blacklist: ["node_modules", "dist"],
      respectGitignore: false,
      includeSourceDir: true,
      collisionMode: "ask",
      operation: "copy",
      verify: false,

      setQueue: (queue) =>
        set((s) => {
          const gone = typeof s.view === "number" && !queue.jobs.some((j) => j.id === s.view);
          return {
            queue,
            view: gone ? "queue" : s.view,
            watched: s.frame?.compact ? watch(s.watched, s.frame.pasted, queue) : s.watched,
            // The work ended while the question was on screen.
            closing: s.closing && queue.jobs.some(canRun),
          };
        }),
      setFrame: (frame) =>
        set((s) => ({ frame, watched: frame.compact ? watch(s.watched, frame.pasted, s.queue) : [] })),
      setClosing: (closing) => set({ closing }),
      show: (view) => set({ view, error: null }),
      setError: (error) => set({ error: error === null ? null : String(error) }),
      addSources: (paths) =>
        set((s) => ({
          sourcePaths: [...new Set([...s.sourcePaths, ...paths])],
          sourceHistory: paths.reduce(remember, s.sourceHistory),
        })),
      removeSource: (path) => set((s) => ({ sourcePaths: s.sourcePaths.filter((p) => p !== path) })),
      addTargets: (paths) =>
        set((s) => ({ targetPaths: [...new Set([...s.targetPaths, ...paths])] })),
      // Move is destructive, so it never carries over to the next job.
      jobAdded: () =>
        set((s) => ({
          view: "queue",
          error: null,
          sourcePaths: [],
          operation: "copy",
          targetHistory: s.targetPaths.reduce(remember, s.targetHistory),
        })),
      // The list of what to leave out stays as it is in the form: a job keeps the one it was
      // added with, so this is how a change to the list reaches files it left out.
      copyAgain: (spec) =>
        set({
          view: "new",
          error: null,
          sourcePaths: spec.sources,
          targetPaths: spec.targets,
          includeSourceDir: spec.keepSourceDir,
          operation: "copy",
        }),
      setForm: (values) => set(values),
    }),
    {
      name: "m4ssc0py-storage",
      version: 1,
      migrate,
      partialize: (s) => ({
        sourcePaths: s.sourcePaths,
        targetPaths: s.targetPaths,
        sourceHistory: s.sourceHistory,
        targetHistory: s.targetHistory,
        blacklist: s.blacklist,
        respectGitignore: s.respectGitignore,
        includeSourceDir: s.includeSourceDir,
        collisionMode: s.collisionMode,
        verify: s.verify,
      }),
    },
  ),
);

/** Runs a command and shows its error, if any. */
export function attempt(action: Promise<unknown>) {
  const { setError } = useStore.getState();
  action.then(() => setError(null), setError);
}
