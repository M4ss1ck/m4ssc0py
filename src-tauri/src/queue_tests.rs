use super::*;
use std::fs::{create_dir_all, read, read_to_string, write};
use tempfile::TempDir;

struct Bench {
    dir: TempDir,
    q: Queue,
}

fn bench() -> Bench {
    Bench {
        dir: tempfile::tempdir().unwrap(),
        q: Queue::start(None, |_| {}),
    }
}

impl Bench {
    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }
    fn put(&self, p: &str, data: impl AsRef<[u8]>) {
        let path = self.path(p);
        create_dir_all(path.parent().unwrap()).unwrap();
        write(path, data).unwrap();
    }
    fn spec(&self, sources: &[&str]) -> JobSpec {
        let full = |p: &str| self.path(p);
        JobSpec {
            sources: sources.iter().map(|s| full(s)).collect(),
            targets: vec![full("out")],
            exclude: vec![],
            gitignore: false,
            keep_source_dir: true,
            collision: Collision::Overwrite,
            operation: Operation::Copy,
            verify: false,
        }
    }
    fn targets(&self, names: &[&str]) -> Vec<PathBuf> {
        let full = |p: &&str| self.path(p);
        names.iter().map(full).collect()
    }
    fn text(&self, p: &str) -> String {
        read_to_string(self.path(p)).unwrap()
    }
    fn view(&self, id: u64) -> JobView {
        self.q
            .snapshot()
            .jobs
            .into_iter()
            .find(|j| j.id == id)
            .unwrap()
    }
    fn until(&self, what: &str, ok: impl Fn(&Snapshot) -> bool) {
        let start = Instant::now();
        while !ok(&self.q.snapshot()) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "timed out: {what}"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }
    fn until_status(&self, id: u64, status: JobStatus) {
        self.until(&format!("{status:?}"), |s| {
            s.jobs.iter().any(|j| j.id == id && j.status == status)
        });
    }
    fn finish(&self, spec: JobSpec) -> JobView {
        let id = self.q.add(spec).unwrap();
        self.until_status(id, JobStatus::Done);
        self.view(id)
    }
    /// Adds a job slowed down so there is time to act on it, and waits until bytes flow.
    fn slow(&self, spec: JobSpec) -> u64 {
        self.q.set_speed_limit(100_000).unwrap();
        let id = self.q.add(spec).unwrap();
        self.until("bytes flowing", |s| {
            s.active.as_ref().is_some_and(|a| a.job == id && a.done > 0)
        });
        id
    }
    fn no_leftovers(&self) {
        let mut stack = vec![self.dir.path().to_path_buf()];
        while let Some(dir) = stack.pop() {
            for e in fs::read_dir(dir).unwrap().flatten() {
                assert!(
                    !e.file_name().to_string_lossy().ends_with(".part"),
                    "{:?}",
                    e.path()
                );
                if e.file_type().unwrap().is_dir() {
                    stack.push(e.path());
                }
            }
        }
    }
}

#[test]
fn copies_a_tree_and_keeps_times_and_empty_folders() {
    let b = bench();
    b.put("src/a.txt", "a");
    b.put("src/deep/b.txt", "bb");
    create_dir_all(b.path("src/empty")).unwrap();
    let old = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::options()
        .write(true)
        .open(b.path("src/a.txt"))
        .unwrap()
        .set_modified(old)
        .unwrap();

    let job = b.finish(JobSpec {
        verify: true,
        ..b.spec(&["src"])
    });
    assert_eq!(
        job.counts,
        Counts {
            copied: 2,
            ..Default::default()
        }
    );
    assert_eq!((job.done_bytes, job.total_bytes), (3, 3));
    assert_eq!(read_to_string(b.path("out/src/deep/b.txt")).unwrap(), "bb");
    assert!(b.path("out/src/empty").is_dir());
    assert_eq!(
        fs::metadata(b.path("out/src/a.txt"))
            .unwrap()
            .modified()
            .unwrap(),
        old
    );
    assert_eq!(
        b.q.files(job.id, None, "", 0, 1).unwrap().rows[0]
            .detail
            .as_deref(),
        Some("Verified")
    );
    b.no_leftovers();
}

