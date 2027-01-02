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
- Press Ctrl+V in your file manager and the copy or move runs here, as one job
- A small window with only the progress for pastes, and the full one a click away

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
- Files are copied in parallel, so several can be in progress when you pause. On Linux
  and Windows they stop midway and continue later. On macOS the files in progress finish first,
  unless verification or a speed limit is on.
- A job keeps the list of what to leave out that it was added with, and shows it. After changing
  the list, open the job and choose **More**, **New job from this one**.
- If a target is inside a source folder, the backup's own output folder is left out of the copy.

Measure your own disks (targets must not exist yet):

```bash
cd src-tauri
cargo run --release --example bench_copy -- loop SOURCE_DIR TARGET_1 TARGET_2
cargo run --release --example bench_copy -- engine SOURCE_DIR TARGET_3 TARGET_4
```

## Paste from your file manager

Copy or cut files as usual, press Ctrl+V in a folder, and m4ssc0py gets one job instead of the
file manager doing the work. Turn it on in the app, under **Settings**, for each file manager.
It is off until you do. A separate switch adds **Paste with m4ssc0py** to the right-click menu.

| File manager | How Ctrl+V gets here | Needs | Ran on X11 | Ran on Wayland |
| --- | --- | --- | --- | --- |
| Nemo | Python extension | nemo-python | 6.8 | untested |
| Caja | Python extension | python3-caja | 1.26 | untested |
| Nautilus (Files) | Python extension | python3-nautilus | 50; untested before 43 | untested |
| Dolphin | Qt plugin and its own menu entry | Dolphin 24.02 or newer (Qt 6) | 25.12, 26.12 | 25.12 |
| Thunar | GTK module | GTK 3 | 4.20 | untested |
| PCManFM-Qt | Qt plugin | Qt 6, log out and in | 2.3; desktop icons untested | untested |
| Windows Explorer | Background process that watches for Ctrl+V | nothing | **untested** | |

"Ran" means a real copy and a real cut went through m4ssc0py in that version, on a private test
display. On Windows the code builds but nobody has run it yet, on any version. It is written for
folder windows, Windows 11 tabs, the desktop, and file dialogs.

What to expect:

- **Normal paste is the fallback.** If m4ssc0py is missing or can't take the job, the file manager
  pastes as it always did, once.
- **These always use normal paste:** pasting into the folder the files came from, links and
  folders with a link anywhere inside (many `node_modules` have them), network locations such as
  `sftp://`, folders you can't write to, and anything that isn't a file.
- **Text stays text.** Ctrl+V while renaming or in the address bar pastes text. The file list
  must have the focus for a paste to come here.
- **Existing files:** m4ssc0py asks, and can use one answer for the rest of the job.
- **A paused queue stays paused.** The job is added and the window comes forward.
- **Two presses are two pastes,** unless the first is still being answered. Holding the key may also
  add more than one job in Nemo, Caja, Thunar and Nautilus.
- **Cut:** an original is deleted only after its copy is complete. The clipboard is emptied as soon
  as the job is accepted, so a second Ctrl+V can't start the move again.
- **The Paste entry in menus and toolbars is not changed.** Only Ctrl+V is, plus the extra entry.

Limits:

- Restart the file manager after changing a switch. Settings says when you have to log out instead.
- Flatpak and Snap file managers are not supported.
- Dolphin gets its plugin when you start it from the menu, the panel or by opening a folder. For
  that, its menu entry is copied to `~/.local/share/applications`. If you already have your own
  copy there, it is left alone and you depend on the next point.
- PCManFM-Qt, and Dolphin started in any other way (a terminal, a keyboard shortcut, "show in
  folder"), get the plugin from variables set at login by Plasma, LXQt or systemd. Other desktops
  may not set them. Some Qt programs may print a harmless "no such plugin" line.
- The Thunar module is loaded by every GTK 3 program of your user, and does nothing outside Thunar.
  If your desktop sets its own list of GTK modules, that list wins and Ctrl+V stays normal.
- If a paste is refused after you have moved to another folder, nothing is pasted and a notification
  says so. That needs `notify-send` (package libnotify-bin or libnotify).
- On Wayland, the menu entries of Nemo, Dolphin, Thunar and PCManFM-Qt need `wl-clipboard`.
- On Windows, programs running as administrator, old-style dialogs, and libraries use normal
  paste. On Windows 11 the menu entry is under **Show more options**.

To remove it, turn the switches off. On Linux, do that before uninstalling the package, or run:

```bash
m4ssc0py --remove-integrations
```

Thunar may keep its own list of custom actions (`~/.config/Thunar/uca.xml`) without our entry.
On Windows the uninstaller removes everything. With an AppImage, the integration finds the file again after you
move it, once you have opened the app from its new place.

### The compact window

When a paste starts the app, it opens a small window with the progress, **Pause** and **Cancel**.
**Advanced** opens the full window, and **Compact** in its toolbar goes back while there is work left.
Starting the app yourself always opens the full window, and a paste that arrives then is added to
its queue.

- After a paste that went well, the compact window closes by itself in 4 seconds and the job is not
  kept in the queue. Jobs that failed or that you cancelled stay there.
- It stays open if a file failed, with the reason and a button to retry.
- Closing either window with work left asks first. What is left waits in the queue.

### From a script

```bash
m4ssc0py --paste-into ~/Backup --copy notes.txt photos
m4ssc0py --paste-into ~/Backup --cut old.log
m4ssc0py --paste-into ~/Backup
```

The last one takes the files from the clipboard. The exit code is 0 when the app took the job, 1
when it refused, and 2 when the command is wrong.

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

On Linux, the Thunar module needs a C compiler and the GTK 3 headers, and the Dolphin and PCManFM-Qt
plugin needs Qt 6 (`qt6-base-dev` and `qt6-base-dev-tools` on Debian and Ubuntu). Without them the
app still builds, and Settings says that Ctrl+V is not available there. Set
`M4SSC0PY_REQUIRE_PLUGINS=1` to make the build fail instead.

## Release

```bash
pnpm release 1.2.3
```

Tests the code, pushes the tag `v1.2.3`, waits for GitHub to build it and publishes the downloads.
Nothing is published if a build fails. It also opens a pull request with the version change. Needs
the [GitHub CLI](https://cli.github.com).

The release notes list the pull requests merged since the last published release. To see them for
a tag that is already pushed:

```bash
./scripts/release-notes.sh v1.2.3
```

## License

MIT
