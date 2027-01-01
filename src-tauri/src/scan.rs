//! Turns a job's sources into the full list of files to copy, before anything is written.

use crate::queue::{FileEntry, FileStatus, JobSpec, Operation};
use globset::{Glob, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Scan {
    pub files: Vec<FileEntry>,
    /// Source and target of every folder, parents first.
    pub dirs: Vec<(PathBuf, PathBuf)>,
}

pub fn build_globs(patterns: &[String]) -> Result<GlobSet, String> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let glob =
            Glob::new(pattern).map_err(|e| format!("\"{pattern}\" is not a valid pattern: {e}"))?;
        builder.add(glob);
    }
    builder.build().map_err(|e| e.to_string())
}

/// Canonical form of a path whose last parts may not exist yet.
fn resolve(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => resolve(parent).join(name),
        _ => path.to_path_buf(),
    }
}

/// Where a folder's contents go inside each target.
fn prefix(source: &Path, spec: &JobSpec) -> PathBuf {
    match source.file_name() {
        Some(name) if spec.keep_source_dir => name.into(),
        _ => PathBuf::new(),
    }
}

/// Joining an empty path would add a trailing slash.
fn join(base: &Path, rest: &Path) -> PathBuf {
    if rest.as_os_str().is_empty() {
        base.to_path_buf()
    } else {
        base.join(rest)
    }
}

/// Rejects jobs that can't make sense, so the user hears about it when adding them.
/// Drops targets that are the same folder spelled twice.
pub fn validate(spec: &mut JobSpec) -> Result<(), String> {
    if spec.sources.is_empty() {
        return Err("Add at least one file or folder to copy.".into());
    }
    if spec.targets.is_empty() {
        return Err("Add at least one target folder.".into());
    }
    build_globs(&spec.exclude)?;
    for target in &spec.targets {
        let path = Path::new(target);
        if !path.is_absolute() {
            return Err(format!("{target} is not a full path."));
        }
        if path.exists() && !path.is_dir() {
            return Err(format!("{target} is a file. Choose a folder."));
        }
    }
    let mut seen = HashSet::new();
    spec.targets.retain(|t| seen.insert(resolve(Path::new(t))));
    if spec.operation == Operation::Move && spec.targets.len() > 1 {
        return Err("Files can only be moved to one target. Copy them instead.".into());
    }

    for source in &spec.sources {
        let path = Path::new(source);
        if !path.is_absolute() {
            return Err(format!("{source} is not a full path."));
        }
        if !path.exists() {
            return Err(format!("{source} does not exist."));
        }
        if !path.is_dir() {
            continue;
        }
        let real = resolve(path);
        for target in spec.targets.iter().map(Path::new) {
            if resolve(&join(target, &prefix(path, spec))) == real {
                return Err(format!("{source} is already in {}.", target.display()));
            }
            if spec.operation == Operation::Move && resolve(target).starts_with(&real) {
                return Err(format!("{source} can't be moved into itself."));
            }
        }
    }
    Ok(())
}

/// Lists everything the job will copy, once, whatever the number of targets. `alive` is
/// polled so a removed job stops scanning.
pub fn scan(spec: &JobSpec, alive: &dyn Fn() -> bool) -> Result<Scan, String> {
    let globs = build_globs(&spec.exclude)?;
    let folders = spec.sources.iter().map(Path::new).filter(|s| s.is_dir());
    let outputs = folders
        .flat_map(|s| {
            let prefix = prefix(s, spec);
            let targets = spec.targets.iter();
            targets.map(move |t| resolve(&join(Path::new(t), &prefix)))
        })
        .collect();
    let mut lister = Lister {
        spec,
        globs,
        outputs,
        taken: HashSet::new(),
        out: Scan::default(),
    };
    for source in &spec.sources {
        let source = Path::new(source);
        if source.is_dir() {
            lister.folder(source, alive);
        } else if let Some(name) = source.file_name() {
            if !lister.globs.is_match(name) {
                let size = fs::metadata(source).map_or(0, |m| m.len());
                lister.file(source, name.into(), size);
            }
        }
    }
    Ok(lister.out)
}

struct Lister<'a> {
    spec: &'a JobSpec,
    globs: GlobSet,
    /// Every folder this job writes. One inside a source must not be copied into itself.
    outputs: Vec<PathBuf>,
    taken: HashSet<PathBuf>,
    out: Scan,
}