#[test]
fn excludes_patterns_and_only_honours_gitignore_when_asked() {
    let b = bench();
    for f in [
        "src/.git/HEAD",
        "src/keep.txt",
        "src/x.log",
        "src/node_modules/m/i.js",
        "src/gen.txt",
        "src/dot.txt",
    ] {
        b.put(f, "x");
    }
    b.put("src/.gitignore", "gen.txt");
    b.put("src/.ignore", "dot.txt");
    let spec = JobSpec {
        exclude: vec!["node_modules".into(), "*.log".into()],
        ..b.spec(&["src"])
    };
    b.finish(spec.clone());
    assert!(b.path("out/src/gen.txt").exists() && b.path("out/src/dot.txt").exists());
    assert!(!b.path("out/src/x.log").exists() && !b.path("out/src/node_modules").exists());

    fs::remove_dir_all(b.path("out")).unwrap();
    b.finish(JobSpec {
        gitignore: true,
        ..spec
    });
    assert!(!b.path("out/src/gen.txt").exists());
    assert!(b.path("out/src/dot.txt").exists());
}

#[test]
fn each_collision_rule() {
    let b = bench();
    b.put("f.txt", "new");
    let run = |rule, existing_is_newer: bool| {
        let _ = fs::remove_dir_all(b.path("out"));
        b.put("out/f.txt", "old");
        let t = UNIX_EPOCH + Duration::from_secs(if existing_is_newer { 4_000_000_000 } else { 1 });
        fs::File::options()
            .write(true)
            .open(b.path("out/f.txt"))
            .unwrap()
            .set_modified(t)
            .unwrap();
        b.finish(JobSpec {
            collision: rule,
            ..b.spec(&["f.txt"])
        });
        read_to_string(b.path("out/f.txt")).unwrap()
    };
    assert_eq!(run(Collision::Overwrite, true), "new");
    assert_eq!(run(Collision::Skip, false), "old");
    assert_eq!(run(Collision::Newer, true), "old");
    assert_eq!(run(Collision::Newer, false), "new");
    assert_eq!(run(Collision::Rename, false), "old");
    assert_eq!(read_to_string(b.path("out/f_1.txt")).unwrap(), "new");
}

#[test]
fn asks_about_a_conflict_and_can_apply_it_to_the_rest() {
    let b = bench();
    for n in 0..3 {
        b.put(&format!("src/{n}"), "new");
        b.put(&format!("out/src/{n}"), "old");
    }
    let id =
        b.q.add(JobSpec {
            collision: Collision::Ask,
            ..b.spec(&["src"])
        })
        .unwrap();
    b.until("first question", |s| s.prompt.is_some());
    let first = b.q.snapshot().prompt.unwrap();
    b.q.answer(id, first.file + 1, Collision::Overwrite, true)
        .unwrap(); // wrong file: ignored
    b.q.answer(id, first.file, Collision::Skip, false).unwrap();
    b.until("second question", |s| {
        s.prompt.as_ref().is_some_and(|p| p.file != first.file)
    });
    assert!(b.q.answer(id, first.file, Collision::Ask, false).is_err());
    let second = b.q.snapshot().prompt.unwrap();
    b.q.answer(id, second.file, Collision::Overwrite, true)
        .unwrap();
    b.until_status(id, JobStatus::Done);
    let c = b.view(id).counts;
    assert_eq!((c.copied, c.skipped), (2, 1));
}

#[test]
fn holding_during_a_question_lets_the_next_job_run() {
    let b = bench();
    b.put("f", "new");
    b.put("g", "g");
    b.put("out/f", "old");
    let asking =
        b.q.add(JobSpec {
            collision: Collision::Ask,
            ..b.spec(&["f"])
        })
        .unwrap();
    let other = b.q.add(b.spec(&["g"])).unwrap();
    b.until("question", |s| s.prompt.is_some());
    b.q.job_action(asking, JobAction::Hold).unwrap();
    b.until_status(other, JobStatus::Done);
    assert!(b.q.snapshot().prompt.is_none());
    b.q.job_action(asking, JobAction::Resume).unwrap();
    b.until("question again", |s| s.prompt.is_some());
}

#[test]
fn pause_keeps_the_position_and_resume_completes_the_file() {
    let b = bench();
    let data: Vec<u8> = (0..60_000u32).map(|i| i as u8).collect();
    b.put("f", &data);
    let id = b.slow(b.spec(&["f"]));
    b.q.set_paused(true).unwrap();
    thread::sleep(Duration::from_millis(150));
    let held = b.q.snapshot().active.unwrap().done;
    thread::sleep(Duration::from_millis(150));
    assert_eq!(b.q.snapshot().active.unwrap().done, held);
    assert!(held > 0 && held < 60_000);
    b.q.set_speed_limit(0).unwrap();
    b.q.set_paused(false).unwrap();
    b.until_status(id, JobStatus::Done);
    assert_eq!(read(b.path("out/f")).unwrap(), data);
}

