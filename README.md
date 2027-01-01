# m4ssc0py

A lightweight desktop file backup utility built with Tauri.

## Features

- Copy files and folders to one or more targets at the same time, or move them to one
- Queue several jobs and drag to reorder them; the queue survives a restart and waits for you to resume it
- Pause, set a speed limit, hold or cancel a job, skip a file, or choose what copies next
- See the state of every file, with search, filters and a CSV report
- Retry only the files that failed
- When a file exists: ask, overwrite, overwrite if newer, keep both, or skip
- Optional checksum verification of every copy
- Exclude files with glob patterns or `.gitignore` rules
- Drag and drop for sources and targets

## How copying works

Jobs run in the order of the queue. Inside a job, each file goes to every target at once,
from a pool of up to 32 threads, using the operating system's own copy call (the method used
by [fcp](https://github.com/Svetlitski/fcp)). RAM does its part through the system's file
cache: a file is read from disk once and the other targets are fed from memory.

Each copy is written to a hidden temporary file and renamed when complete, so stopping
halfway never damages a file that was already in the target.

Three targets, compared with a one-file-at-a-time loop, on a 16-thread desktop:

| Workload | Loop | Now |
| --- | --- | --- |
| 20,000 small files, ext4 | 2.2 s | 0.3 to 0.5 s (one target alone: 0.16 s) |
| Large files, same ext4 disk | limited by disk write speed | the same |

On btrfs and XFS, copies inside one volume share blocks instead of writing them again.
Turning on verification or a speed limit gives that up, because the app then has to read and
write the data itself. A speed limit also means one file at a time.

Times are until the copy finishes, as in any file manager; the system may still be
flushing to disk, so eject removable drives before unplugging them.

Good to know:

- One failing target doesn't stop the others.
- Move deletes an original only after its copy is complete. Folders that still hold files you
  left out stay where they are.
- Links to files are copied as files. Links to folders are not followed, and show up as skipped.
- On Linux, verification asks the system to read the copy back from the disk. On Windows and
  macOS it may be read from memory instead.
- Counts are per target: 10 files to 3 targets is 30 copies.
- Files are copied in parallel, so several can be in progress when you pause. On Linux they
  stop midway and continue later. On Windows and macOS the files in progress finish first,
  unless verification or a speed limit is on.
- If a target is inside a source folder, the backup's own output folder is left out of the copy.

Measure your own disks (targets must not exist yet):

```bash
cd src-tauri
cargo run --release --example bench_copy -- loop SOURCE_DIR TARGET_1 TARGET_2
cargo run --release --example bench_copy -- engine SOURCE_DIR TARGET_3 TARGET_4
```

## Development

```bash
pnpm install
pnpm tauri dev
```

Run the tests:

```bash
pnpm test
cd src-tauri && cargo test
```

## Build

```bash
pnpm tauri build
```

## License

MIT
