import { invoke } from "@tauri-apps/api/core";

export type Collision = "ask" | "overwrite" | "newer" | "rename" | "skip";
export type Operation = "copy" | "move";
export type FileStatus = "waiting" | "copied" | "skipped" | "failed";
export type JobStatus = "scanning" | "queued" | "running" | "held" | "cancelled" | "done";

export interface JobSpec {
  sources: string[];
  targets: string[];
  exclude: string[];
  gitignore: boolean;
  keepSourceDir: boolean;
  collision: Collision;
  operation: Operation;
  verify: boolean;
}

export interface Job {
  id: number;
  spec: JobSpec;
  status: JobStatus;
  counts: Record<FileStatus, number>;
  totalFiles: number;
  totalBytes: number;
  doneBytes: number;
  secondsLeft: number | null;
  trace: number[];
  error: string | null;
  revision: number;
}

export interface ActiveFile {
  job: number;
  file: number;
  name: string;
  verifying: boolean;
  done: number;
  size: number;
  /** Files being copied at the same time as this one. */
  others: number;
}

export interface Prompt {
  job: number;
  file: number;
  name: string;
  /** Set when the job has several targets. */
  target: string | null;
  sourceSize: number;
  sourceModified: number | null;
  targetSize: number;
  targetModified: number | null;
}

export interface Snapshot {
  jobs: Job[];
  paused: boolean;
  speedLimit: number;
  speed: number;
  notice: string | null;
  active: ActiveFile | null;
  prompt: Prompt | null;
}

export interface FileRow {
  id: number;
  name: string;
  /** Set when the job has several targets. */
  target: string | null;
  size: number;
  status: FileStatus;
  detail: string | null;
  active: boolean;
  upNext: boolean;
}

export interface Selection {
  ids?: number[];
  filter?: FileStatus;
  search?: string;
}

export type JobAction = "hold" | "resume" | "cancel" | "remove" | "retryFailed";
export type FileAction = "skip" | "putBack" | "copyNext";

/** "takeover" sends Ctrl+V to this app. "menu" adds an entry to the right-click menu. */
export type Feature = "takeover" | "menu";

export interface FileManager {
  id: string;
  name: string;
  /** It is installed on this computer. */
  found: boolean;
  takeover: { on: boolean; blocked: string | null };
  menu: { on: boolean; blocked: string | null };
  note: string;
}

/** What the window shows, and what it knows about pastes. The backend owns it. */
export interface Frame {
  compact: boolean;
  /** A paste started the app, so the compact window closes by itself when the work is done. */
  byPaste: boolean;
  /** Jobs pasted since the app started. */
  pasted: number[];
}

export const api = {
  frame: () => invoke<Frame>("view_state"),
  setCompact: (compact: boolean) => invoke("set_compact", { compact }),
  /** Without `force`, it stays open if there is work left. */
  closeWindow: (force: boolean) => invoke("close_window", { force }),
  fileManagers: () => invoke<FileManager[]>("file_managers"),
  setFileManager: (id: string, feature: Feature, on: boolean) => invoke("set_file_manager", { id, feature, on }),
  state: () => invoke<Snapshot>("queue_state"),
  addJob: (spec: JobSpec) => invoke<number>("add_job", { spec }),
  setPaused: (paused: boolean) => invoke("set_paused", { paused }),
  dismissNotice: () => invoke("dismiss_notice"),
  setSpeedLimit: (bytesPerSecond: number) => invoke("set_speed_limit", { bytesPerSecond }),
  moveJob: (id: number, to: number) => invoke("move_job", { id, to }),
  clearFinished: () => invoke("clear_finished"),
  jobAction: (id: number, action: JobAction) => invoke("job_action", { id, action }),
  skipCurrent: (id: number, file: number) => invoke("skip_current", { id, file }),
  fileAction: (id: number, action: FileAction, selection: Selection) =>
    invoke("file_action", { id, action, selection }),
  listFiles: (id: number, filter: FileStatus | null, search: string, offset: number, limit: number) =>
    invoke<{ total: number; rows: FileRow[] }>("list_files", { id, filter, search, offset, limit }),
  answer: (id: number, file: number, choice: Collision, forAll: boolean) =>
    invoke("answer_conflict", { id, file, choice, forAll }),
  saveReport: (id: number, path: string) => invoke("save_report", { id, path }),
};