#[test]
fn the_speed_shown_does_not_spike_at_the_start() {
    let (mut meter, start) = (Meter::default(), Instant::now());
    for tenth in 0..20 {
        let now = start + Duration::from_millis(tenth * 100);
        meter.add(now, 100);
        assert!(meter.speed(now) <= 1000);
    }
    let now = start + Duration::from_millis(1900);
    assert_eq!(meter.speed(now), 1000);
}

#[test]
fn speed_limit_is_respected() {
    let b = bench();
    b.put("f", vec![0; 50_000]);
    b.q.set_speed_limit(100_000).unwrap();
    let start = Instant::now();
    b.finish(b.spec(&["f"]));
    let took = start.elapsed().as_secs_f64();
    assert!((0.45..1.5).contains(&took), "{took}");
}

#[test]
fn cancelling_leaves_the_existing_target_untouched_and_can_be_restarted() {
    let b = bench();
    b.put("f", vec![1; 500_000]);
    b.put("out/f", "precious");
    let id = b.slow(b.spec(&["f"]));
    b.q.job_action(id, JobAction::Cancel).unwrap();
    b.until("stopped", |s| s.active.is_none());
    assert_eq!(read_to_string(b.path("out/f")).unwrap(), "precious");
    b.no_leftovers();
    b.q.set_speed_limit(0).unwrap();
    b.q.job_action(id, JobAction::Resume).unwrap();
    b.until_status(id, JobStatus::Done);
    assert_eq!(read(b.path("out/f")).unwrap().len(), 500_000);
}

#[test]
fn jobs_run_in_list_order_and_can_be_reordered_held_and_removed() {
    let b = bench();
    for f in ["a", "b", "c", "d"] {
        b.put(f, "x");
    }
    b.q.set_paused(true).unwrap();
    let ids: Vec<u64> = ["a", "b", "c", "d"]
        .iter()
        .map(|f| b.q.add(b.spec(&[f])).unwrap())
        .collect();
    b.q.move_job(ids[2], 0).unwrap();
    b.q.job_action(ids[0], JobAction::Hold).unwrap();
    b.q.job_action(ids[3], JobAction::Remove).unwrap();
    let order: Vec<u64> = b.q.snapshot().jobs.iter().map(|j| j.id).collect();
    assert_eq!(order, [ids[2], ids[0], ids[1]]);
    b.q.set_paused(false).unwrap();
    b.until_status(ids[1], JobStatus::Done);
    assert!(b.path("out/c").exists() && !b.path("out/a").exists() && !b.path("out/d").exists());
    b.q.clear_finished().unwrap();
    assert_eq!(b.q.snapshot().jobs.len(), 1);
}

#[test]
fn files_can_be_skipped_put_back_and_copied_first() {
    let b = bench();
    for n in 0..6 {
        b.put(&format!("src/{n}"), "x");
    }
    b.q.set_paused(true).unwrap();
    let id = b.q.add(b.spec(&["src"])).unwrap();
    b.until_status(id, JobStatus::Queued);
    let sel = |ids: &[usize]| Selection {
        ids: Some(ids.to_vec()),
        filter: None,
        search: String::new(),
    };
    b.q.file_action(id, FileAction::Skip, sel(&[0, 1, 99]))
        .unwrap();
    b.q.file_action(id, FileAction::PutBack, sel(&[1])).unwrap();
    b.q.file_action(id, FileAction::CopyNext, sel(&[4, 3]))
        .unwrap();
    {
        let mut st = b.q.shared.lock();
        let job = st.job(id).unwrap();
        assert_eq!(job.next, [4, 3]);
        assert_eq!(job.peek(), Some(4));
        job.take(4);
        assert_eq!(job.peek(), Some(3));
        job.give_back(4);
        job.next = [4, 3].into();
    }
    b.q.set_paused(false).unwrap();
    b.until_status(id, JobStatus::Done);
    let c = b.view(id).counts;
    assert_eq!((c.copied, c.skipped), (5, 1));

    // Putting a file back reopens a finished job.
    let all = Selection {
        ids: None,
        filter: Some(FileStatus::Skipped),
        search: String::new(),
    };
    b.q.file_action(id, FileAction::PutBack, all).unwrap();
    b.until("reopened job done", |s| s.jobs[0].counts.copied == 6);
}

