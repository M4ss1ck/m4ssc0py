use super::*;
use crate::queue::JobStatus;
use tempfile::TempDir;

fn args(list: &[&str]) -> Option<Result<Args, String>> {
    parse_args(&list.iter().map(OsString::from).collect::<Vec<_>>())
}

#[test]
fn arguments() {
    assert_eq!(args(&[]), None);
    assert_eq!(args(&["--paste-request", "x"]), None);
    let parsed = args(&["--paste-into", "/a b", "--notify"])
        .unwrap()
        .unwrap();
    assert_eq!(parsed.folder, "/a b");
    assert_eq!((parsed.from, parsed.notify), (From::Clipboard, true));
    let parsed = args(&["--paste-into", "/a", "--cut", "--", "/x", "--notify"]);
    let files = vec!["/x".into(), "--notify".into()];
    assert_eq!(
        parsed.unwrap().unwrap().from,
        From::List(Operation::Move, files)
    );
    assert!(args(&["--paste-into"]).unwrap().is_err());
    assert!(args(&["--paste-into", "/a", "--wrong"]).unwrap().is_err());
}

#[test]
#[cfg(unix)]
fn file_lists() {
    use std::os::unix::ffi::OsStrExt;
    let (op, files) = list::parse(b"cut\nfile:///a%20b/c%0Ad\nfile://host/%FF").unwrap();
    assert_eq!(op, Operation::Move);
    assert_eq!(files[0], Path::new("/a b/c\nd"));
    assert_eq!(files[1].as_os_str().as_bytes(), b"/\xff");

    let (op, files) = list::parse(b"# note\r\nfile:///x\r\nfile:///100%\r\n").unwrap();
    assert_eq!(op, Operation::Copy);
    assert_eq!(files, [Path::new("/x"), Path::new("/100%")]);

    let old = b"x-special/nautilus-clipboard\ncopy\nfile:///x\n\0";
    assert_eq!(list::parse(old).unwrap().1, [Path::new("/x")]);

    for bad in [
        "",
        "copy",
        "hello",
        "copy\nsftp://host/x",
        "file:///x\nsmb://h/y",
        "file:///a%00b",
    ] {
        assert!(list::parse(bad.as_bytes()).is_err(), "{bad}");
    }
}

#[test]
#[cfg(windows)]
fn windows_paths() {
    let (_, files) = list::parse(b"file:///C:/a%20b/c").unwrap();
    assert_eq!(files, [Path::new("C:\\a b\\c")]);
    assert_eq!(list::folder("C:\"".as_ref()).unwrap(), Path::new("C:\\"));
}

#[test]
#[cfg(unix)]
fn folders() {
    let folder = |f: &str| list::folder(f.as_ref());
    assert_eq!(folder("/a%20b").unwrap(), Path::new("/a%20b"));
    assert_eq!(folder("file:///a%20b").unwrap(), Path::new("/a b"));
    assert!(folder("sftp://host/a").is_err());
    assert!(folder("trash:///").is_err());
}

struct Bench {
    dir: TempDir,
    queue: Queue,
}

fn bench() -> Bench {
    let b = Bench {
        dir: tempfile::tempdir().unwrap(),
        queue: Queue::start(None, |_| {}),
    };
    for folder in ["from/deep", "to"] {
        fs::create_dir_all(b.path(folder)).unwrap();
    }
    fs::write(b.path("from/a.txt"), "a").unwrap();
    b
}

impl Bench {
    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }
    fn request(&self, source: &str, folder: &str) -> Request {
        Request {
            sources: vec![self.path(source)],
            folder: self.path(folder),
            operation: Operation::Copy,
        }
    }
    /// Plays the caller and the app, which answers after `delay`.
    fn send(&self, req: &Request, wait: Duration, delay: Duration) -> Result<(), String> {
        let path = self.path("request.json");
        thread::scope(|scope| {
            hand_over(req, &path, wait, |path| {
                let path = path.to_path_buf();
                scope.spawn(move || {
                    thread::sleep(delay);
                    receive(&self.queue, &path)
                });
                idle()
            })
        })
    }
    fn jobs(&self) -> usize {
        self.queue.snapshot().jobs.len()
    }
}

/// Stands in for the app process, which the tests don't need.
fn idle() -> io::Result<Child> {
    Command::new(std::env::current_exe()?)
        .arg("--list")
        .stdout(Stdio::null())
        .spawn()
}

const SOON: Duration = Duration::ZERO;
const LONG: Duration = Duration::from_secs(10);

