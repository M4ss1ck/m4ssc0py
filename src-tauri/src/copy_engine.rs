//! Parallel copy of many sources to many targets.
//!
//! The method is the one proven by `fcp` (github.com/Svetlitski/fcp): a rayon
//! work-stealing pool issuing the operating system's own copy call for each file.
//! We add one dimension, the target, so each file goes to every target at once.
//!
//! RAM is used through the kernel page cache: the first target to need a block pulls
//! it from disk and the others are served from memory. Reading into our own buffers
//! and writing them out N times was measured too. It is no faster on ordinary disks,
//! and it is hundreds of times slower on copy-on-write filesystems (btrfs, XFS, APFS,
//! ReFS), because only the OS copy call can share blocks instead of moving bytes.

use globset::{Glob, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Files at least this big are copied one at a time (to all targets at once).
/// They are limited by disk bandwidth, so overlapping them gains nothing and makes
/// spinning disks seek.
const LARGE_FILE: u64 = 16 * 1024 * 1024;

/// Each progress event is a round trip to the webview, so they are rate limited.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

const MAX_RENAME_ATTEMPTS: u32 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollisionMode {
    Overwrite,
    Skip,
    Rename,
}

pub struct CopyRequest {
    pub sources: Vec<PathBuf>,
    pub targets: Vec<PathBuf>,
    pub blacklist: Vec<String>,
    pub respect_gitignore: bool,
    pub include_source_dir: bool,
    pub collision_mode: CollisionMode,
}

pub enum CopyEvent {
    Progress {
        current_file: String,
        copied: u64,
        skipped: u64,
        total: u64,
    },
    Error {
        file: Option<PathBuf>,
        message: String,
    },
}

/// Counts are per file and per target: 10 files to 3 targets is 30 copies.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CopySummary {
    pub copied: u64,
    pub skipped: u64,
    pub errors: u64,
}

struct PlannedFile {
    source: PathBuf,
    /// Where it lands, relative to each target.
    relative: PathBuf,
    len: u64,
}

#[derive(Default)]
struct Plan {
    dirs: Vec<PathBuf>,
    files: Vec<PlannedFile>,
}

/// Copy every source to every target. One failing file or target never stops the
/// others. `Err` means nothing could be copied at all.
pub fn run(
    request: &CopyRequest,
    on_event: &(dyn Fn(CopyEvent) + Sync),
) -> Result<CopySummary, String> {
    if request.sources.is_empty() {
        return Err("No source paths provided".to_string());
    }
    if request.targets.is_empty() {
        return Err("No target paths provided".to_string());
    }
    for source in &request.sources {
        if !source.exists() {
            return Err(format!("Source path does not exist: {}", source.display()));
        }
    }

    let reporter = Reporter::new(on_event);
    let targets = prepare_targets(&request.targets, &reporter)?;
    let plan = build_plan(request, &targets, &reporter);
    reporter
        .total
        .store((plan.files.len() * targets.len()) as u64, Ordering::Relaxed);

    // 2x cores measured fastest for small files; past 32 there was no further gain.
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads((cores * 2).clamp(8, 32))
        .build()
        .map_err(|e| format!("Failed to start copy threads: {}", e))?;

    pool.install(|| execute(&plan, &targets, request.collision_mode, &reporter));

    reporter.finish();
    Ok(reporter.summary())
}

/// Create the targets, dropping repeats and the ones that can't be created.
fn prepare_targets(requested: &[PathBuf], reporter: &Reporter) -> Result<Vec<PathBuf>, String> {
    let mut seen = HashSet::new();
    let mut targets = Vec::new();
    let mut failures = Vec::new();
    for target in requested {
        match fs::create_dir_all(target).and_then(|_| target.canonicalize()) {
            // Two spellings of one directory would race on the same files.
            Ok(canonical) => {
                if seen.insert(canonical) {
                    targets.push(target.clone());
                }
            }
            Err(e) => failures.push((target, format!("Failed to create target directory: {}", e))),
        }
    }
    if targets.is_empty() {
        let details: Vec<String> = failures
            .iter()
            .map(|(target, message)| format!("{}: {}", target.display(), message))
            .collect();
        return Err(details.join("; "));
    }
    for (target, message) in failures {
        reporter.error(Some(target), message);
    }
    Ok(targets)
}