#[test]
fn skipping_the_current_file_moves_on() {
    let b = bench();
    b.put("src/a", vec![0; 900_000]);
    b.put("src/b", "b");
    let id = b.slow(b.spec(&["src"]));
    let big =
        b.q.files(id, None, "", 0, 9)
            .unwrap()
            .rows
            .into_iter()
            .find(|r| r.size > 9)
            .unwrap();
    // The walk order is up to the filesystem, so wait for the big one.
    b.until("big file", |s| {
        s.active.as_ref().is_some_and(|a| a.file == big.id)
    });
    b.q.skip_current(id, big.id).unwrap();
    b.until_status(id, JobStatus::Done);
    let c = b.view(id).counts;
    assert_eq!((c.copied, c.skipped), (1, 1));
    b.no_leftovers();
}

#[test]
fn a_failure_does_not_stop_the_job_and_retry_copies_only_that_file() {
    let b = bench();
    b.put("src/a", "a");
    b.put("src/b", "b");
    create_dir_all(b.path("out/src/a")).unwrap(); // a folder where a file must go
    let job = b.finish(JobSpec {
        collision: Collision::Ask,
        ..b.spec(&["src"])
    });
    assert_eq!((job.counts.copied, job.counts.failed), (1, 1));
    fs::remove_dir(b.path("out/src/a")).unwrap();
    b.q.job_action(job.id, JobAction::RetryFailed).unwrap();
    b.until("retry", |s| s.jobs[0].counts.copied == 2);
    let csv = b.q.report(job.id).unwrap();
    assert_eq!(csv.lines().count(), 3);
}

#[test]
fn move_removes_what_it_copied_and_nothing_else() {
    let b = bench();
    b.put("src/a", "a");
    b.put("src/sub/b", "b");
    b.put("src/skip/c.log", "c");
    for verify in [false, true] {
        let spec = JobSpec {
            operation: Operation::Move,
            verify,
            exclude: vec!["*.log".into()],
            ..b.spec(&["src"])
        };
        b.finish(spec);
        assert!(!b.path("src/a").exists() && !b.path("src/sub").exists());
        assert!(b.path("src/skip/c.log").exists());
        assert_eq!(read_to_string(b.path("out/src/sub/b")).unwrap(), "b");
        b.put("src/a", "a");
        b.put("src/sub/b", "b");
    }
}

#[cfg(unix)]
#[test]
fn moving_a_file_onto_itself_never_deletes_it() {
    let b = bench();
    b.put("out/f", "only copy");
    let job = b.finish(JobSpec {
        operation: Operation::Move,
        ..b.spec(&["out/f"])
    });
    assert_eq!(job.counts.failed, 1);
    std::os::unix::fs::symlink(b.path("out"), b.path("alias")).unwrap();
    let job = b.finish(JobSpec {
        operation: Operation::Move,
        ..b.spec(&["alias/f"])
    });
    assert_eq!(job.counts.failed, 1);
    assert_eq!(read_to_string(b.path("out/f")).unwrap(), "only copy");
}

#[test]
fn moving_two_sources_with_one_name_keeps_both() {
    let b = bench();
    b.put("x/n.txt", "x");
    b.put("y/n.txt", "y");
    b.finish(JobSpec {
        keep_source_dir: false,
        operation: Operation::Move,
        ..b.spec(&["x", "y"])
    });
    assert_eq!(
        (b.text("out/n.txt"), b.text("out/n_1.txt")),
        ("x".into(), "y".into())
    );
}

#[test]
fn copying_sources_with_one_name_follows_the_rule_in_order() {
    for (rule, kept, copied) in [
        (Collision::Overwrite, "4", 5),
        (Collision::Skip, "0", 1),
        (Collision::Rename, "0", 5),
    ] {
        let b = bench();
        let names: Vec<String> = (0..5).map(|i| format!("s{i}/same.txt")).collect();
        for (i, name) in names.iter().enumerate() {
            b.put(name, i.to_string());
        }
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let job = b.finish(JobSpec {
            collision: rule,
            ..b.spec(&names)
        });
        assert_eq!(job.counts.copied, copied, "{rule:?}");
        assert_eq!(b.text("out/same.txt"), kept, "{rule:?}");
        if rule == Collision::Rename {
            assert_eq!(b.text("out/same_4.txt"), "4");
        }
    }
}