#[test]
fn an_accepted_paste_becomes_one_job() {
    let b = bench();
    assert_eq!(b.send(&b.request("from/a.txt", "to"), LONG, SOON), Ok(()));
    assert_eq!(b.jobs(), 1);
    let start = Instant::now();
    while b.queue.snapshot().jobs[0].status != JobStatus::Done {
        assert!(start.elapsed() < LONG);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(fs::read(b.path("to/a.txt")).unwrap(), b"a");
    assert_eq!(fs::read_dir(b.dir.path()).unwrap().count(), 2);
}

#[test]
fn a_late_app_does_not_paste_after_the_caller_gave_up() {
    let b = bench();
    let wait = Duration::from_millis(50);
    let result = b.send(&b.request("from/a.txt", "to"), wait, wait * 6);
    assert!(result.is_err());
    assert_eq!(b.jobs(), 0);
}

#[test]
fn an_app_that_dies_halfway_has_not_taken_the_paste() {
    let b = bench();
    let path = b.path("request.json");
    let claimed = path.with_extension("claimed");
    let claim = |then: &dyn Fn()| {
        hand_over(&b.request("from/a.txt", "to"), &path, SOON, |path| {
            fs::rename(path, &claimed)?;
            then();
            idle()
        })
    };
    assert!(claim(&|| ()).is_err());
    assert!(!claimed.exists());
    // The job was added, but there was no room on the disk for the answer.
    assert_eq!(claim(&|| fs::remove_file(&claimed).unwrap()), Ok(()));
}

#[test]
fn refusals_reach_the_caller() {
    let b = bench();
    for (source, folder) in [
        ("from/a.txt", "from"),
        ("from", "from/deep"),
        ("gone", "to"),
        ("from/a.txt", "nowhere"),
        ("from/a.txt", "from/a.txt"),
    ] {
        let result = b.send(&b.request(source, folder), LONG, SOON);
        assert!(result.is_err(), "{source} into {folder}");
    }
    assert_eq!(b.jobs(), 0);
    let missing = hand_over(
        &b.request("from/a.txt", "to"),
        &b.path("r.json"),
        LONG,
        |_| Err(io::Error::other("missing")),
    );
    assert!(missing.is_err());
    assert!(!b.path("r.json").exists());
}

#[test]
#[cfg(unix)]
fn links_and_read_only_folders_are_left_to_the_file_manager() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let b = bench();
    symlink(b.path("from/a.txt"), b.path("from/link")).unwrap();
    assert!(check(&b.request("from/link", "to")).is_err());
    // Also deep inside a folder, where the queue would copy or skip them.
    let sources = [b.path("from")];
    assert!(only_plain(&sources).is_err());
    assert!(submit(&b.request("from", "to"))
        .unwrap_err()
        .contains("link"));
    fs::remove_file(b.path("from/link")).unwrap();
    assert_eq!(only_plain(&sources), Ok(()));
    let req = b.request("from/a.txt", "to");
    assert!(check(&req).is_ok());
    fs::set_permissions(b.path("to"), fs::Permissions::from_mode(0o555)).unwrap();
    let is_root = fs::write(b.path("to/x"), "").is_ok();
    assert!(is_root || check(&req).is_err());
}

#[test]
#[cfg(target_os = "linux")]
fn names_that_are_not_utf8_survive() {
    use std::os::unix::ffi::OsStrExt;
    let b = bench();
    let name = OsStr::from_bytes(b"caf\xe9.txt");
    fs::write(b.path("from").join(name), "x").unwrap();
    let req = Request {
        sources: vec![b.path("from").join(name)],
        ..b.request("", "to")
    };
    assert_eq!(b.send(&req, LONG, SOON), Ok(()));
    assert_eq!(b.queue.snapshot().jobs[0].spec.sources, req.sources);
    // The interface gets readable text, never an array of bytes.
    let shown = serde_json::to_value(b.queue.snapshot()).unwrap();
    let shown = shown["jobs"][0]["spec"]["sources"][0].as_str().unwrap();
    assert!(shown.ends_with("caf\u{fffd}.txt"));
}

#[test]
fn finds_the_request_in_the_arguments() {
    assert_eq!(request_in(["app"]), None);
    assert_eq!(request_in(["app", "--paste-request"]), None);
    let found = request_in(["app", "--paste-request", "/r.json"]);
    assert_eq!(found, Some("/r.json".into()));
}

#[test]
#[cfg(unix)]
fn other_programs_get_no_paths_from_the_appimage() {
    // Seen on Ubuntu 26.04: with our older libsystemd in LD_LIBRARY_PATH, the system's `env`
    // stops, and the AppImage needs it to start.
    let vars = [
        (
            "LD_LIBRARY_PATH",
            "/tmp/.mount_a/usr/lib/:/tmp/.mount_a//usr/lib64:",
        ),
        ("PATH", "/tmp/.mount_a/usr/bin/:/usr/local/bin:/usr/bin"),
        ("XDG_DATA_DIRS", "/tmp/.mount_a/usr/share:/usr/share:"),
        ("APPDIR", "/tmp/.mount_a"),
        ("APPIMAGE", "/home/me/m4ssc0py.AppImage"),
        ("OTHER", "/tmp/.mount_abc/lib::/x"),
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
    ];
    let vars = vars.map(|(name, value)| (name.into(), value.into()));
    let expected = [
        ("LD_LIBRARY_PATH", None),
        ("PATH", Some("/usr/local/bin:/usr/bin")),
        ("XDG_DATA_DIRS", Some("/usr/share")),
        ("APPDIR", None),
    ];
    let expected = expected.map(|(name, value)| (name.into(), value.map(OsString::from)));
    assert_eq!(without(Path::new("/tmp/.mount_a"), vars), expected);
}