/// List everything to copy, once, before any write. Writing while walking would let a
/// target that sits inside a source feed its own output back in.
fn build_plan(request: &CopyRequest, targets: &[PathBuf], reporter: &Reporter) -> Plan {
    let glob_set = build_glob_set(&request.blacklist);
    let prefixes: Vec<PathBuf> = request
        .sources
        .iter()
        .filter(|source| source.is_dir())
        .map(|source| match source.file_name() {
            Some(name) if request.include_source_dir => PathBuf::from(name),
            _ => PathBuf::new(),
        })
        .collect();
    let outputs: Vec<PathBuf> = targets
        .iter()
        .filter_map(|target| target.canonicalize().ok())
        .flat_map(|target| prefixes.iter().map(move |prefix| target.join(prefix)))
        .collect();

    let mut plan = Plan::default();
    let mut known_dirs = HashSet::new();
    let mut dir_prefixes = prefixes.iter();

    for source in &request.sources {
        if source.is_dir() {
            let prefix = dir_prefixes.next().cloned().unwrap_or_default();
            walk_directory(
                source,
                &prefix,
                &outputs,
                &glob_set,
                request.respect_gitignore,
                &mut plan,
                &mut known_dirs,
                reporter,
            );
        } else if source.is_file() {
            if let Some(name) = source.file_name() {
                if !glob_set.is_match(name) {
                    plan.files.push(PlannedFile {
                        source: source.clone(),
                        relative: PathBuf::from(name),
                        len: fs::metadata(source).map_or(0, |m| m.len()),
                    });
                }
            }
        }
    }
    plan
}

#[allow(clippy::too_many_arguments)]
fn walk_directory(
    source: &Path,
    prefix: &Path,
    outputs: &[PathBuf],
    glob_set: &GlobSet,
    respect_gitignore: bool,
    plan: &mut Plan,
    known_dirs: &mut HashSet<PathBuf>,
    reporter: &Reporter,
) {
    // Output directories below this source, spelled the way the walker spells them.
    let nested_outputs: HashSet<PathBuf> = match source.canonicalize() {
        Ok(canonical) => outputs
            .iter()
            .filter_map(|output| output.strip_prefix(&canonical).ok())
            .filter(|relative| !relative.as_os_str().is_empty())
            .map(|relative| source.join(relative))
            .collect(),
        Err(_) => HashSet::new(),
    };

    let prune = glob_set.clone();
    let walker = WalkBuilder::new(source)
        .hidden(false)
        .git_ignore(respect_gitignore)
        .git_global(false)
        .git_exclude(respect_gitignore)
        // A name match excludes everything below it, so don't descend.
        .filter_entry(move |entry| {
            entry.depth() == 0
                || (!prune.is_match(entry.file_name()) && !nested_outputs.contains(entry.path()))
        })
        .build();

    let mut add_dir = |dirs: &mut Vec<PathBuf>, dir: &Path| {
        if !known_dirs.contains(dir) {
            known_dirs.insert(dir.to_path_buf());
            dirs.push(dir.to_path_buf());
        }
    };

    for entry in walker {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                reporter.error(None, format!("Walker error: {}", e));
                continue;
            }
        };
        let path = entry.path();
        let Ok(inner) = path.strip_prefix(source) else {
            continue;
        };
        if glob_set.is_match(inner) {
            continue;
        }
        // Follows symlinks. A dangling link has nothing to copy.
        let Ok(metadata) = fs::metadata(path) else {
            continue;
        };
        let relative = prefix.join(inner);
        if metadata.is_dir() {
            add_dir(&mut plan.dirs, &relative);
        } else if metadata.is_file() {
            // The parent is missing from the list when a path pattern excluded it.
            if let Some(parent) = relative.parent() {
                add_dir(&mut plan.dirs, parent);
            }
            plan.files.push(PlannedFile {
                source: path.to_path_buf(),
                relative,
                len: metadata.len(),
            });
        }
    }
}

fn execute(plan: &Plan, targets: &[PathBuf], mode: CollisionMode, reporter: &Reporter) {
    targets.par_iter().for_each(|target| {
        for dir in &plan.dirs {
            let path = target.join(dir);
            if let Err(e) = fs::create_dir_all(&path) {
                reporter.error(Some(&path), format!("Failed to create directory: {}", e));
            }
        }
    });

    // Sources that land on the same name depend on order (last wins, first wins, or
    // _1, _2). Lowercased because many filesystems treat A.txt and a.txt as one file.
    let key = |file: &PlannedFile| file.relative.to_string_lossy().to_lowercase();
    let mut claims: HashMap<String, u32> = HashMap::with_capacity(plan.files.len());
    for file in &plan.files {
        *claims.entry(key(file)).or_default() += 1;
    }
    let (contested, free): (Vec<&PlannedFile>, Vec<&PlannedFile>) =
        plan.files.iter().partition(|file| claims[&key(file)] > 1);
    let (large, small): (Vec<&PlannedFile>, Vec<&PlannedFile>) =
        free.into_iter().partition(|file| file.len >= LARGE_FILE);

    let copy_to_all = |file: &PlannedFile| {
        targets
            .par_iter()
            .for_each(|target| copy_one(file, target, mode, reporter));
    };
    small.par_iter().for_each(|file| copy_to_all(file));
    large.iter().for_each(|file| copy_to_all(file));
    contested.iter().for_each(|file| copy_to_all(file));
}