#[test]
fn every_target_gets_an_identical_tree() {
    let b = bench();
    for i in 0..500 {
        b.put(&format!("src/d{}/f{i}", i % 7), format!("content {i}"));
    }
    let big: Vec<u8> = (0..LARGE_FILE + 4097).map(|i| (i % 251) as u8).collect();
    b.put("src/d3/big", &big);
    create_dir_all(b.path("src/empty")).unwrap();
    for verify in [false, true] {
        let names = if verify {
            ["v1", "v2", "v3"]
        } else {
            ["t1", "t2", "t3"]
        };
        let job = b.finish(JobSpec {
            verify,
            targets: b.targets(&names),
            ..b.spec(&["src"])
        });
        assert_eq!(
            job.counts,
            Counts {
                copied: 1503,
                ..Default::default()
            }
        );
        assert_eq!(job.done_bytes, job.total_bytes);
        for t in names {
            assert!(b.path(t).join("src/empty").is_dir());
            assert!(read(b.path(t).join("src/d3/big")).unwrap() == big);
            for i in 0..500 {
                assert_eq!(
                    b.text(&format!("{t}/src/d{}/f{i}", i % 7)),
                    format!("content {i}")
                );
            }
        }
    }
    b.no_leftovers();
}

#[test]
fn one_bad_target_does_not_stop_the_others_and_can_be_retried() {
    let b = bench();
    b.put("src/a", "a");
    b.q.set_paused(true).unwrap();
    let spec = JobSpec {
        targets: b.targets(&["t1", "bad/t2", "t3"]),
        ..b.spec(&["src"])
    };
    let id = b.q.add(spec).unwrap();
    b.put("bad", "a file where a folder must go");
    b.q.set_paused(false).unwrap();
    b.until_status(id, JobStatus::Done);
    assert_eq!(
        b.view(id).counts,
        Counts {
            copied: 2,
            failed: 1,
            ..Default::default()
        }
    );
    let failed =
        b.q.files(id, Some(FileStatus::Failed), "", 0, 9)
            .unwrap()
            .rows
            .remove(0);
    assert!(failed.target.unwrap().ends_with("t2"));
    fs::remove_file(b.path("bad")).unwrap();
    b.q.job_action(id, JobAction::RetryFailed).unwrap();
    b.until("retry", |s| s.jobs[0].counts.copied == 3);
    assert_eq!(b.text("bad/t2/src/a"), "a");
}

#[test]
fn repeated_targets_count_once_and_a_move_takes_only_one() {
    let b = bench();
    b.put("f", "f");
    let job = b.finish(JobSpec {
        targets: b.targets(&["out", "./out", "out/"]),
        ..b.spec(&["f"])
    });
    assert_eq!(job.spec.targets.len(), 1);
    assert_eq!(job.total_files, 1);
    let spec = JobSpec {
        operation: Operation::Move,
        targets: b.targets(&["t1", "t2"]),
        ..b.spec(&["f"])
    };
    assert!(b.q.add(spec).unwrap_err().contains("one target"));
}

#[test]
fn collisions_are_decided_per_target() {
    for (rule, copied, kept) in [
        (Collision::Overwrite, 3, "new"),
        (Collision::Skip, 2, "old"),
        (Collision::Rename, 3, "old"),
    ] {
        let b = bench();
        b.put("a.txt", "new");
        b.put("t2/a.txt", "old");
        let targets = b.targets(&["t1", "t2", "t3"]);
        let job = b.finish(JobSpec {
            collision: rule,
            targets,
            ..b.spec(&["a.txt"])
        });
        assert_eq!(job.counts.copied, copied, "{rule:?}");
        assert_eq!(
            (b.text("t1/a.txt"), b.text("t2/a.txt")),
            ("new".into(), kept.into())
        );
        assert_eq!(b.path("t2/a_1.txt").exists(), rule == Collision::Rename);
        assert!(!b.path("t1/a_1.txt").exists());
    }
}

#[test]
fn keeping_both_never_overwrites_a_source_with_the_numbered_name() {
    // a.txt wants a_1.txt while another thread copies the real a_1.txt.
    for _ in 0..30 {
        let b = bench();
        for name in ["a", "a_1", "a_2"] {
            b.put(&format!("src/{name}.txt"), name);
        }
        b.put("out/src/a.txt", "old");
        let job = b.finish(JobSpec {
            collision: Collision::Rename,
            ..b.spec(&["src"])
        });
        assert_eq!(job.counts.copied, 3);
        let files = fs::read_dir(b.path("out/src")).unwrap();
        let mut found: Vec<String> = files
            .map(|f| read_to_string(f.unwrap().path()).unwrap())
            .collect();
        found.sort();
        assert_eq!(found, ["a", "a_1", "a_2", "old"]);
    }
}

