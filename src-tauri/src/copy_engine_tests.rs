use super::*;
use tempfile::TempDir;

fn write(path: PathBuf, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn read(path: PathBuf) -> String {
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {}", path.display(), e))
}

fn request(sources: &[PathBuf], targets: &[PathBuf]) -> CopyRequest {
    CopyRequest {
        sources: sources.to_vec(),
        targets: targets.to_vec(),
        blacklist: vec![],
        respect_gitignore: false,
        include_source_dir: false,
        collision_mode: CollisionMode::Overwrite,
    }
}

fn run_quiet(request: &CopyRequest) -> CopySummary {
    run(request, &|_| {}).unwrap()
}

fn summary(copied: u64, skipped: u64, errors: u64) -> CopySummary {
    CopySummary {
        copied,
        skipped,
        errors,
    }
}

/// A source directory and three targets that don't exist yet.
fn setup() -> (TempDir, PathBuf, Vec<PathBuf>) {
    let tmp = TempDir::new().unwrap();
    let source = tmp.path().join("src");
    fs::create_dir(&source).unwrap();
    let targets = (1..=3)
        .map(|i| tmp.path().join(format!("t{}", i)))
        .collect();
    (tmp, source, targets)
}

#[test]
fn every_target_gets_an_identical_tree() {
    let (_tmp, source, targets) = setup();
    for i in 0..500 {
        write(
            source.join(format!("d{}/f{}.txt", i % 7, i)),
            &format!("content {}", i),
        );
    }
    fs::create_dir(source.join("empty")).unwrap();
    let mut req = request(&[source], &targets);
    req.include_source_dir = true;

    assert_eq!(run_quiet(&req), summary(1500, 0, 0));
    for target in &targets {
        assert!(target.join("src/empty").is_dir());
        for i in 0..500 {
            assert_eq!(
                read(target.join(format!("src/d{}/f{}.txt", i % 7, i))),
                format!("content {}", i)
            );
        }
    }
}

#[test]
fn large_files_reach_every_target_intact() {
    let (_tmp, source, targets) = setup();
    let content: Vec<u8> = (0..LARGE_FILE + 4097).map(|i| (i % 251) as u8).collect();
    fs::write(source.join("big.bin"), &content).unwrap();

    assert_eq!(run_quiet(&request(&[source], &targets)), summary(3, 0, 0));
    for target in &targets {
        assert!(fs::read(target.join("big.bin")).unwrap() == content);
    }
}

#[test]
fn one_bad_target_does_not_stop_the_others() {
    let (tmp, source, mut targets) = setup();
    write(source.join("a.txt"), "a");
    write(tmp.path().join("file"), "");
    targets[1] = tmp.path().join("file/not-a-dir");

    assert_eq!(run_quiet(&request(&[source], &targets)), summary(2, 0, 1));
    assert_eq!(read(targets[0].join("a.txt")), "a");
    assert_eq!(read(targets[2].join("a.txt")), "a");
}

#[test]
fn fails_when_no_target_is_usable() {
    let (tmp, source, _) = setup();
    write(tmp.path().join("file"), "");
    let bad = tmp.path().join("file/nope");
    assert!(run(&request(std::slice::from_ref(&source), &[bad]), &|_| {}).is_err());
    assert!(run(&request(&[source], &[]), &|_| {}).is_err());
}

#[test]
fn repeated_target_is_copied_once() {
    let (_tmp, source, targets) = setup();
    write(source.join("a.txt"), "a");
    let same = targets[0].join(".");
    let req = request(&[source], &[targets[0].clone(), same]);
    assert_eq!(run_quiet(&req), summary(1, 0, 0));
}

#[test]
fn collisions_are_decided_per_target() {
    for (mode, expected, kept, renamed) in [
        (CollisionMode::Overwrite, summary(3, 0, 0), "new", false),
        (CollisionMode::Skip, summary(2, 1, 0), "old", false),
        (CollisionMode::Rename, summary(3, 0, 0), "old", true),
    ] {
        let (_tmp, source, targets) = setup();
        write(source.join("a.txt"), "new");
        write(targets[1].join("a.txt"), "old");
        let mut req = request(&[source], &targets);
        req.collision_mode = mode;

        assert_eq!(run_quiet(&req), expected, "{:?}", mode);
        assert_eq!(read(targets[0].join("a.txt")), "new", "{:?}", mode);
        assert_eq!(read(targets[1].join("a.txt")), kept, "{:?}", mode);
        assert_eq!(targets[1].join("a_1.txt").exists(), renamed, "{:?}", mode);
        assert!(!targets[0].join("a_1.txt").exists(), "{:?}", mode);
    }
}

#[test]
fn rename_never_clobbers_a_source_that_already_has_the_numbered_name() {
    // a.txt wants a_1.txt while another thread is copying the real a_1.txt.
    for _ in 0..50 {
        let (_tmp, source, targets) = setup();
        for name in ["a", "a_1", "a_2"] {
            write(source.join(format!("{}.txt", name)), name);
        }
        write(targets[0].join("a.txt"), "old");
        let mut req = request(&[source], &targets[..1]);
        req.collision_mode = CollisionMode::Rename;

        assert_eq!(run_quiet(&req), summary(3, 0, 0));
        let mut contents: Vec<String> = fs::read_dir(&targets[0])
            .unwrap()
            .map(|entry| read(entry.unwrap().path()))
            .collect();
        contents.sort();
        assert_eq!(contents, ["a", "a_1", "a_2", "old"]);
    }
}

#[test]
fn sources_sharing_a_name_keep_their_order() {
    for (mode, expected, main) in [
        (CollisionMode::Overwrite, summary(5, 0, 0), "4"),
        (CollisionMode::Skip, summary(1, 4, 0), "0"),
        (CollisionMode::Rename, summary(5, 0, 0), "0"),
    ] {
        let (tmp, _, targets) = setup();
        let sources: Vec<PathBuf> = (0..5)
            .map(|i| {
                let path = tmp.path().join(format!("s{}/same.txt", i));
                write(path.clone(), &i.to_string());
                path
            })
            .collect();
        let mut req = request(&sources, &targets[..1]);
        req.collision_mode = mode;

        assert_eq!(run_quiet(&req), expected, "{:?}", mode);
        assert_eq!(read(targets[0].join("same.txt")), main, "{:?}", mode);
        if mode == CollisionMode::Rename {
            assert_eq!(read(targets[0].join("same_4.txt")), "4");
        }
    }
}

#[test]
fn copying_a_file_onto_itself_does_not_empty_it() {
    let (_tmp, source, targets) = setup();
    write(source.join("precious.txt"), "data");
    let req = request(
        std::slice::from_ref(&source),
        &[source.clone(), targets[0].clone()],
    );

    assert_eq!(run_quiet(&req), summary(1, 0, 1));
    assert_eq!(read(source.join("precious.txt")), "data");
    assert_eq!(read(targets[0].join("precious.txt")), "data");
}

#[test]
fn target_inside_source_does_not_copy_its_own_output() {
    for include_source_dir in [true, false] {
        let (_tmp, source, _) = setup();
        write(source.join("a.txt"), "a");
        let target = source.join("backup");
        let mut req = request(&[source], std::slice::from_ref(&target));
        req.include_source_dir = include_source_dir;

        for _ in 0..3 {
            assert_eq!(run_quiet(&req), summary(1, 0, 0));
        }
        let output = if include_source_dir {
            target.join("src")
        } else {
            target
        };
        assert_eq!(read(output.join("a.txt")), "a");
        assert!(!output.join("backup/src").exists());
        assert!(!output.join("backup/a.txt").exists());
    }
}

#[test]
fn blacklist_and_gitignore_are_respected() {
    let (_tmp, source, targets) = setup();
    fs::create_dir(source.join(".git")).unwrap();
    write(source.join(".gitignore"), "ignored.txt\n");
    write(source.join("ignored.txt"), "");
    write(source.join("keep.txt"), "");
    write(source.join("x.log"), "");
    write(source.join("sub/node_modules/deep/x.js"), "");
    // A path pattern hits the directory entry only, not what is inside it.
    write(source.join("docs/old/note.md"), "");
    let mut req = request(&[source], &targets[..1]);
    req.respect_gitignore = true;
    req.blacklist = ["*.log", "node_modules", "docs/old"]
        .map(String::from)
        .to_vec();

    assert_eq!(run_quiet(&req), summary(3, 0, 0));
    let target = &targets[0];
    assert!(target.join("keep.txt").exists());
    assert!(target.join(".gitignore").exists());
    assert!(target.join("docs/old/note.md").exists());
    assert!(!target.join("ignored.txt").exists());
    assert!(!target.join("x.log").exists());
    assert!(!target.join("sub/node_modules").exists());
}

#[test]
fn progress_is_rate_limited_monotonic_and_ends_complete() {
    let (_tmp, source, targets) = setup();
    for i in 0..2000 {
        write(source.join(i.to_string()), "x");
    }
    let seen = Mutex::new(Vec::new());
    let started = Instant::now();
    run(&request(&[source], &targets), &|event| {
        if let CopyEvent::Progress { copied, total, .. } = event {
            seen.lock().unwrap().push((copied, total));
        }
    })
    .unwrap();

    let limit = started.elapsed().as_millis() / PROGRESS_INTERVAL.as_millis() + 2;
    let seen = seen.into_inner().unwrap();
    assert!(seen.len() as u128 <= limit, "{} events", seen.len());
    assert!(seen.windows(2).all(|pair| pair[0].0 <= pair[1].0));
    assert_eq!(seen.last(), Some(&(6000, 6000)));
}

#[cfg(unix)]
#[test]
fn symlinked_files_are_copied_and_permissions_kept() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let (_tmp, source, targets) = setup();
    write(source.join("run.sh"), "#!/bin/sh");
    fs::set_permissions(source.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink(source.join("run.sh"), source.join("link.sh")).unwrap();
    symlink(source.join("missing"), source.join("dangling")).unwrap();

    assert_eq!(
        run_quiet(&request(&[source], &targets[..1])),
        summary(2, 0, 0)
    );
    let link = fs::symlink_metadata(targets[0].join("link.sh")).unwrap();
    assert!(link.is_file());
    assert_eq!(link.permissions().mode() & 0o777, 0o755);
}
