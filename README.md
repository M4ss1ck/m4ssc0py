# m4ssc0py

A lightweight desktop file backup utility built with Tauri.

## Features

- Copy files and folders to one or more target directories at the same time
- Drag-and-drop support for source and target paths
- Blacklist patterns to exclude files (glob syntax)
- Respect `.gitignore` rules
- Collision handling: overwrite, skip, or rename
- Real-time progress tracking

## How copying works

Each file goes to every target at once, from a pool of up to 32 threads, using the
operating system's own copy call (the method used by
[fcp](https://github.com/Svetlitski/fcp)). RAM does its part through the system's file
cache: a file is read from disk once and the other targets are fed from memory.

Three targets, compared with the previous one-file-at-a-time loop, on a 16-thread
desktop with an NVMe drive:

| Workload | Before | Now |
| --- | --- | --- |
| 20,000 small files, ext4 | 4.5 s | 0.29 s (one target alone: 0.23 s) |
| Large files, same ext4 disk | limited by disk write speed | the same |
| Large files, same btrfs or XFS volume | instant (blocks are shared, not copied) | the same |

Times are until the copy finishes, as in any file manager; the system may still be
flushing to disk, so eject removable drives before unplugging them.

Good to know:

- One failing target doesn't stop the others.
- Counts are per target: 10 files to 3 targets is 30 copies.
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

Run the copy engine tests:

```bash
cd src-tauri && cargo test
```

## Build

```bash
pnpm tauri build
```

## License

MIT
