//! The copy queue. A pool of threads takes files in list order from the first job that can
//! run, so the order the user sees is the order things happen.
//!
//! The pool is our own because rayon can't pause, reorder or skip work it has accepted.
//! RAM is used through the kernel page cache: the first target to need a block pulls it from
//! disk and the others are served from memory.

use crate::copy::{self, Control, Outcome, Phase, Request, Stop};
use crate::scan::{self, Scan};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, Metadata};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// Files this big are copied one at a time, to all targets at once. Disk bandwidth limits
/// them, so overlapping them gains nothing and makes spinning disks seek.
const LARGE_FILE: u64 = 16 << 20;
/// Small files a thread reserves at once from one folder. Threads creating files in the same
/// folder wait for each other in the kernel, so spreading them over folders is much faster.
const BATCH: usize = 256;
const TRACE_LEN: usize = 100;
const EMIT_EVERY: Duration = Duration::from_millis(100);
const SAVE_EVERY: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Collision {
    Ask,
    Overwrite,
    Newer,
    Rename,
    Skip,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Operation {
    Copy,
    Move,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSpec {
    #[serde(with = "any_paths")]
    pub sources: Vec<PathBuf>,
    #[serde(with = "any_paths")]
    pub targets: Vec<PathBuf>,
    pub exclude: Vec<String>,
    pub gitignore: bool,
    pub keep_source_dir: bool,
    pub collision: Collision,
    pub operation: Operation,
    pub verify: bool,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileStatus {
    Waiting,
    Copied,
    Skipped,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileEntry {
    #[serde(with = "any_path")]
    pub src: PathBuf,
    /// Empty for entries that can't be copied, such as an unreadable folder.
    #[serde(with = "any_path")]
    pub dest: PathBuf,
    /// Index in the job's targets.
    pub target: usize,
    pub size: u64,
    pub status: FileStatus,
    pub detail: Option<String>,
    /// A thread is copying this file or has reserved it.
    #[serde(skip)]
    pub taken: bool,
}

/// Serde refuses paths that are not UTF-8, which are legal on Linux.
pub(crate) mod any_path {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::{
        ffi::OsString,
        path::{Path, PathBuf},
    };

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Repr {
        Text(String),
        Raw(OsString),
    }
    pub fn serialize<S: Serializer>(path: &Path, s: S) -> Result<S::Ok, S::Error> {
        match path.to_str() {
            Some(text) => s.serialize_str(text),
            None => Repr::Raw(path.as_os_str().to_os_string()).serialize(s),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
        Ok(match Repr::deserialize(d)? {
            Repr::Text(text) => text.into(),
            Repr::Raw(raw) => raw.into(),
        })
    }
}

/// The same, for a list.
pub(crate) mod any_paths {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::path::PathBuf;

    #[derive(Serialize, Deserialize)]
    struct Item(#[serde(with = "super::any_path")] PathBuf);

    pub fn serialize<S: Serializer>(paths: &[PathBuf], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(paths.iter().map(|p| Item(p.clone())))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PathBuf>, D::Error> {
        let items = Vec::<Item>::deserialize(d)?;
        Ok(items.into_iter().map(|item| item.0).collect())
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum JobStatus {
    Scanning,
    Queued,
    Running,
    Held,
    Cancelled,
    Done,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Counts {
    pub waiting: u64,
    pub copied: u64,
    pub skipped: u64,
    pub failed: u64,
}
impl Counts {
    fn slot(&mut self, status: FileStatus) -> &mut u64 {
        match status {
            FileStatus::Waiting => &mut self.waiting,
            FileStatus::Copied => &mut self.copied,
            FileStatus::Skipped => &mut self.skipped,
            FileStatus::Failed => &mut self.failed,
        }
    }
    fn total(&self) -> u64 {
        self.waiting + self.copied + self.skipped + self.failed
    }
}

#[derive(Serialize, Deserialize)]
struct Job {
    id: u64,
    spec: JobSpec,
    files: Vec<FileEntry>,
    dirs: Vec<SavedDir>,
    counts: Counts,
    bytes: Counts,
    scanned: bool,
    dirs_made: bool,
    held: bool,
    cancelled: bool,
    finished: bool,
    error: Option<String>,
    trace: Vec<u64>,
    /// Time spent copying and bytes copied in it, for the time left.
    active_secs: f64,
    worked: u64,
    /// Files the user asked to copy before the rest.
    #[serde(default)]
    next: VecDeque<usize>,
    /// One thread is making its folders or finishing it.
    #[serde(skip)]
    busy: bool,
    /// How many files are taken.
    #[serde(skip)]
    taken: usize,
    #[serde(skip)]
    cursor: usize,
    /// Goes up whenever a file changes, so the interface knows to reload the list.
    #[serde(skip)]
    revision: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedDir {
    #[serde(with = "any_path")]
    src: PathBuf,
    #[serde(with = "any_path")]
    dest: PathBuf,
}

impl FileEntry {
    fn is_free(&self) -> bool {
        self.status == FileStatus::Waiting && !self.taken
    }
}

impl Job {
    fn new(id: u64, spec: JobSpec) -> Self {
        Job {
            id,
            spec,
            files: vec![],
            dirs: vec![],
            counts: Counts::default(),
            bytes: Counts::default(),
            scanned: false,
            dirs_made: false,
            held: false,
            cancelled: false,
            finished: false,
            error: None,
            trace: vec![0; TRACE_LEN],
            active_secs: 0.0,
            busy: false,
            taken: 0,
            worked: 0,
            next: VecDeque::new(),
            cursor: 0,
            revision: 0,
        }
    }

    fn can_run(&self) -> bool {
        !self.held && !self.cancelled && !self.finished
    }

    fn install(&mut self, scan: Scan) {
        for file in &scan.files {
            *self.counts.slot(file.status) += 1;
            *self.bytes.slot(file.status) += file.size;
        }
        self.files = scan.files;
        self.dirs = scan
            .dirs
            .into_iter()
            .map(|(src, dest)| SavedDir { src, dest })
            .collect();
        self.scanned = true;
        self.revision += 1;
    }

    fn set_status(&mut self, index: usize, status: FileStatus, detail: Option<String>) {
        let file = &mut self.files[index];
        *self.counts.slot(file.status) -= 1;
        *self.bytes.slot(file.status) -= file.size;
        *self.counts.slot(status) += 1;
        *self.bytes.slot(status) += file.size;
        file.status = status;
        file.detail = detail;
        if status == FileStatus::Waiting {
            self.cursor = self.cursor.min(index);
        }
        self.revision += 1;
    }

    /// The next file to copy, without taking it.
    fn peek(&mut self) -> Option<usize> {
        while let Some(&file) = self.next.front() {
            if self.files[file].is_free() {
                return Some(file);
            }
            self.next.pop_front();
        }
        while self.cursor < self.files.len() {
            if self.files[self.cursor].is_free() {
                return Some(self.cursor);
            }
            self.cursor += 1;
        }
        None
    }

    fn take(&mut self, file: usize) {
        self.files[file].taken = true;
        self.taken += 1;
    }

    fn give_back(&mut self, file: usize) {
        self.files[file].taken = false;
        self.taken -= 1;
        self.cursor = self.cursor.min(file);
    }

    /// Reserves small files that follow `first` in the same target folder.
    fn take_batch(&mut self, first: usize) -> VecDeque<usize> {
        let mut batch = VecDeque::new();
        let folder = self.files[first].dest.parent().map(Path::to_path_buf);
        let targets = self.spec.targets.len();
        // Entries of other targets sit in between.
        let end = self.files.len().min(first + BATCH * targets);
        for file in first + 1..end {
            let entry = &self.files[file];
            if entry.target != self.files[first].target {
                continue;
            }
            if entry.dest.parent() != folder.as_deref() {
                break;
            }
            if entry.is_free() && entry.size < LARGE_FILE {
                self.take(file);
                batch.push_back(file);
            }
        }
        batch
    }

    /// Which target a file goes to, when there are several.
    fn target_label(&self, file: usize) -> Option<String> {
        let targets = &self.spec.targets;
        (targets.len() > 1).then(|| {
            targets[self.files[file].target]
                .to_string_lossy()
                .into_owned()
        })
    }

    fn label(&self, index: usize) -> String {
        let file = &self.files[index];
        let path = file.dest.strip_prefix(&self.spec.targets[file.target]);
        path.ok()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(&file.src)
            .to_string_lossy()
            .into_owned()
    }

    fn matches(&self, index: usize, filter: Option<FileStatus>, needle: &str) -> bool {
        filter.is_none_or(|f| self.files[index].status == f)
            && (needle.is_empty() || self.label(index).to_lowercase().contains(needle))
    }
}

struct Active {
    job: u64,
    file: usize,
    phase: Phase,
    done: u64,
    stop: Option<Stop>,
    src: PathBuf,
    large: bool,
    /// Target names in use, as `name_key` spells them.
    names: Vec<u64>,
}

/// Ignores case, because many filesystems treat A.txt and a.txt as one file.
fn name_key(path: &Path) -> u64 {
    let mut hash = DefaultHasher::new();
    path.to_string_lossy().to_lowercase().hash(&mut hash);
    hash.finish()
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Prompt {
    pub job: u64,
    pub file: usize,
    pub name: String,
    /// Set when the job has several targets.
    pub target: Option<String>,
    pub source_size: u64,
    pub source_modified: Option<u64>,
    pub target_size: u64,
    pub target_modified: Option<u64>,
}

#[derive(Default)]
struct State {
    jobs: Vec<Job>,
    /// Names this queue's temporary files, so a crash leftover is reused, not orphaned.
    token: u64,
    next_id: u64,
    paused: bool,
    speed_limit: u64,
    notice: Option<String>,
    /// Paused since it was loaded: the user has not asked for this work in this session.
    restored: bool,
    active: Vec<Active>,
    /// A thread is waiting for a file in progress to finish.
    blocked: bool,
    /// A thread is waiting because every file left is taken.
    starved: bool,
    prompt: Option<Prompt>,
    answer: Option<(u64, usize, Collision)>,
    meter: Meter,
    last_work: Option<Instant>,
    /// When the speed limit allows more bytes.
    pace: Option<Instant>,
    shutdown: bool,
    changed: bool,
    /// Something the user did, worth saving now rather than at the next interval.
    save_now: bool,
    save_later: bool,
}

/// Speed over the last three seconds.
#[derive(Default)]
struct Meter {
    samples: VecDeque<(Instant, u64)>,
}
impl Meter {
    fn add(&mut self, now: Instant, bytes: u64) {
        match self.samples.back_mut() {
            Some((at, sum)) if now - *at < Duration::from_millis(100) => *sum += bytes,
            _ => self.samples.push_back((now, bytes)),
        }
        while self
            .samples
            .front()
            .is_some_and(|(at, _)| now - *at > Duration::from_secs(3))
        {
            self.samples.pop_front();
        }
    }
    fn speed(&self, now: Instant) -> u64 {
        let Some((first, _)) = self.samples.front() else {
            return 0;
        };
        // The first sample's bytes arrived before the clock started.
        let sum: u64 = self.samples.iter().skip(1).map(|(_, b)| b).sum();
        (sum as f64 / (now - *first).as_secs_f64().max(0.1)) as u64
    }
}

impl State {
    fn job(&mut self, id: u64) -> Result<&mut Job, String> {
        self.jobs
            .iter_mut()
            .find(|j| j.id == id)
            .ok_or_else(|| "That job is no longer in the queue.".to_string())
    }
    fn stop_active(&mut self, job: u64, stop: Stop) {
        for active in self.active.iter_mut().filter(|a| a.job == job) {
            active.stop = Some(stop);
        }
    }
    fn active(&mut self, job: u64, file: usize) -> Option<&mut Active> {
        self.active
            .iter_mut()
            .find(|a| a.job == job && a.file == file)
    }
    fn status(&self, job: &Job) -> JobStatus {
        if job.cancelled {
            JobStatus::Cancelled
        } else if job.finished {
            JobStatus::Done
        } else if job.held {
            JobStatus::Held
        } else if !job.scanned {
            JobStatus::Scanning
        } else if self.active.iter().any(|a| a.job == job.id) {
            JobStatus::Running
        } else {
            JobStatus::Queued
        }
    }
}

/// The interface only shows paths, so it always gets them as text.
fn readable_spec<S: serde::Serializer>(spec: &JobSpec, s: S) -> Result<S::Ok, S::Error> {
    let text = |paths: &[PathBuf]| -> Vec<PathBuf> {
        let lossy = |p: &PathBuf| p.to_string_lossy().into_owned().into();
        paths.iter().map(lossy).collect()
    };
    JobSpec {
        sources: text(&spec.sources),
        targets: text(&spec.targets),
        ..spec.clone()
    }
    .serialize(s)
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobView {
    pub id: u64,
    #[serde(serialize_with = "readable_spec")]
    pub spec: JobSpec,
    pub status: JobStatus,
    pub counts: Counts,
    pub total_files: u64,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub seconds_left: Option<u64>,
    pub trace: Vec<u64>,
    pub error: Option<String>,
    pub revision: u64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveView {
    pub job: u64,
    pub file: usize,
    pub name: String,
    pub verifying: bool,
    pub done: u64,
    pub size: u64,
    /// Files being copied at the same time as this one.
    pub others: usize,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub jobs: Vec<JobView>,
    pub paused: bool,
    pub speed_limit: u64,
    pub speed: u64,
    pub notice: Option<String>,
    pub active: Option<ActiveView>,
    pub prompt: Option<Prompt>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRow {
    pub id: usize,
    pub name: String,
    /// Set when the job has several targets.
    pub target: Option<String>,
    pub size: u64,
    pub status: FileStatus,
    pub detail: Option<String>,
    pub active: bool,
    pub up_next: bool,
}

#[derive(Serialize)]
pub struct FilePage {
    pub total: usize,
    pub rows: Vec<FileRow>,
}

/// Either the listed files, or everything the current filter and search show.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    pub ids: Option<Vec<usize>>,
    pub filter: Option<FileStatus>,
    #[serde(default)]
    pub search: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileAction {
    Skip,
    PutBack,
    CopyNext,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobAction {
    Hold,
    Resume,
    Cancel,
    Remove,
    RetryFailed,
}

#[derive(Serialize)]
struct SaveRef<'a> {
    version: u32,
    token: u64,
    next_id: u64,
    speed_limit: u64,
    jobs: &'a [Job],
}
#[derive(Deserialize)]
struct Saved {
    token: u64,
    next_id: u64,
    speed_limit: u64,
    jobs: Vec<Job>,
}

struct Shared {
    state: Mutex<State>,
    /// Wakes the worker.
    work: Condvar,
    /// Wakes the thread that publishes and saves changes.
    news: Condvar,
    store: Option<PathBuf>,
    /// Copy of the limit that the copy loops can read without the lock.
    speed_limit: AtomicU64,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
    fn announce(&self, st: &mut State, user_action: bool) {
        // Waking a thread is a system call, and it is only asleep when nothing changed.
        if !st.changed || user_action {
            self.news.notify_all();
        }
        st.changed = true;
        st.save_later = true;
        st.save_now |= user_action;
        if user_action {
            self.work.notify_all();
        }
    }
}

pub struct Queue {
    shared: Arc<Shared>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Queue {
    /// `listen` gets a snapshot after changes, at most ten times a second.
    pub fn start(store: Option<PathBuf>, listen: impl Fn(Snapshot) + Send + 'static) -> Self {
        let mut state = store.as_deref().map(load).unwrap_or_default();
        if state.token == 0 {
            let now = UNIX_EPOCH.elapsed().unwrap_or_default();
            state.token = (now.as_nanos() as u64).max(1);
        }
        let unscanned: Vec<_> = state
            .jobs
            .iter()
            .filter(|j| !j.scanned)
            .map(|j| (j.id, j.spec.clone()))
            .collect();
        let shared = Arc::new(Shared {
            speed_limit: AtomicU64::new(state.speed_limit),
            state: Mutex::new(state),
            work: Condvar::new(),
            news: Condvar::new(),
            store,
        });
        for (id, spec) in unscanned {
            spawn_scan(&shared, id, spec);
        }
        let (a, b) = (shared.clone(), shared.clone());
        // 2x cores measured fastest for small files; past 32 there was no further gain.
        let cores = thread::available_parallelism().map_or(4, |n| n.get());
        let mut threads: Vec<_> = (0..(cores * 2).clamp(8, 32))
            .map(|_| {
                let shared = a.clone();
                thread::spawn(move || work(&shared))
            })
            .collect();
        threads.push(thread::spawn(move || publish(&b, listen)));
        Queue {
            shared,
            threads: Mutex::new(threads),
        }
    }

    /// Stops cleanly: the file in progress goes back to waiting and the queue is saved.
    pub fn shutdown(&self) {
        {
            let mut st = self.shared.lock();
            st.shutdown = true;
            for active in &mut st.active {
                active.stop = Some(Stop::Requeue);
            }
            self.shared.announce(&mut st, true);
        }
        for handle in self.threads.lock().unwrap().drain(..) {
            let _ = handle.join();
        }
        save(&self.shared);
    }

    /// Whether closing now would leave something the user asked for in this session half done.
    /// A restored queue nobody resumed doesn't count, except for the jobs in `asked_for`.
    pub fn unfinished(&self, asked_for: &[u64]) -> bool {
        let st = self.shared.lock();
        let mut open = st.jobs.iter().filter(|j| j.can_run());
        open.any(|j| !st.restored || asked_for.contains(&j.id))
    }

    /// Stops taking jobs, unless there is work left.
    pub fn stop_if_idle(&self) -> bool {
        let mut st = self.shared.lock();
        if st.jobs.iter().any(Job::can_run) {
            return false;
        }
        st.shutdown = true;
        self.shared.announce(&mut st, true);
        true
    }

    /// Removes the jobs in `ids` that ended without a failure.
    pub fn forget(&self, ids: &[u64]) {
        let mut st = self.shared.lock();
        st.jobs
            .retain(|j| !(j.finished && j.counts.failed == 0 && ids.contains(&j.id)));
    }

    pub fn snapshot(&self) -> Snapshot {
        snapshot(&self.shared.lock())
    }

    fn change<T>(&self, f: impl FnOnce(&mut State) -> Result<T, String>) -> Result<T, String> {
        let mut st = self.shared.lock();
        let result = f(&mut st)?;
        // The app paused the queue itself and said why. With no job left to resume, neither
        // the message nor the pause means anything, and the next job would wait for no reason.
        if st.paused && st.notice.is_some() && !st.jobs.iter().any(Job::can_run) {
            st.paused = false;
            st.restored = false;
            st.notice = None;
        }
        self.shared.announce(&mut st, true);
        Ok(result)
    }

    pub fn add(&self, mut spec: JobSpec) -> Result<u64, String> {
        scan::validate(&mut spec)?;
        let id = self.change(|st| {
            if st.shutdown {
                return Err("m4ssc0py is closing.".into());
            }
            st.next_id += 1;
            st.jobs.push(Job::new(st.next_id, spec.clone()));
            Ok(st.next_id)
        })?;
        spawn_scan(&self.shared, id, spec);
        Ok(id)
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), String> {
        self.change(|st| {
            st.paused = paused;
            if !paused {
                st.restored = false;
                st.notice = None;
            }
            Ok(())
        })
    }

    /// Hides the message. A paused queue stays paused.
    pub fn dismiss_notice(&self) -> Result<(), String> {
        self.change(|st| {
            st.notice = None;
            Ok(())
        })
    }

    pub fn set_speed_limit(&self, bytes_per_second: u64) -> Result<(), String> {
        self.change(|st| {
            st.speed_limit = bytes_per_second;
            self.shared.speed_limit.store(bytes_per_second, Relaxed);
            Ok(())
        })
    }

    pub fn move_job(&self, id: u64, to: usize) -> Result<(), String> {
        self.change(|st| {
            let from = st.jobs.iter().position(|j| j.id == id);
            let job = st
                .jobs
                .remove(from.ok_or("That job is no longer in the queue.")?);
            let to = to.min(st.jobs.len());
            st.jobs.insert(to, job);
            Ok(())
        })
    }

    pub fn clear_finished(&self) -> Result<(), String> {
        self.change(|st| {
            st.jobs.retain(|j| !j.finished && !j.cancelled);
            Ok(())
        })
    }

    pub fn job_action(&self, id: u64, action: JobAction) -> Result<(), String> {
        self.change(|st| {
            let job = st.job(id)?;
            match action {
                JobAction::Hold if !job.finished => {
                    job.held = true;
                    st.stop_active(id, Stop::Requeue);
                }
                JobAction::Hold => {}
                JobAction::Resume => {
                    job.held = false;
                    job.cancelled = false;
                    job.error = None;
                }
                JobAction::Cancel => {
                    job.cancelled = true;
                    st.stop_active(id, Stop::Requeue);
                }
                JobAction::Remove => {
                    st.jobs.retain(|j| j.id != id);
                    st.stop_active(id, Stop::Requeue);
                }
                JobAction::RetryFailed => {
                    for i in 0..job.files.len() {
                        put_back(job, i, FileStatus::Failed);
                    }
                }
            }
            Ok(())
        })
    }

    pub fn skip_current(&self, id: u64, file: usize) -> Result<(), String> {
        self.change(|st| {
            if let Some(active) = st.active(id, file) {
                active.stop = Some(Stop::Skip);
            }
            Ok(())
        })
    }

    pub fn file_action(
        &self,
        id: u64,
        action: FileAction,
        selection: Selection,
    ) -> Result<(), String> {
        self.change(|st| {
            let active = files_in_progress(st, id);
            let job = st.job(id)?;
            let needle = selection.search.to_lowercase();
            let indexes: Vec<usize> = match selection.ids {
                Some(ids) => ids.into_iter().filter(|i| *i < job.files.len()).collect(),
                None => (0..job.files.len())
                    .filter(|i| job.matches(*i, selection.filter, &needle))
                    .collect(),
            };
            let mut stop = vec![];
            match action {
                FileAction::Skip => {
                    for i in indexes {
                        if active.contains(&i) {
                            stop.push(i);
                        } else if job.files[i].status == FileStatus::Waiting {
                            job.set_status(i, FileStatus::Skipped, Some("Skipped by you".into()));
                        }
                    }
                }
                FileAction::PutBack => {
                    for i in indexes {
                        put_back(job, i, FileStatus::Failed);
                        put_back(job, i, FileStatus::Skipped);
                    }
                }
                FileAction::CopyNext => {
                    let chosen: Vec<usize> = indexes
                        .into_iter()
                        .filter(|i| {
                            !active.contains(i) && job.files[*i].status == FileStatus::Waiting
                        })
                        .collect();
                    let set: std::collections::HashSet<_> = chosen.iter().copied().collect();
                    job.next.retain(|i| !set.contains(i));
                    for i in chosen.into_iter().rev() {
                        job.next.push_front(i);
                    }
                    job.revision += 1;
                }
            }
            for file in stop {
                if let Some(active) = st.active(id, file) {
                    active.stop = Some(Stop::Skip);
                }
            }
            Ok(())
        })
    }

    pub fn files(
        &self,
        id: u64,
        filter: Option<FileStatus>,
        search: &str,
        offset: usize,
        limit: usize,
    ) -> Result<FilePage, String> {
        let mut st = self.shared.lock();
        let active = files_in_progress(&st, id);
        let job = st.job(id)?;
        let needle = search.to_lowercase();
        let limit = limit.min(500);
        let (total, page): (usize, Vec<usize>) = if filter.is_none() && needle.is_empty() {
            let total = job.files.len();
            (
                total,
                (offset.min(total)..(offset + limit).min(total)).collect(),
            )
        } else {
            let mut total = 0;
            let mut page = vec![];
            for i in 0..job.files.len() {
                if job.matches(i, filter, &needle) {
                    if total >= offset && page.len() < limit {
                        page.push(i);
                    }
                    total += 1;
                }
            }
            (total, page)
        };
        let next: std::collections::HashSet<_> = job.next.iter().copied().collect();
        let rows = page
            .into_iter()
            .map(|i| FileRow {
                id: i,
                name: job.label(i),
                target: job.target_label(i),
                size: job.files[i].size,
                status: job.files[i].status,
                detail: job.files[i].detail.clone(),
                active: active.contains(&i),
                up_next: next.contains(&i),
            })
            .collect();
        Ok(FilePage { total, rows })
    }

    pub fn answer(
        &self,
        id: u64,
        file: usize,
        choice: Collision,
        for_all: bool,
    ) -> Result<(), String> {
        if choice == Collision::Ask {
            return Err("Choose what to do with the file.".into());
        }
        self.change(|st| {
            // A late click must not answer the next question.
            if st
                .prompt
                .as_ref()
                .is_some_and(|p| p.job == id && p.file == file)
            {
                st.answer = Some((id, file, choice));
                st.prompt = None;
                if for_all {
                    st.job(id)?.spec.collision = choice;
                }
            }
            Ok(())
        })
    }

    pub fn report(&self, id: u64) -> Result<String, String> {
        let mut st = self.shared.lock();
        let job = st.job(id)?;
        let quote = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        let mut csv = String::from("source,target,bytes,state,detail\r\n");
        for f in &job.files {
            let state = match f.status {
                FileStatus::Waiting => "waiting",
                FileStatus::Copied => "copied",
                FileStatus::Skipped => "skipped",
                FileStatus::Failed => "failed",
            };
            csv += &format!(
                "{},{},{},{state},{}\r\n",
                quote(&f.src.to_string_lossy()),
                quote(&f.dest.to_string_lossy()),
                f.size,
                quote(f.detail.as_deref().unwrap_or(""))
            );
        }
        Ok(csv)
    }
}

fn put_back(job: &mut Job, index: usize, from: FileStatus) {
    let file = &job.files[index];
    if file.status == from && !file.dest.as_os_str().is_empty() {
        job.set_status(index, FileStatus::Waiting, None);
        job.finished = false;
        // The target may have come back since, or gone.
        job.dirs_made = false;
    }
}

fn files_in_progress(st: &State, job: u64) -> Vec<usize> {
    let active = st.active.iter().filter(|a| a.job == job);
    active.map(|a| a.file).collect()
}

fn snapshot(st: &State) -> Snapshot {
    let speed = if st.paused || st.active.is_empty() {
        0
    } else {
        st.meter.speed(Instant::now())
    };
    let jobs = st
        .jobs
        .iter()
        .map(|job| {
            let current: u64 = (st.active.iter().filter(|a| a.job == job.id))
                .map(|a| match a.phase {
                    Phase::Copying => a.done.min(job.files[a.file].size),
                    Phase::Verifying => job.files[a.file].size,
                })
                .sum();
            let left = job.bytes.waiting - current.min(job.bytes.waiting);
            let seconds_left = (job.active_secs > 1.5 && job.worked > 0 && !job.finished)
                .then(|| (left as f64 * job.active_secs / job.worked as f64) as u64);
            JobView {
                id: job.id,
                spec: job.spec.clone(),
                status: st.status(job),
                counts: job.counts,
                total_files: job.counts.total(),
                total_bytes: job.bytes.total(),
                done_bytes: job.bytes.total() - left,
                seconds_left,
                trace: job.trace.clone(),
                error: job.error.clone(),
                revision: job.revision,
            }
        })
        .collect();
    // Show the biggest file: it stays on screen long enough to read.
    let biggest = (st.active.iter()).max_by_key(|a| {
        let job = st.jobs.iter().find(|j| j.id == a.job);
        job.map_or(0, |j| j.files[a.file].size)
    });
    let active = biggest.and_then(|a| {
        let job = st.jobs.iter().find(|j| j.id == a.job)?;
        Some(ActiveView {
            job: a.job,
            file: a.file,
            name: job.label(a.file),
            verifying: a.phase == Phase::Verifying,
            done: a.done,
            size: job.files[a.file].size,
            others: st.active.len() - 1,
        })
    });
    Snapshot {
        jobs,
        paused: st.paused,
        speed_limit: st.speed_limit,
        speed,
        notice: st.notice.clone(),
        active,
        prompt: st.prompt.clone(),
    }
}

fn spawn_scan(shared: &Arc<Shared>, id: u64, spec: JobSpec) {
    let shared = shared.clone();
    thread::spawn(move || {
        let alive = || {
            let st = shared.lock();
            !st.shutdown && st.jobs.iter().any(|j| j.id == id)
        };
        let result = scan::scan(&spec, &alive);
        let mut st = shared.lock();
        // A scan cut short by closing the app is incomplete. It runs again next time.
        if st.shutdown {
            return;
        }
        if let Ok(job) = st.job(id) {
            match result {
                Ok(scan) => job.install(scan),
                Err(e) => {
                    job.held = true;
                    job.error = Some(e);
                }
            }
            shared.announce(&mut st, true);
        }
    });
}

#[derive(Default)]
struct Batch {
    job: u64,
    files: VecDeque<usize>,
}

impl Batch {
    fn release(&mut self, shared: &Shared, st: &mut State) {
        if self.files.is_empty() {
            return;
        }
        if let Ok(job) = st.job(self.job) {
            for file in self.files.drain(..) {
                job.give_back(file);
            }
        }
        self.files.clear();
        wake(shared, st);
    }
}

/// Lets threads that found nothing to do look again.
fn wake(shared: &Shared, st: &mut State) {
    if st.blocked || st.starved {
        (st.blocked, st.starved) = (false, false);
        shared.work.notify_all();
    }
}

struct FileTask {
    job: u64,
    file: usize,
    src: PathBuf,
    dest: PathBuf,
    target: PathBuf,
    several_targets: bool,
    collision: Collision,
    operation: Operation,
    verify: bool,
    token: u64,
}

enum Step {
    Folders(u64, JobSpec, Vec<SavedDir>),
    File(FileTask),
    Finish(u64, JobSpec, Vec<SavedDir>),
}

/// Finds something to do. `batch` holds the files this thread has reserved in a job.
fn next_step(shared: &Shared, st: &mut State, batch: &mut Batch) -> Option<Step> {
    let current = (!st.paused)
        .then(|| st.jobs.iter().position(|j| j.can_run()))
        .flatten();
    // Keep to the batch unless the user changed what should happen next.
    let keep = current.is_some_and(|i| {
        let job = &st.jobs[i];
        job.id == batch.job && job.dirs_made && job.next.is_empty() && st.speed_limit == 0
    });
    if !keep {
        batch.release(shared, st);
    }
    let job = &mut st.jobs[current?];
    let active = &st.active;
    let id = job.id;
    if !job.scanned || job.busy {
        return None;
    }
    if !job.dirs_made {
        job.busy = true;
        return Some(Step::Folders(id, job.spec.clone(), job.dirs.clone()));
    }
    let reserved = loop {
        match batch.files.pop_front() {
            // It may have been skipped since.
            Some(file) if job.files[file].status != FileStatus::Waiting => job.give_back(file),
            other => break other,
        }
    };
    let Some(file) = reserved.or_else(|| job.peek()) else {
        if job.taken > 0 {
            st.starved = true;
            return None;
        }
        job.busy = true;
        return Some(Step::Finish(id, job.spec.clone(), job.dirs.clone()));
    };
    let entry = &job.files[file];
    let large = entry.size >= LARGE_FILE;
    let name = name_key(&entry.dest);
    // Large files go alone, but to all their targets together. A speed limit is for sparing
    // the disk, so it also means one file at a time.
    let must_wait = active.iter().any(|a| {
        st.speed_limit > 0 || a.names.contains(&name) || ((large || a.large) && a.src != entry.src)
    });
    if must_wait {
        st.blocked = true;
        if reserved.is_some() {
            batch.files.push_front(file);
            batch.release(shared, st);
        }
        return None;
    }
    if reserved.is_none() {
        let prioritised = job.next.front() == Some(&file);
        job.take(file);
        batch.job = id;
        if !large && !prioritised && st.speed_limit == 0 {
            batch.files = job.take_batch(file);
        }
    }
    let entry = &job.files[file];
    let task = FileTask {
        job: id,
        file,
        src: entry.src.clone(),
        dest: entry.dest.clone(),
        target: job.spec.targets[entry.target].clone(),
        several_targets: job.spec.targets.len() > 1,
        collision: job.spec.collision,
        operation: job.spec.operation,
        verify: job.spec.verify,
        token: st.token,
    };
    st.active.push(Active {
        job: id,
        file,
        phase: Phase::Copying,
        done: 0,
        stop: None,
        src: task.src.clone(),
        large,
        names: vec![name],
    });
    Some(Step::File(task))
}

fn work(shared: &Arc<Shared>) {
    let mut finished = None;
    let mut batch = Batch::default();
    loop {
        let step = {
            let mut st = shared.lock();
            if let Some((task, outcome, target_gone)) = finished.take() {
                finish_file(shared, &mut st, task, outcome, target_gone);
            }
            loop {
                if st.shutdown {
                    return;
                }
                if let Some(step) = next_step(shared, &mut st, &mut batch) {
                    break step;
                }
                if st.active.is_empty() {
                    st.meter = Meter::default();
                    st.last_work = None;
                }
                st = shared.work.wait(st).unwrap();
            }
        };
        match step {
            Step::Folders(id, spec, dirs) => {
                let failures = make_folders(&spec, &dirs);
                let mut st = shared.lock();
                let active = files_in_progress(&st, id);
                if let Ok(job) = st.job(id) {
                    job.busy = false;
                    job.dirs_made = true;
                    if failures.iter().all(Option::is_some) {
                        job.dirs_made = false;
                        job.held = true;
                        let reason = failures.into_iter().flatten().next().unwrap_or_default();
                        job.error = Some(format!("The target can't be opened: {reason}"));
                    } else if failures.iter().any(Option::is_some) {
                        // One bad target must not stop the others.
                        for i in 0..job.files.len() {
                            let file = &job.files[i];
                            if file.status != FileStatus::Waiting || active.contains(&i) {
                                continue;
                            }
                            if let Some(reason) = &failures[file.target] {
                                let detail = format!("The target can't be opened: {reason}");
                                job.set_status(i, FileStatus::Failed, Some(detail));
                            }
                        }
                    }
                }
                shared.announce(&mut st, true);
            }
            Step::File(task) => {
                let (outcome, target_gone) = copy_one(shared, &task);
                finished = Some((task, outcome, target_gone));
            }
            Step::Finish(id, spec, dirs) => {
                if spec.operation == Operation::Move {
                    remove_moved_dirs(&spec, &dirs);
                }
                let mut st = shared.lock();
                if let Ok(job) = st.job(id) {
                    job.busy = false;
                    // Files may have been put back while the lock was released.
                    job.finished = job.counts.waiting == 0;
                }
                shared.announce(&mut st, true);
            }
        }
    }
}

/// Makes every target and its folders. Returns, per target, why it can't be used.
fn make_folders(spec: &JobSpec, dirs: &[SavedDir]) -> Vec<Option<String>> {
    thread::scope(|scope| {
        let all: Vec<_> = (spec.targets.iter().enumerate())
            .map(|(i, target)| {
                scope.spawn(move || {
                    if let Err(e) = fs::create_dir_all(target) {
                        return Some(e.to_string());
                    }
                    // The scan lists each folder once per target, in target order.
                    // One that fails here fails again, with its reason, on its first file.
                    for dir in dirs.iter().skip(i).step_by(spec.targets.len()) {
                        let _ = fs::create_dir_all(&dir.dest);
                    }
                    None
                })
            })
            .collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    })
}

/// Removes source folders that are now empty. `remove_dir` refuses any that still hold files.
fn remove_moved_dirs(spec: &JobSpec, dirs: &[SavedDir]) {
    for dir in dirs.iter().rev() {
        let chosen = spec.sources.contains(&dir.src);
        if (spec.keep_source_dir || !chosen) && dir.dest.is_dir() {
            let _ = fs::remove_dir(&dir.src);
        }
    }
}

/// Returns what happened, and whether the target folder has vanished.
fn copy_one(shared: &Arc<Shared>, task: &FileTask) -> (Outcome, bool) {
    // Never recreate a target that vanished: it may be the mount point of a lost disk.
    if !task.target.is_dir() {
        return (Outcome::Failed("The target folder is gone".into()), true);
    }
    let request = Request {
        src: &task.src,
        dest: &task.dest,
        part_name: format!(".m4ssc0py-{:x}-{}-{}.part", task.token, task.job, task.file),
        collision: task.collision,
        operation: task.operation,
        verify: task.verify,
    };
    let mut worker = Worker {
        shared,
        id: task.job,
        file: task.file,
    };
    let outcome = copy::run(&request, &mut worker);
    let target_gone = matches!(outcome, Outcome::Failed(_)) && !task.target.is_dir();
    (outcome, target_gone)
}

fn finish_file(
    shared: &Shared,
    st: &mut State,
    task: FileTask,
    mut outcome: Outcome,
    target_gone: bool,
) {
    let (id, file, several_targets) = (task.job, task.file, task.several_targets);
    st.active.retain(|a| a.job != id || a.file != file);
    if matches!(outcome, Outcome::DiskFull) {
        if several_targets {
            outcome = Outcome::Failed("The target disk is full".into());
        } else {
            st.paused = true;
            let text = "The target disk is full. Free some space, then resume the queue.";
            st.notice = Some(text.into());
        }
    }
    let mut more_work = true;
    if let Ok(job) = st.job(id) {
        job.files[file].taken = false;
        job.taken -= 1;
        more_work = job.taken == 0 || matches!(outcome, Outcome::Requeue | Outcome::DiskFull);
        match outcome {
            _ if target_gone && !several_targets => {
                job.cursor = job.cursor.min(file);
                job.held = true;
                job.dirs_made = false;
                job.error = Some("The target folder is gone. Reconnect it, then resume.".into());
            }
            Outcome::Copied(detail) => job.set_status(file, FileStatus::Copied, detail),
            Outcome::Skipped(detail) => job.set_status(file, FileStatus::Skipped, Some(detail)),
            Outcome::Failed(detail) => job.set_status(file, FileStatus::Failed, Some(detail)),
            Outcome::Requeue | Outcome::DiskFull => job.cursor = job.cursor.min(file),
        }
    }
    if st.blocked || more_work {
        wake(shared, st);
    }
    shared.announce(st, false);
}

struct Worker<'a> {
    shared: &'a Arc<Shared>,
    id: u64,
    file: usize,
}

impl<'a> Worker<'a> {
    fn stop(&self, st: &mut State) -> Result<(), Stop> {
        match st.active(self.id, self.file).and_then(|a| a.stop.take()) {
            Some(stop) => Err(stop),
            None => Ok(()),
        }
    }

    /// Returns once the queue is running, or with the reason to give up on this file.
    fn wait_while_paused(
        &self,
        mut st: MutexGuard<'a, State>,
    ) -> Result<MutexGuard<'a, State>, Stop> {
        self.stop(&mut st)?;
        if st.paused {
            self.shared.announce(&mut st, false);
            while st.paused {
                st = self.shared.work.wait(st).unwrap();
                self.stop(&mut st)?;
            }
            st.meter = Meter::default();
            st.last_work = None;
        }
        Ok(st)
    }
}

impl Control for Worker<'_> {
    fn limited_step(&self) -> Option<usize> {
        match self.shared.speed_limit.load(Relaxed) {
            0 => None,
            // Ten steps a second keeps a slow copy responsive.
            limit => Some((limit / 10).clamp(4 << 10, 1 << 20) as usize),
        }
    }

    fn claim(&mut self, dest: &Path) -> bool {
        let name = name_key(dest);
        let mut st = self.shared.lock();
        if st.active.iter().any(|a| a.names.contains(&name)) {
            return false;
        }
        if let Some(active) = st.active(self.id, self.file) {
            active.names.push(name);
        }
        true
    }

    fn start_phase(&mut self, phase: Phase) -> Result<(), Stop> {
        let shared = self.shared;
        let mut st = self.wait_while_paused(shared.lock())?;
        if let Some(active) = st.active(self.id, self.file) {
            active.phase = phase;
            active.done = 0;
        }
        shared.announce(&mut st, false);
        Ok(())
    }

    fn advance(&mut self, phase: Phase, bytes: u64) -> Result<(), Stop> {
        let shared = self.shared;
        let mut st = shared.lock();
        let now = Instant::now();
        // Time nobody worked, such as a pause or an open question, doesn't count.
        let spent = st
            .last_work
            .replace(now)
            .map_or(0.0, |last| (now - last).as_secs_f64().min(1.0));
        if let Some(active) = st.active(self.id, self.file) {
            active.done += bytes;
        }
        if phase == Phase::Copying {
            st.meter.add(now, bytes);
        }
        let speed = st.meter.speed(now);
        let id = self.id;
        let current: u64 = (st.active.iter().filter(|a| a.job == id))
            .map(|a| a.done)
            .sum();
        if let Ok(job) = st.job(id) {
            job.active_secs += spent;
            if phase == Phase::Copying {
                job.worked += bytes;
                let total = job.bytes.total().max(1);
                let at = total - job.bytes.waiting + current;
                let slot = (at as u128 * TRACE_LEN as u128 / total as u128) as usize;
                job.trace[slot.min(TRACE_LEN - 1)] = speed;
            }
        }
        shared.announce(&mut st, false);
        st = self.wait_while_paused(st)?;

        let limit = st.speed_limit;
        if phase == Phase::Verifying || limit == 0 {
            return Ok(());
        }
        // Capped, because a step taken at full speed just before the limit can be huge.
        let cost = Duration::from_secs_f64((bytes as f64 / limit as f64).min(1.0));
        let due = st.pace.map_or(now, |pace| pace.max(now)) + cost;
        st.pace = Some(due);
        while st.speed_limit == limit {
            let wait = due.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                break;
            }
            st = shared.work.wait_timeout(st, wait).unwrap().0;
            st = self.wait_while_paused(st)?;
        }
        Ok(())
    }

    fn ask(&mut self, source: &Metadata, existing: &Metadata) -> Result<Collision, Stop> {
        let seconds = |m: &Metadata| {
            let since = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
            Some(since.as_secs())
        };
        let shared = self.shared;
        let (id, file) = (self.id, self.file);
        let mut st = shared.lock();
        loop {
            if let Err(stop) = self.stop(&mut st) {
                st.answer.take_if(|a| (a.0, a.1) == (id, file));
                if st
                    .prompt
                    .as_ref()
                    .is_some_and(|p| (p.job, p.file) == (id, file))
                {
                    st.prompt = None;
                }
                // Another thread may have a question of its own.
                shared.announce(&mut st, true);
                return Err(stop);
            }
            if let Some((_, _, choice)) = st.answer.take_if(|a| (a.0, a.1) == (id, file)) {
                shared.announce(&mut st, true);
                return Ok(choice);
            }
            let rule = st.job(id).map_err(|_| Stop::Requeue)?.spec.collision;
            if st.prompt.is_none() && st.answer.is_none() {
                // Someone may have answered for the whole job while this file waited.
                if rule != Collision::Ask {
                    return Ok(rule);
                }
                let job = st.job(id).map_err(|_| Stop::Requeue)?;
                let (name, target) = (job.label(file), job.target_label(file));
                st.prompt = Some(Prompt {
                    job: id,
                    file,
                    name,
                    target,
                    source_size: source.len(),
                    source_modified: seconds(source),
                    target_size: existing.len(),
                    target_modified: seconds(existing),
                });
                shared.announce(&mut st, false);
            }
            st = shared.work.wait(st).unwrap();
        }
    }
}

fn publish(shared: &Arc<Shared>, listen: impl Fn(Snapshot)) {
    let mut saved_at = Instant::now();
    loop {
        let (view, save_due) = {
            let mut st = shared.lock();
            while !st.changed && !st.save_now && !st.shutdown {
                // With a save outstanding, wake up for it even if nothing else happens.
                st = if st.save_later {
                    let (guard, timeout) = shared.news.wait_timeout(st, SAVE_EVERY).unwrap();
                    if timeout.timed_out() {
                        break_save(guard)
                    } else {
                        guard
                    }
                } else {
                    shared.news.wait(st).unwrap()
                };
            }
            if st.shutdown {
                return;
            }
            let save_due = st.save_now || (st.save_later && saved_at.elapsed() >= SAVE_EVERY);
            (
                std::mem::take(&mut st.changed).then(|| snapshot(&st)),
                save_due,
            )
        };
        if let Some(view) = view {
            listen(view);
        }
        if save_due {
            save(shared);
            saved_at = Instant::now();
        }
        thread::sleep(EMIT_EVERY);
    }
}

fn break_save(mut st: MutexGuard<'_, State>) -> MutexGuard<'_, State> {
    st.save_now = true;
    st
}

fn save(shared: &Shared) {
    let Some(path) = &shared.store else {
        let mut st = shared.lock();
        st.save_now = false;
        st.save_later = false;
        return;
    };
    let json = {
        let mut st = shared.lock();
        st.save_now = false;
        st.save_later = false;
        serde_json::to_vec(&SaveRef {
            version: 1,
            token: st.token,
            next_id: st.next_id,
            speed_limit: st.speed_limit,
            jobs: &st.jobs,
        })
    };
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let temp = path.with_extension("tmp");
        fs::write(&temp, json?)?;
        fs::rename(&temp, path)
    };
    if let Err(e) = write() {
        eprintln!(
            "m4ssc0py: could not save the queue to {}: {e}",
            path.display()
        );
    }
}

fn load(path: &Path) -> State {
    let Ok(bytes) = fs::read(path) else {
        return State::default();
    };
    match serde_json::from_slice::<Saved>(&bytes) {
        Ok(saved) => {
            let unfinished = saved.jobs.iter().any(|j| j.can_run());
            State {
                token: saved.token,
                next_id: saved.next_id,
                speed_limit: saved.speed_limit,
                // Never start writing to disks just because the app was opened.
                paused: unfinished,
                restored: unfinished,
                notice: unfinished
                    .then(|| "Your queue was restored. Resume it when you are ready.".into()),
                jobs: saved.jobs,
                ..State::default()
            }
        }
        Err(e) => {
            let _ = fs::rename(path, path.with_extension("bad"));
            State {
                notice: Some(format!("The saved queue could not be read: {e}")),
                ..State::default()
            }
        }
    }
}

#[cfg(test)]
#[path = "queue_tests.rs"]
mod tests;
