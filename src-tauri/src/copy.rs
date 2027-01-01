//! Copies or moves one file. Data goes to a temporary file next to the target and is renamed
//! into place at the end, so an interrupted copy never damages a file that was already there.

use crate::queue::{Collision, Operation};
use crate::scan::numbered;
use std::fs::{self, File, FileTimes, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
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
        output
    } else {
        // Clones on APFS and ReFS. Keeps times and permissions, but can't be interrupted.
        fs::create_dir_all(folder)?;
        let copied = fs::copy(src, &part_path)?;
        ctl.advance(Phase::Copying, copied)?;
        File::open(&part_path)?
    };

    if moving || req.verify {
        // The original is about to go, or we want to read back from the disk itself.
        output.sync_all()?;
    }
    if let Some(expected) = hash {
        drop_cache(&output);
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
    fs::rename(&part_path, &dest)?;
    part.0 = None;

    let unchanged = fs::metadata(src).is_ok_and(|now| fingerprint(&now) == fingerprint(&meta));
    if moving {
        if !unchanged {
            return Ok(Outcome::Failed(
                "Copied, but the original changed meanwhile and was kept".into(),
            ));
        }
        if let Err(e) = fs::remove_file(src) {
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

/// Asks the kernel to forget the file so verification reads the disk, not memory.
#[cfg(target_os = "linux")]
fn drop_cache(file: &File) {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor is open for the whole call, and the call touches no memory of ours.
    unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
}
#[cfg(not(target_os = "linux"))]
fn drop_cache(_: &File) {}