fn copy_one(file: &PlannedFile, target: &Path, mode: CollisionMode, reporter: &Reporter) {
    let dest = target.join(&file.relative);
    let result = match mode {
        CollisionMode::Skip if dest.exists() => {
            reporter.skipped(&file.relative);
            return;
        }
        CollisionMode::Rename => copy_renamed(&file.source, &dest),
        // fs::copy truncates the target first, so copying a file onto itself empties it.
        _ if dest.exists() && same_file::is_same_file(&file.source, &dest).unwrap_or(false) => {
            Err(io::Error::other("source and target are the same file"))
        }
        _ => fs::copy(&file.source, &dest),
    };
    match result {
        Ok(_) => reporter.copied(&file.relative),
        Err(e) => reporter.error(
            Some(&file.source),
            format!("Failed to copy to {}: {}", dest.display(), e),
        ),
    }
}

/// Copy to `dest`, or to the first free `name_1.ext`, `name_2.ext`...
/// The name is taken by creating the file, so two threads can't pick the same one.
fn copy_renamed(source: &Path, dest: &Path) -> io::Result<u64> {
    for attempt in 0..=MAX_RENAME_ATTEMPTS {
        let candidate = numbered_name(dest, attempt);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(placeholder) => {
                drop(placeholder);
                return fs::copy(source, &candidate).inspect_err(|_| {
                    let _ = fs::remove_file(&candidate);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists || candidate.exists() => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("no free name left"))
}

fn numbered_name(path: &Path, number: u32) -> PathBuf {
    if number == 0 {
        return path.to_path_buf();
    }
    let mut name: OsString = path.file_stem().unwrap_or_default().to_os_string();
    name.push(format!("_{}", number));
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    path.with_file_name(name)
}

fn build_glob_set(patterns: &[String]) -> GlobSet {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        if let Ok(glob) = Glob::new(pattern) {
            builder.add(glob);
        }
    }
    builder.build().unwrap_or_else(|_| GlobSet::empty())
}

/// Thread-safe counters plus rate-limited progress events.
struct Reporter<'a> {
    on_event: &'a (dyn Fn(CopyEvent) + Sync),
    copied: AtomicU64,
    skipped: AtomicU64,
    errors: AtomicU64,
    total: AtomicU64,
    last_progress: Mutex<Option<Instant>>,
}

impl<'a> Reporter<'a> {
    fn new(on_event: &'a (dyn Fn(CopyEvent) + Sync)) -> Self {
        Reporter {
            on_event,
            copied: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            total: AtomicU64::new(0),
            last_progress: Mutex::new(None),
        }
    }

    fn copied(&self, file: &Path) {
        self.copied.fetch_add(1, Ordering::Relaxed);
        self.progress(file);
    }

    fn skipped(&self, file: &Path) {
        self.skipped.fetch_add(1, Ordering::Relaxed);
        self.progress(file);
    }

    fn error(&self, file: Option<&Path>, message: String) {
        self.errors.fetch_add(1, Ordering::Relaxed);
        (self.on_event)(CopyEvent::Error {
            file: file.map(Path::to_path_buf),
            message,
        });
    }

    fn progress(&self, file: &Path) {
        // If another thread is reporting, this update is not worth waiting for.
        let Ok(mut last) = self.last_progress.try_lock() else {
            return;
        };
        if last.is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL) {
            return;
        }
        // Counters are read under the lock, so reported numbers never go backwards.
        self.emit_progress(file.to_string_lossy().into_owned());
        *last = Some(Instant::now());
    }

    fn finish(&self) {
        self.emit_progress(String::new());
    }

    fn emit_progress(&self, current_file: String) {
        (self.on_event)(CopyEvent::Progress {
            current_file,
            copied: self.copied.load(Ordering::Relaxed),
            skipped: self.skipped.load(Ordering::Relaxed),
            total: self.total.load(Ordering::Relaxed),
        });
    }

    fn summary(&self) -> CopySummary {
        CopySummary {
            copied: self.copied.load(Ordering::Relaxed),
            skipped: self.skipped.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
#[path = "copy_engine_tests.rs"]
mod tests;