impl Lister<'_> {
    fn folder(&mut self, source: &Path, alive: &dyn Fn() -> bool) {
        let prefix = prefix(source, self.spec);
        let real = resolve(source);
        // Spelled the way the walker spells them.
        let own_output: HashSet<PathBuf> = self
            .outputs
            .iter()
            .filter_map(|output| output.strip_prefix(&real).ok())
            .filter(|rel| !rel.as_os_str().is_empty())
            .map(|rel| source.join(rel))
            .collect();

        let gitignore = self.spec.gitignore;
        let globs = self.globs.clone();
        let walker = WalkBuilder::new(source)
            .hidden(false)
            .ignore(false)
            .parents(gitignore)
            .git_ignore(gitignore)
            .git_global(false)
            .git_exclude(gitignore)
            // The disk's own order looks random in the file list.
            .sort_by_file_name(|a, b| a.cmp(b))
            // A name match excludes everything below it, so don't descend.
            .filter_entry(move |entry| {
                entry.depth() == 0
                    || (!globs.is_match(entry.file_name()) && !own_output.contains(entry.path()))
            })
            .build();

        for (i, entry) in walker.enumerate() {
            if i % 256 == 0 && !alive() {
                return;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    let path = error_path(&e).unwrap_or_else(|| source.to_path_buf());
                    self.note(path, FileStatus::Failed, format!("Could not be read: {e}"));
                    continue;
                }
            };
            let path = entry.path();
            let Ok(rel) = path.strip_prefix(source) else {
                continue;
            };
            // A path pattern hits that entry only, not what is inside it.
            if !rel.as_os_str().is_empty() && self.globs.is_match(rel) {
                continue;
            }
            let is_link = entry.path_is_symlink();
            let meta = fs::metadata(path);
            match &meta {
                Ok(m) if m.is_file() => self.file(path, prefix.join(rel), m.len()),
                Ok(m) if m.is_dir() && (!is_link || entry.depth() == 0) => {
                    let inner = join(&prefix, rel);
                    for target in &self.spec.targets {
                        let dest = join(Path::new(target), &inner);
                        self.out.dirs.push((path.to_path_buf(), dest));
                    }
                }
                _ => {
                    let why = if is_link {
                        "Link to a folder or a missing file, not followed"
                    } else {
                        "Not a regular file"
                    };
                    self.note(path.to_path_buf(), FileStatus::Skipped, why.into());
                }
            }
        }
    }

    /// Adds one entry per target, next to each other.
    fn file(&mut self, src: &Path, mut rel: PathBuf, size: u64) {
        // Copying two sources with one name follows the job's conflict rule. Moving them
        // would destroy one, so there the later one gets a number instead.
        if self.spec.operation == Operation::Move {
            if self.taken.contains(&rel) {
                rel = numbered(&rel, |p| self.taken.contains(p));
            }
            self.taken.insert(rel.clone());
        }
        for (target, folder) in self.spec.targets.iter().enumerate() {
            self.out.files.push(FileEntry {
                src: src.to_path_buf(),
                dest: Path::new(folder).join(&rel),
                target,
                size,
                status: FileStatus::Waiting,
                detail: None,
                taken: false,
            });
        }
    }

    /// Lists something that can't be copied, so it doesn't vanish silently.
    fn note(&mut self, src: PathBuf, status: FileStatus, detail: String) {
        self.out.files.push(FileEntry {
            src,
            dest: PathBuf::new(),
            target: 0,
            size: 0,
            status,
            detail: Some(detail),
            taken: false,
        });
    }
}

fn error_path(e: &ignore::Error) -> Option<PathBuf> {
    match e {
        ignore::Error::WithPath { path, .. } => Some(path.clone()),
        ignore::Error::WithDepth { err, .. } | ignore::Error::WithLineNumber { err, .. } => {
            error_path(err)
        }
        _ => None,
    }
}

/// First free name of the form `name_1.ext`, `name_2.ext`, and so on.
pub fn numbered(path: &Path, mut is_taken: impl FnMut(&Path) -> bool) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default();
    (1u64..)
        .map(|n| {
            let mut name = stem.to_os_string();
            name.push(format!("_{n}"));
            if let Some(ext) = path.extension() {
                name.push(".");
                name.push(ext);
            }
            path.with_file_name(name)
        })
        .find(|p| !is_taken(p))
        .expect("an unused number always exists")
}