#[test]
fn many_conflicts_at_once_ask_one_at_a_time() {
    let b = bench();
    for i in 0..60 {
        b.put(&format!("src/{i}"), "new");
        b.put(&format!("out/src/{i}"), "old");
    }
    let id =
        b.q.add(JobSpec {
            collision: Collision::Ask,
            ..b.spec(&["src"])
        })
        .unwrap();
    let mut asked = vec![];
    while asked.len() < 10 {
        b.until("a new question", |s| {
            s.prompt.as_ref().is_some_and(|p| !asked.contains(&p.file))
        });
        let file = b.q.snapshot().prompt.unwrap().file;
        asked.push(file);
        b.q.answer(id, file, Collision::Skip, asked.len() == 10)
            .unwrap();
    }
    b.until_status(id, JobStatus::Done);
    assert_eq!(b.view(id).counts.skipped, 60);
}

#[test]
fn pausing_a_parallel_job_stops_it_and_resuming_loses_nothing() {
    let b = bench();
    for i in 0..3000 {
        b.put(&format!("src/{i}"), "x");
    }
    let spec = JobSpec {
        targets: b.targets(&["t1", "t2"]),
        ..b.spec(&["src"])
    };
    let id = b.q.add(spec).unwrap();
    b.until("started", |s| s.jobs[0].counts.copied > 0);
    b.q.set_paused(true).unwrap();
    thread::sleep(Duration::from_millis(50));
    let paused = b.view(id).counts;
    thread::sleep(Duration::from_millis(50));
    assert_eq!(b.view(id).counts, paused);
    b.q.set_paused(false).unwrap();
    b.until_status(id, JobStatus::Done);
    assert_eq!(b.view(id).counts.copied, 6000);
    b.no_leftovers();
}

#[test]
fn a_path_pattern_hits_only_that_entry() {
    let b = bench();
    b.put("src/docs/old/note.md", "");
    b.put("src/docs/plan.md", "");
    let exclude = vec!["docs/old".into(), "docs/plan.md".into()];
    b.finish(JobSpec {
        exclude,
        ..b.spec(&["src"])
    });
    assert!(b.path("out/src/docs/old/note.md").exists());
    assert!(!b.path("out/src/docs/plan.md").exists());
}

#[test]
fn a_target_inside_the_source_is_not_copied_into_itself() {
    let b = bench();
    b.put("src/a", "a");
    b.put("src/backup/old", "old");
    let mut spec = b.spec(&["src"]);
    spec.targets = b.targets(&["src/backup"]);
    let job = b.finish(spec.clone());
    assert_eq!(job.total_files, 2);
    assert!(!b.path("src/backup/src/backup/src").exists());
    spec.operation = Operation::Move;
    assert!(b.q.add(spec).unwrap_err().contains("into itself"));
}

#[test]
fn bad_jobs_are_refused_with_a_reason() {
    let b = bench();
    b.put("src/a", "a");
    b.put("file", "");
    let refused = |spec: JobSpec| b.q.add(spec).unwrap_err();
    refused(JobSpec {
        sources: vec![],
        ..b.spec(&["src"])
    });
    refused(JobSpec {
        targets: vec!["relative".into()],
        ..b.spec(&["src"])
    });
    refused(JobSpec {
        targets: b.targets(&["file"]),
        ..b.spec(&["src"])
    });
    refused(JobSpec {
        targets: b.targets(&["."]),
        ..b.spec(&["src"])
    });
    refused(JobSpec {
        exclude: vec!["[".into()],
        ..b.spec(&["src"])
    });
    refused(b.spec(&["missing"]));
    assert!(b.q.snapshot().jobs.is_empty());
}

#[test]
fn an_unusable_target_holds_the_job_instead_of_failing_every_file() {
    let b = bench();
    b.put("src/a", "a");
    b.q.set_paused(true).unwrap();
    let mut spec = b.spec(&["src"]);
    spec.targets = b.targets(&["gone/deep"]);
    let id = b.q.add(spec).unwrap();
    b.put("gone", "now a file");
    b.q.set_paused(false).unwrap();
    b.until_status(id, JobStatus::Held);
    assert!(b.view(id).error.is_some());
    fs::remove_file(b.path("gone")).unwrap();
    b.q.job_action(id, JobAction::Resume).unwrap();
    b.until_status(id, JobStatus::Done);
}

