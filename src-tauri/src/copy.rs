//! Copies or moves one file. Data goes to a temporary file next to the target and is renamed
//! into place at the end, so an interrupted copy never damages a file that was already there.

use crate::queue::{Collision, Operation};
use crate::scan::numbered;
use std::fs::{self, File, FileTimes, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem as win;
use xxhash_rust::xxh3::Xxh3;

#[derive(Clone, Copy)]
pub enum Stop {
    /// Leave the file waiting: the job was held, cancelled or removed, or the app is closing.
    Requeue,
    Skip,
}

pub enum Outcome {
    Copied(Option<String>),
    Skipped(String),
    Failed(String),
    Requeue,
    DiskFull,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Phase {
    Copying,
    Verifying,
}

/// The queue's side of a copy: pausing, stopping, pacing and questions.
pub trait Control {
    /// The step size under a speed limit, or `None` at full speed.
    fn limited_step(&self) -> Option<usize>;
    /// Reserves a target name against the other copies in progress.
    fn claim(&mut self, dest: &Path) -> bool;
    /// Reports `bytes` of work. Blocks while paused or over the speed limit.
    fn advance(&mut self, phase: Phase, bytes: u64) -> Result<(), Stop>;
    fn start_phase(&mut self, phase: Phase) -> Result<(), Stop>;
    fn ask(&mut self, source: &Metadata, existing: &Metadata) -> Result<Collision, Stop>;
}

pub struct Request<'a> {
    pub src: &'a Path,
    pub dest: &'a Path,
    /// Unique per file, so parallel leftovers can't clash.
    pub part_name: String,
    pub collision: Collision,
    pub operation: Operation,
    pub verify: bool,
}

enum Halt {
    Stop(Stop),
    Io(io::Error),
    Mismatch,
}
impl From<Stop> for Halt {
    fn from(s: Stop) -> Self {
        Halt::Stop(s)
    }
}
impl From<io::Error> for Halt {
    fn from(e: io::Error) -> Self {
        Halt::Io(e)
    }
}

/// Deletes the temporary file unless the copy completed.
struct Part(Option<PathBuf>);
impl Drop for Part {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

pub fn run(req: &Request, ctl: &mut dyn Control) -> Outcome {
    match try_run(req, ctl) {
        Ok(outcome) => outcome,
        Err(Halt::Stop(Stop::Requeue)) => Outcome::Requeue,
        Err(Halt::Stop(Stop::Skip)) => Outcome::Skipped("Skipped by you".into()),
        Err(Halt::Mismatch) => {
            Outcome::Failed("The copy did not match the original and was discarded".into())
        }
        Err(Halt::Io(e))
            if matches!(e.kind(), ErrorKind::StorageFull | ErrorKind::QuotaExceeded) =>
        {
            Outcome::DiskFull
        }
        Err(Halt::Io(e)) => Outcome::Failed(e.to_string()),
    }
}

fn try_run(req: &Request, ctl: &mut dyn Control) -> Result<Outcome, Halt> {
    let src = req.src;
    let meta = fs::metadata(src)?;
    if !meta.is_file() {
        return Ok(Outcome::Failed("No longer a regular file".into()));
    }

    let mut dest = req.dest.to_path_buf();
    let mut note = None;
    if let Ok(existing) = fs::symlink_metadata(&dest) {
        // Follow links for the comparison; a dangling link still counts as a conflict.
        let existing = fs::metadata(&dest).unwrap_or(existing);
        let same = same_file::is_same_file(src, &dest).unwrap_or(false);
        let choice = match req.collision {
            // A folder can't be overwritten by a file, so there is nothing to ask.
            Collision::Ask if !same && !existing.is_dir() => ctl.ask(&meta, &existing)?,
            other => other,
        };
        match choice {
            Collision::Skip => return Ok(Outcome::Skipped("Already in the target".into())),
            Collision::Rename => {
                dest = numbered(
                    &dest,
                    |p| // Claim first: a name free a moment ago may have been filled since.
                    !ctl.claim(p) || fs::symlink_metadata(p).is_ok(),
                );
                let name = dest.file_name().unwrap_or_default().to_string_lossy();
                note = Some(format!("Saved as {name}"));
            }
            _ if same => {
                return Ok(Outcome::Failed(
                    "Source and target are the same file".into(),
                ))
            }
            Collision::Newer if meta.modified()? <= existing.modified()? => {
                return Ok(Outcome::Skipped("The target is as new or newer".into()))
            }
            _ if existing.is_dir() => {
                return Ok(Outcome::Failed(
                    "A folder with this name is in the way".into(),
                ))
            }
            _ => {}
        }
    }

    let folder = dest.parent().unwrap_or(Path::new("/"));
    let moving = req.operation == Operation::Move;
    let is_link = moving && fs::symlink_metadata(src)?.file_type().is_symlink();
    // On one filesystem a move is a rename. Across filesystems this fails and we copy.
    if moving {
        fs::create_dir_all(folder)?;
    }
    if moving && !is_link && fs::rename(src, &dest).is_ok() {
        return Ok(Outcome::Copied(note.or(Some("Moved".into()))));
    }

    // Almost always there already, so only look for it when creating the file fails.
    let create = |path: &Path| match create_private(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(folder)?;
            create_private(path)
        }
        other => other,
    };
    let mut part = Part(Some(folder.join(&req.part_name)));
    let part_path = folder.join(&req.part_name);
    let mut buf = Vec::new();
    let mut hash = req.verify.then(Xxh3::new);
    let output = if cfg!(target_os = "linux") || req.verify || ctl.limited_step().is_some() {
        let mut input = File::open(src)?;
        let mut output = create(&part_path)?;
        if !req.verify {
            os_copy(&input, &output, meta.len(), ctl)?;
        }
        // Does everything, or whatever the system's own copy left.
        buf.resize((meta.len() as usize).clamp(1 << 12, 1 << 20), 0u8);
        loop {
            let want = ctl.limited_step().unwrap_or(buf.len()).min(buf.len());
            let n = match input.read(&mut buf[..want]) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            output.write_all(&buf[..n])?;
            if let Some(h) = &mut hash {
                h.update(&buf[..n]);
            }
            ctl.advance(Phase::Copying, n as u64)?;
        }
        // Some filesystems (FAT, many network shares) can't store these. The data is good.
        if let Ok(modified) = meta.modified() {
            let _ = output.set_times(FileTimes::new().set_modified(modified));
        }
        let _ = output.set_permissions(meta.permissions());
        Some(output)
    } else {
        // Clones on APFS and ReFS. Keeps times and permissions.
        fs::create_dir_all(folder)?;
        system_copy(src, &part_path, ctl)?;
        None
    };

    if moving || req.verify {
        // The original is about to go, or we want to read back from the disk itself.
        match &output {
            Some(output) => output.sync_all()?,
            None => flush(&part_path)?,
        }
    }
    if let Some(expected) = hash {
        if let Some(output) = &output {
            drop_cache(output);
        }
        ctl.start_phase(Phase::Verifying)?;
        if hash_file(&part_path, &mut buf, ctl)? != expected.digest128() {
            return Err(Halt::Mismatch);
        }
        note = Some(match note {
            Some(n) => format!("{n}, verified"),
            None => "Verified".into(),
        });
    }
    drop(output);
    replace(&part_path, &dest)?;
    part.0 = None;

    let unchanged = fs::metadata(src).is_ok_and(|now| fingerprint(&now) == fingerprint(&meta));
    if moving {
        if !unchanged {
            return Ok(Outcome::Failed(
                "Copied, but the original changed meanwhile and was kept".into(),
            ));
        }
        if let Err(e) = remove_original(src) {
            return Ok(Outcome::Failed(format!(
                "Copied, but the original could not be removed: {e}"
            )));
        }
    } else if !unchanged {
        note = Some("The original changed while it was copied".into());
    }
    Ok(Outcome::Copied(note))
}

fn hash_file(path: &Path, buf: &mut [u8], ctl: &mut dyn Control) -> Result<u128, Halt> {
    let mut file = File::open(path)?;
    let mut hash = Xxh3::new();
    loop {
        match file.read(buf) {
            Ok(0) => return Ok(hash.digest128()),
            Ok(n) => {
                hash.update(&buf[..n]);
                ctl.advance(Phase::Verifying, n as u64)?;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// Readable by the owner only until the source's permissions are applied.
fn create_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(unix)]
fn fingerprint(m: &Metadata) -> impl PartialEq {
    use std::os::unix::fs::MetadataExt;
    (m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec())
}
#[cfg(not(unix))]
fn fingerprint(m: &Metadata) -> impl PartialEq {
    (m.len(), m.modified().ok())
}

/// Lets the kernel copy. It shares blocks instead of moving bytes on btrfs and XFS, and some
/// network shares copy on the server. Working in steps keeps pause and progress alive.
/// Any problem just ends it early: both files keep their position for the caller to go on.
#[cfg(target_os = "linux")]
fn os_copy(input: &File, output: &File, len: u64, ctl: &mut dyn Control) -> Result<(), Stop> {
    use std::os::fd::AsRawFd;
    const STEP: usize = 8 << 20;
    let mut copied = 0;
    while copied < len && ctl.limited_step().is_none() {
        // SAFETY: both descriptors are open for the whole call, and null offsets mean
        // "use and advance the file position".
        let n = unsafe {
            libc::copy_file_range(
                input.as_raw_fd(),
                std::ptr::null_mut(),
                output.as_raw_fd(),
                std::ptr::null_mut(),
                STEP,
                0,
            )
        };
        if n <= 0 {
            break;
        }
        copied += n as u64;
        ctl.advance(Phase::Copying, n as u64)?;
    }
    Ok(())
}
#[cfg(not(target_os = "linux"))]
fn os_copy(_: &File, _: &File, _: u64, _: &mut dyn Control) -> Result<(), Stop> {
    Ok(())
}

/// What `report` needs during one copy.
#[cfg(windows)]
struct Progress<'a> {
    ctl: &'a mut dyn Control,
    reported: u64,
    stop: Option<Stop>,
}

/// Windows calls this after every piece it copies, and waits for the answer.
#[cfg(windows)]
unsafe extern "system" fn report(
    _size: i64,
    _copied: i64,
    _stream_size: i64,
    stream_copied: i64,
    stream: u32,
    _reason: win::LPPROGRESS_ROUTINE_CALLBACK_REASON,
    _src: windows::Win32::Foundation::HANDLE,
    _dest: windows::Win32::Foundation::HANDLE,
    data: *const std::ffi::c_void,
) -> win::COPYPROGRESSROUTINE_PROGRESS {
    // SAFETY: `data` is the `Progress` of `system_copy`. It outlives the copy, which calls back on
    // this same thread, one call at a time.
    let progress = unsafe { &mut *(data as *mut Progress) };
    // Stream 1 is the file's contents. The others don't count towards its size.
    let new = (stream_copied as u64).saturating_sub(progress.reported);
    if stream != 1 || new == 0 {
        return win::PROGRESS_CONTINUE;
    }
    progress.reported += new;
    // Blocks while the queue is paused.
    match progress.ctl.advance(Phase::Copying, new) {
        Ok(()) => win::PROGRESS_CONTINUE,
        Err(stop) => {
            progress.stop = Some(stop);
            win::PROGRESS_CANCEL
        }
    }
}

/// The system's own copy of a whole file, which also keeps what we don't know about, such as
/// alternate streams. Windows reports as it goes, so pausing and skipping work midway.
#[cfg(windows)]
fn system_copy(src: &Path, dest: &Path, ctl: &mut dyn Control) -> Result<(), Halt> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{CopyFileExW, COPYFILE_FLAGS};

    let (from, to) = (wide(src)?, wide(dest)?);
    let mut progress = Progress {
        ctl,
        reported: 0,
        stop: None,
    };
    // SAFETY: both paths end in a zero and, like `progress`, live until the call returns.
    let result = unsafe {
        CopyFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            Some(report),
            Some(&raw mut progress as *const _),
            None,
            COPYFILE_FLAGS(0),
        )
    };
    match (progress.stop, result) {
        (Some(stop), _) => Err(stop.into()),
        // Back to the plain Windows code, which is what gives a full disk its own error kind.
        (None, Err(e)) => Err(io::Error::from_raw_os_error(e.code().0 & 0xffff).into()),
        (None, Ok(())) => Ok(()),
    }
}
#[cfg(not(windows))]
fn system_copy(src: &Path, dest: &Path, ctl: &mut dyn Control) -> Result<(), Halt> {
    let copied = fs::copy(src, dest)?;
    Ok(ctl.advance(Phase::Copying, copied)?)
}

/// A path as Windows functions take it. Long ones, common in node_modules, need a prefix.
#[cfg(windows)]
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    const LONG: usize = 248;
    let text = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let path: Vec<u16> = std::path::absolute(path)?
        .as_os_str()
        .encode_wide()
        .collect();
    let mut out = if path.len() < LONG || path.starts_with(&text(r"\\?\")) {
        path
    } else if let Some(share) = path.strip_prefix(&text(r"\\")[..]) {
        [&text(r"\\?\UNC\"), share].concat()
    } else {
        [text(r"\\?\"), path].concat()
    };
    out.push(0);
    Ok(out)
}

/// Turns the read-only mark on or off, and says whether that changed it.
#[cfg(windows)]
fn mark_readonly(path: &Path, on: bool) -> io::Result<bool> {
    let mut permissions = fs::metadata(path)?.permissions();
    if permissions.readonly() == on {
        return Ok(false);
    }
    permissions.set_readonly(on);
    fs::set_permissions(path, permissions)?;
    Ok(true)
}

/// Writes a closed file through to the disk. Windows only does that for files open for writing,
/// which a read-only one can't be.
#[cfg(windows)]
fn flush(path: &Path) -> io::Result<()> {
    let unlocked = mark_readonly(path, false)?;
    // Opening for writing leaves the modification time alone as long as nothing is written.
    OpenOptions::new().write(true).open(path)?.sync_all()?;
    if unlocked {
        mark_readonly(path, true)?;
    }
    Ok(())
}
#[cfg(not(windows))]
fn flush(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// Renames over `dest`. Windows refuses when that is read-only, as everything in .git/objects
/// is, while on other systems only the folder's permissions matter.
fn replace(part: &Path, dest: &Path) -> io::Result<()> {
    let result = fs::rename(part, dest);
    #[cfg(windows)]
    if matches!(&result, Err(e) if e.kind() == ErrorKind::PermissionDenied)
        && mark_readonly(dest, false).unwrap_or(false)
    {
        let again = fs::rename(part, dest);
        if again.is_err() {
            // The old file stays, so leave it as it was.
            let _ = mark_readonly(dest, true);
        }
        return again;
    }
    result
}

/// Deletes what was moved. Some Windows disks (FAT, network shares) refuse if it is read-only.
fn remove_original(src: &Path) -> io::Result<()> {
    let result = fs::remove_file(src);
    #[cfg(windows)]
    if matches!(&result, Err(e) if e.kind() == ErrorKind::PermissionDenied)
        && mark_readonly(src, false).unwrap_or(false)
    {
        let again = fs::remove_file(src);
        if again.is_err() {
            let _ = mark_readonly(src, true);
        }
        return again;
    }
    result
}

/// Asks the kernel to forget the file so verification reads the disk, not memory.
#[cfg(target_os = "linux")]
fn drop_cache(file: &File) {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor is open for the whole call, and the call touches no memory of ours.
    unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
}
#[cfg(not(target_os = "linux"))]
fn drop_cache(_: &File) {}

#[cfg(test)]
#[path = "copy_tests.rs"]
mod tests;
