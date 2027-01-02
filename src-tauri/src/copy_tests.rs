use super::*;
use tempfile::TempDir;

/// Records the work reported, and gives up at the first report when `stop` is set.
#[derive(Default)]
struct Recorder {
    steps: Vec<u64>,
    stop: bool,
}
impl Control for Recorder {
    fn limited_step(&self) -> Option<usize> {
        None
    }
    fn claim(&mut self, _: &Path) -> bool {
        true
    }
    fn advance(&mut self, _: Phase, bytes: u64) -> Result<(), Stop> {
        self.steps.push(bytes);
        if self.stop {
            Err(Stop::Skip)
        } else {
            Ok(())
        }
    }
    fn start_phase(&mut self, _: Phase) -> Result<(), Stop> {
        Ok(())
    }
    fn ask(&mut self, _: &Metadata, _: &Metadata) -> Result<Collision, Stop> {
        Ok(Collision::Overwrite)
    }
}

const PART: &str = ".test.part";

fn copy(dir: &TempDir, operation: Operation, verify: bool, ctl: &mut Recorder) -> Outcome {
    let (src, dest) = (dir.path().join("src"), dir.path().join("out/dest"));
    let request = Request {
        src: &src,
        dest: &dest,
        part_name: PART.into(),
        collision: Collision::Overwrite,
        operation,
        verify,
    };
    run(&request, ctl)
}

fn put(dir: &TempDir, name: &str, data: &[u8], readonly: bool) -> PathBuf {
    let path = dir.path().join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, data).unwrap();
    set_readonly(&path, readonly);
    path
}

fn set_readonly(path: &Path, on: bool) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(on);
    fs::set_permissions(path, permissions).unwrap();
}

fn is_readonly(path: &Path) -> bool {
    fs::metadata(path).unwrap().permissions().readonly()
}

fn assert_copied(outcome: Outcome) {
    match outcome {
        Outcome::Copied(_) => {}
        Outcome::Failed(why) => panic!("failed: {why}"),
        _ => panic!("not copied"),
    }
}

// Pausing and skipping act between reports, so one report at the end means neither works.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn a_large_file_reports_while_it_copies_and_can_be_stopped_midway() {
    let dir = tempfile::tempdir().unwrap();
    let data: Vec<u8> = (0..40_000_000u32).map(|i| (i / 7) as u8).collect();
    put(&dir, "src", &data, false);

    let mut ctl = Recorder::default();
    assert_copied(copy(&dir, Operation::Copy, false, &mut ctl));
    assert!(ctl.steps.len() > 1, "only reported at the end");
    assert_eq!(ctl.steps.iter().sum::<u64>(), data.len() as u64);
    assert!(fs::read(dir.path().join("out/dest")).unwrap() == data);

    put(&dir, "out/dest", b"before", false);
    let mut ctl = Recorder {
        stop: true,
        ..Recorder::default()
    };
    let outcome = copy(&dir, Operation::Copy, false, &mut ctl);
    assert!(matches!(outcome, Outcome::Skipped(_)));
    assert!(ctl.steps.len() == 1 && ctl.steps[0] < data.len() as u64);
    assert_eq!(fs::read(dir.path().join("out/dest")).unwrap(), b"before");
    assert!(!dir.path().join("out").join(PART).exists());
}

// Git marks everything in .git/objects read-only.
#[test]
fn a_read_only_file_is_copied_again_over_its_read_only_copy() {
    for verify in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        put(&dir, "src", b"new", true);
        let dest = put(&dir, "out/dest", b"old", true);
        assert_copied(copy(
            &dir,
            Operation::Copy,
            verify,
            &mut Recorder::default(),
        ));
        assert_eq!(fs::read(&dest).unwrap(), b"new");
        assert!(is_readonly(&dest));
    }
}

#[test]
fn a_read_only_file_moves_over_a_read_only_one() {
    let dir = tempfile::tempdir().unwrap();
    let src = put(&dir, "src", b"new", true);
    let dest = put(&dir, "out/dest", b"old", true);
    assert_copied(copy(&dir, Operation::Move, false, &mut Recorder::default()));
    assert_eq!(fs::read(&dest).unwrap(), b"new");
    assert!(is_readonly(&dest) && !src.exists());
}

#[test]
fn a_closed_read_only_file_can_be_flushed_and_keeps_its_mark_and_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = put(&dir, "f", b"data", true);
    let before = fs::metadata(&path).unwrap().modified().unwrap();
    flush(&path).unwrap();
    assert!(is_readonly(&path));
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
}

#[test]
fn paths_longer_than_the_old_windows_limit_are_copied() {
    let dir = tempfile::tempdir().unwrap();
    let deep = "node_modules/some-package-name/".repeat(12);
    let src = put(&dir, &format!("{deep}src"), b"data", false);
    let dest = dir.path().join(format!("out/{deep}dest"));
    let request = Request {
        src: &src,
        dest: &dest,
        part_name: PART.into(),
        collision: Collision::Overwrite,
        operation: Operation::Copy,
        verify: false,
    };
    assert_copied(run(&request, &mut Recorder::default()));
    assert_eq!(fs::read(&dest).unwrap(), b"data");
}

// Wine never reports progress, so this plays the part of Windows.
#[cfg(windows)]
#[test]
fn windows_progress_counts_contents_once_and_a_skip_cancels_the_copy() {
    let call = |progress: &mut Progress, copied: i64, stream: u32| unsafe {
        let data = progress as *mut Progress as *const _;
        let none = windows::Win32::Foundation::HANDLE::default();
        let reason = win::LPPROGRESS_ROUTINE_CALLBACK_REASON(0);
        report(100, copied, 100, copied, stream, reason, none, none, data)
    };
    let mut ctl = Recorder::default();
    let mut progress = Progress {
        ctl: &mut ctl,
        reported: 0,
        stop: None,
    };
    // Starts at zero, grows, then goes on with a second stream.
    for (copied, stream) in [(0, 1), (60, 1), (100, 1), (40, 2)] {
        assert!(call(&mut progress, copied, stream) == win::PROGRESS_CONTINUE);
    }
    assert_eq!(ctl.steps, [60, 40]);

    ctl.stop = true;
    let mut progress = Progress {
        ctl: &mut ctl,
        reported: 0,
        stop: None,
    };
    assert!(call(&mut progress, 60, 1) == win::PROGRESS_CANCEL);
    assert!(matches!(progress.stop, Some(Stop::Skip)));
}