#[test]
fn the_queue_survives_a_restart_mid_file() {
    let mut b = bench();
    let store = b.path("state/queue.json");
    b.q = Queue::start(Some(store.clone()), |_| {});
    b.put("f", vec![7; 800_000]);
    let id = b.slow(b.spec(&["f"]));
    b.q.shutdown();
    b.no_leftovers();
    assert!(!b.path("out/f").exists());

    b.q = Queue::start(Some(store.clone()), |_| {});
    let s = b.q.snapshot();
    assert!(s.paused && s.notice.is_some());
    assert_eq!(s.speed_limit, 100_000);
    b.q.set_speed_limit(0).unwrap();
    b.q.set_paused(false).unwrap();
    b.until_status(id, JobStatus::Done);
    assert_eq!(read(b.path("out/f")).unwrap(), vec![7; 800_000]);
    b.q.shutdown();

    write(&store, "{broken").unwrap();
    b.q = Queue::start(Some(store.clone()), |_| {});
    assert!(b.q.snapshot().notice.is_some());
    assert!(store.with_extension("bad").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn names_that_are_not_utf8_are_copied_and_saved() {
    use std::os::unix::ffi::OsStrExt;
    let mut b = bench();
    let store = b.path("queue.json");
    b.q = Queue::start(Some(store.clone()), |_| {});
    let odd = std::ffi::OsStr::from_bytes(b"caf\xe9");
    create_dir_all(b.path("src")).unwrap();
    write(b.path("src").join(odd), "x").unwrap();
    let id = b.finish(b.spec(&["src"])).id;
    assert!(b.path("out/src").join(odd).exists());
    b.q.shutdown();
    b.q = Queue::start(Some(store), |_| {});
    assert_eq!(b.view(id).counts.copied, 1);
}

#[cfg(unix)]
#[test]
fn linked_folders_are_reported_and_linked_files_are_copied() {
    use std::os::unix::fs::symlink;
    let b = bench();
    b.put("real/x", "x");
    b.put("src/a", "a");
    symlink(b.path("real"), b.path("src/dirlink")).unwrap();
    symlink(b.path("real/x"), b.path("src/filelink")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(b.path("real/x"), fs::Permissions::from_mode(0o555)).unwrap();
    let job = b.finish(b.spec(&["src"]));
    assert_eq!((job.counts.copied, job.counts.skipped), (2, 1));
    let copy = fs::symlink_metadata(b.path("out/src/filelink")).unwrap();
    assert!(copy.is_file());
    assert_eq!(copy.permissions().mode() & 0o777, 0o555);
}

#[test]
fn listing_100k_files_is_fast_enough_to_scroll() {
    let b = bench();
    b.q.set_paused(true).unwrap();
    b.put("f", "");
    let id = b.q.add(b.spec(&["f"])).unwrap();
    b.until_status(id, JobStatus::Queued);
    {
        let mut st = b.q.shared.lock();
        let job = st.job(id).unwrap();
        let target = PathBuf::from(&job.spec.targets[0]);
        job.files = (0..100_000)
            .map(|n| FileEntry {
                src: format!("/src/folder/{n}.jpg").into(),
                dest: target.join(format!("folder/{n}.jpg")),
                target: 0,
                size: 1,
                status: FileStatus::Waiting,
                detail: None,
                taken: false,
            })
            .collect();
    }
    let start = Instant::now();
    assert_eq!(b.q.files(id, None, "", 99_990, 100).unwrap().rows.len(), 10);
    let plain = start.elapsed();
    let start = Instant::now();
    assert_eq!(
        b.q.files(id, Some(FileStatus::Waiting), "99999.JPG", 0, 100)
            .unwrap()
            .total,
        1
    );
    eprintln!("100k files: page {plain:?}, search {:?}", start.elapsed());
    // Generous, because tests run unoptimised on shared machines.
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn interfering_all_the_time_loses_and_repeats_nothing() {
    let b = bench();
    for i in 0..3000 {
        b.put(&format!("src/d{}/{i}", i % 5), i.to_string());
        if i < 300 {
            b.put(&format!("other/{i}"), "x");
        }
    }
    let spec = JobSpec {
        targets: b.targets(&["t1", "t2"]),
        collision: Collision::Rename,
        ..b.spec(&["src"])
    };
    let id = b.q.add(spec).unwrap();
    let other = b.q.add(b.spec(&["other"])).unwrap();
    for round in 0..40 {
        match round % 5 {
            0 => b.q.set_paused(true).unwrap(),
            1 => b.q.set_paused(false).unwrap(),
            2 => b.q.set_speed_limit(1 << 20).unwrap(),
            3 => b.q.set_speed_limit(0).unwrap(),
            _ => {
                // Fails once the job is done, which is fine.
                let _ = b.q.job_action(id, JobAction::Hold);
                let _ = b.q.job_action(id, JobAction::Resume);
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
    b.until_status(id, JobStatus::Done);
    b.until_status(other, JobStatus::Done);
    assert_eq!(b.view(id).counts.copied, 6000);
    for target in ["t1", "t2"] {
        for i in 0..3000 {
            assert_eq!(
                b.text(&format!("{target}/src/d{}/{i}", i % 5)),
                i.to_string()
            );
        }
        // A file copied twice would have left a numbered copy.
        let count: usize = (0..5)
            .map(|d| {
                fs::read_dir(b.path(&format!("{target}/src/d{d}")))
                    .unwrap()
                    .count()
            })
            .sum();
        assert_eq!(count, 3000);
    }
    b.no_leftovers();
}

#[test]
fn the_restored_notice_goes_away_with_the_jobs_it_is_about() {
    let mut b = bench();
    let store = b.path("state/queue.json");
    b.q = Queue::start(Some(store.clone()), |_| {});
    b.put("f", vec![7; 800_000]);
    let id = b.slow(b.spec(&["f"]));
    b.q.shutdown();

    b.q = Queue::start(Some(store), |_| {});
    b.q.set_speed_limit(0).unwrap();
    assert!(b.q.snapshot().notice.is_some(), "still a job to resume");
    b.q.job_action(id, JobAction::Cancel).unwrap();
    let s = b.q.snapshot();
    assert_eq!(s.notice, None);
    // The app paused the queue for that job, so the next one must not wait for a resume.
    assert!(!s.paused);
}

#[test]
fn dismissing_the_notice_hides_it_and_starts_nothing() {
    let mut b = bench();
    let store = b.path("state/queue.json");
    b.q = Queue::start(Some(store.clone()), |_| {});
    b.put("f", vec![7; 800_000]);
    b.slow(b.spec(&["f"]));
    b.q.shutdown();

    b.q = Queue::start(Some(store.clone()), |_| {});
    b.q.dismiss_notice().unwrap();
    let s = b.q.snapshot();
    assert!(s.notice.is_none() && s.paused);
    b.q.shutdown();

    // Nothing is paused here, so dismissing is the only way to get rid of this one.
    write(&store, "{broken").unwrap();
    b.q = Queue::start(Some(store), |_| {});
    b.q.dismiss_notice().unwrap();
    assert!(b.q.snapshot().notice.is_none());
}

#[test]
fn closing_asks_only_about_work_of_this_session() {
    let mut b = bench();
    let store = b.path("state/queue.json");
    b.q = Queue::start(Some(store.clone()), |_| {});
    assert!(!b.q.unfinished(&[]));
    b.put("f", vec![7; 800_000]);
    let id = b.slow(b.spec(&["f"]));
    assert!(b.q.unfinished(&[]));
    b.q.set_paused(true).unwrap();
    assert!(b.q.unfinished(&[]), "paused halfway is not finished");
    b.q.shutdown();

    b.q = Queue::start(Some(store), |_| {});
    assert!(!b.q.unfinished(&[]), "only opened to look at");
    assert!(b.q.unfinished(&[id]), "a paste that waits behind it");
    b.q.set_paused(false).unwrap();
    assert!(b.q.unfinished(&[]));
    b.q.job_action(id, JobAction::Cancel).unwrap();
    assert!(!b.q.unfinished(&[id]));
}

#[test]
fn a_closing_queue_finishes_first_and_then_takes_no_more_jobs() {
    let b = bench();
    b.put("f", vec![7; 800_000]);
    let id = b.slow(b.spec(&["f"]));
    assert!(!b.q.stop_if_idle());
    b.q.set_speed_limit(0).unwrap();
    b.until_status(id, JobStatus::Done);
    assert!(b.q.stop_if_idle());
    // The file manager gets this refusal and pastes by itself.
    assert!(b.q.add(b.spec(&["f"])).is_err());
    assert_eq!(b.q.snapshot().jobs.len(), 1);
}

#[test]
fn only_listed_jobs_that_went_well_are_forgotten() {
    let b = bench();
    b.put("f", "f");
    let good = b.finish(b.spec(&["f"])).id;
    let other = b.finish(b.spec(&["f"])).id;
    let mut spec = b.spec(&["f"]);
    spec.collision = Collision::Ask;
    let waiting = b.q.add(spec).unwrap();
    b.until("the question", |s| s.prompt.is_some());
    b.q.forget(&[good, waiting]);
    let left: Vec<_> = b.q.snapshot().jobs.iter().map(|j| j.id).collect();
    assert_eq!(left, [other, waiting]);
}
