//! Work that arrives from a file manager.
//!
//! An integration runs `m4ssc0py --paste-into FOLDER` and looks at the exit code: 0 means the
//! app took the job, anything else means it did not and the file manager should paste as usual.
//!
//! The caller is a short-lived process. It saves the request in a private folder and starts the
//! app on it. That either becomes the app or, through the single-instance plugin, hands the
//! request to the app already running. The answer comes back as a file next to the request.
//! Files carry the paths because the plugin turns arguments into text, which breaks names that
//! are not UTF-8.

mod clipboard;
mod list;

use crate::queue::{any_path, any_paths, Collision, JobSpec, Operation, Queue};
use crate::scan;
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};

pub use clipboard::{forget_cut, read as read_clipboard};

/// The internal argument that hands a saved request to the app.
const REQUEST: &str = "--paste-request";
/// Long enough to start the app from a cold disk.
const ANSWER_WITHIN: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    #[serde(with = "any_paths")]
    pub sources: Vec<PathBuf>,
    #[serde(with = "any_path")]
    pub folder: PathBuf,
    pub operation: Operation,
}

const USAGE: &str =
    "Usage: m4ssc0py --paste-into FOLDER [--notify] [--stdin | --copy FILE... | --cut FILE...]

Without a file list, the files come from the clipboard. --stdin reads a list of file:// links,
with an optional first line saying copy or cut. --notify shows a message if the paste fails.
The exit code is 0 only if m4ssc0py took the job.";

#[derive(Debug, PartialEq)]
enum From {
    Clipboard,
    Stdin,
    List(Operation, Vec<PathBuf>),
}

#[derive(Debug, PartialEq)]
struct Args {
    folder: OsString,
    from: From,
    notify: bool,
}

/// Reads the arguments after the program name. `None` means this is a normal start.
fn parse_args(args: &[OsString]) -> Option<Result<Args, String>> {
    if !args.iter().any(|a| a == "--paste-into") {
        return None;
    }
    let mut folder = None;
    let mut from = From::Clipboard;
    let mut notify = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.to_str() {
            Some("--paste-into") => folder = rest.next().cloned(),
            Some("--notify") => notify = true,
            Some("--stdin") => from = From::Stdin,
            Some(mode @ ("--copy" | "--cut")) => {
                let operation = if mode == "--cut" {
                    Operation::Move
                } else {
                    Operation::Copy
                };
                // Everything after this is a file, whatever it looks like.
                let mut files: Vec<_> = rest.by_ref().map(PathBuf::from).collect();
                if files.first().is_some_and(|f| f.as_os_str() == "--") {
                    files.remove(0);
                }
                from = From::List(operation, files);
            }
            _ => return Some(Err(USAGE.into())),
        }
    }
    Some(match folder {
        Some(folder) => Ok(Args {
            folder,
            from,
            notify,
        }),
        None => Err(USAGE.into()),
    })
}

/// Handles `--paste-into`. Returns the exit code, or `None` for a normal start.
pub fn command_line() -> Option<i32> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let args = match parse_args(&args)? {
        Ok(args) => args,
        Err(usage) => {
            eprintln!("{usage}");
            return Some(2);
        }
    };
    Some(match paste(&args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            if args.notify {
                tell_user(&e);
            }
            1
        }
    })
}

fn paste(args: &Args) -> Result<(), String> {
    let folder = list::folder(&args.folder)?;
    match &args.from {
        From::List(operation, sources) => submit(&Request {
            sources: sources.clone(),
            folder,
            operation: *operation,
        }),
        From::Stdin => {
            let mut bytes = vec![];
            io::stdin()
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            let (operation, sources) = list::parse(&bytes)?;
            submit(&Request {
                sources,
                folder,
                operation,
            })
        }
        From::Clipboard => {
            let clip = read_clipboard()?;
            submit(&Request {
                sources: clip.sources.clone(),
                folder,
                operation: clip.operation,
            })?;
            forget_cut(&clip);
            Ok(())
        }
    }
}

/// Turns a request into a job, or says why the file manager should handle it instead.
fn check(req: &Request) -> Result<JobSpec, String> {
    let mut spec = JobSpec {
        sources: req.sources.clone(),
        targets: vec![req.folder.clone()],
        exclude: vec![],
        gitignore: false,
        keep_source_dir: true,
        collision: Collision::Ask,
        operation: req.operation,
        verify: false,
    };
    if !req.folder.is_dir() {
        return Err(format!("{} is not a folder.", req.folder.display()));
    }
    let real = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let folder = real(&req.folder);
    for source in &req.sources {
        let shown = source.display();
        let meta = fs::symlink_metadata(source).map_err(|e| format!("{shown}: {e}"))?;
        // File managers copy the link itself; the queue would copy what it points to.
        if meta.is_symlink() {
            return Err(format!("{shown} is a link, which m4ssc0py can't paste."));
        }
        if !meta.is_file() && !meta.is_dir() {
            return Err(format!("{shown} is not a regular file or folder."));
        }
        // File managers make a numbered duplicate here.
        if source.parent().is_some_and(|p| real(p) == folder) {
            return Err(format!("{shown} is already in this folder."));
        }
        if meta.is_dir() && folder.starts_with(real(source)) {
            return Err(format!("{shown} can't be pasted into itself."));
        }
    }
    scan::validate(&mut spec)?;
    // The file manager may be able to ask for an administrator's permission.
    if !can_write(&req.folder) {
        return Err(format!("You can't write to {}.", req.folder.display()));
    }
    Ok(spec)
}

#[cfg(unix)]
fn can_write(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn access(path: *const std::ffi::c_char, mode: std::ffi::c_int) -> std::ffi::c_int;
    }
    const W_OK_X_OK: std::ffi::c_int = 3;
    let Ok(path) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: the path is a valid C string for the length of the call.
    unsafe { access(path.as_ptr(), W_OK_X_OK) == 0 }
}

#[cfg(windows)]
fn can_write(folder: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const GENERIC_WRITE_AND_DELETE: u32 = 0x4001_0000;
    const DELETE_ON_CLOSE_AND_HIDDEN: u32 = 0x0400_0002;
    // Windows has no reliable way to ask, so try with a file that removes itself.
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(GENERIC_WRITE_AND_DELETE)
        .custom_flags(DELETE_ON_CLOSE_AND_HIDDEN)
        .open(folder.join(format!(".m4ssc0py-{}", unique())))
        .is_ok()
}

/// Folders with links or special files inside are left to the file manager. It copies a link as a
/// link, while the queue copies what links to files point to and skips the others, which would
/// break things like a Python environment. Stops at the first one.
fn only_plain(sources: &[PathBuf]) -> Result<(), String> {
    let mut folders: Vec<_> = sources.iter().filter(|s| s.is_dir()).cloned().collect();
    while let Some(folder) = folders.pop() {
        let unreadable = |e| format!("{}: {e}", folder.display());
        for entry in fs::read_dir(&folder).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            let kind = entry.file_type().map_err(unreadable)?;
            if kind.is_dir() {
                folders.push(entry.path());
            } else if !kind.is_file() {
                let shown = entry.path();
                let shown = shown.display();
                return Err(format!(
                    "{shown} is a link or a special file, which m4ssc0py can't paste."
                ));
            }
        }
    }
    Ok(())
}

fn unique() -> String {
    let now = UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
    format!("{}-{now}", std::process::id())
}

/// Hands a request to the app and waits for its answer.
pub fn submit(req: &Request) -> Result<(), String> {
    // Most refusals are found here, without opening the app for nothing.
    check(req)?;
    only_plain(&req.sources)?;
    let dir = handoff_dir().map_err(|e| format!("No private folder for the request: {e}"))?;
    let path = dir.join(format!("{}.json", unique()));
    hand_over(req, &path, ANSWER_WITHIN, |path| {
        outside(app_path())
            .arg(REQUEST)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    })
}

/// Saves the request, starts the app on it and waits. Exactly one side wins: the app by
/// renaming the request, or this process by deleting it when it has waited long enough.
fn hand_over(
    req: &Request,
    path: &Path,
    wait: Duration,
    start: impl FnOnce(&Path) -> io::Result<Child>,
) -> Result<(), String> {
    let save = || -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        file.write_all(&serde_json::to_vec(req)?)
    };
    let fail = |why: String| {
        let _ = fs::remove_file(path);
        Err(why)
    };
    if let Err(e) = save() {
        return fail(format!("The request was not saved: {e}"));
    }
    let mut child = match start(path) {
        Ok(child) => child,
        Err(e) => return fail(format!("m4ssc0py did not start: {e}")),
    };
    let reply = path.with_extension("reply");
    let started = Instant::now();
    let mut claimed_by = None;
    loop {
        if let Ok(answer) = fs::read_to_string(&reply) {
            let _ = fs::remove_file(&reply);
            let _ = fs::remove_file(path);
            return if answer.is_empty() {
                Ok(())
            } else {
                Err(answer)
            };
        }
        let crashed = matches!(child.try_wait(), Ok(Some(status)) if !status.success());
        if let Some(limit) = claimed_by {
            if Instant::now() > limit {
                // The app removes the claim once the job is in the queue, even if it could not
                // write its answer. A claim that is still there means it stopped halfway.
                return match fs::remove_file(path.with_extension("claimed")) {
                    Ok(()) => Err("m4ssc0py stopped before it added the job.".into()),
                    Err(_) => Ok(()),
                };
            }
        } else if crashed || started.elapsed() > wait {
            if fs::remove_file(path).is_ok() {
                return Err("m4ssc0py did not answer.".into());
            }
            // The app has just taken the request, so its answer is about to come.
            claimed_by = Some(Instant::now() + wait / 4);
        }
        thread::sleep(Duration::from_millis(15));
    }
}

/// The saved request in the arguments the app was started with, if any.
pub fn request_in(args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Option<PathBuf> {
    let mut args = args.into_iter().skip_while(|a| a.as_ref() != REQUEST);
    args.nth(1).map(|a| PathBuf::from(a.as_ref()))
}

/// Runs in the app: adds the job and answers. Returns the job, if one was added.
pub fn receive(queue: &Queue, path: &Path) -> Option<u64> {
    let answer = |text: &str| {
        let temp = path.with_extension("tmp");
        if fs::write(&temp, text).is_ok() {
            let _ = fs::rename(&temp, path.with_extension("reply"));
        }
    };
    let read = || -> Result<JobSpec, String> {
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        check(&serde_json::from_slice(&bytes).map_err(|e| e.to_string())?)
    };
    let spec = match read() {
        Ok(spec) => spec,
        Err(e) => {
            // If the request is gone the caller gave up and nobody reads an answer.
            if path.exists() {
                answer(&e);
            }
            return None;
        }
    };
    // From here the job is ours. If the caller already gave up, this fails and nothing is added.
    let claimed = path.with_extension("claimed");
    if fs::rename(path, &claimed).is_err() {
        return None;
    }
    let result = queue.add(spec);
    answer(result.as_ref().err().map_or("", String::as_str));
    if result.is_ok() || path.with_extension("reply").exists() {
        let _ = fs::remove_file(claimed);
    }
    result.ok()
}

/// A folder only this user can read.
fn handoff_dir() -> io::Result<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")))
    };
    let dir = base
        .ok_or_else(|| io::Error::other("no home folder"))?
        .join("m4ssc0py")
        .join("paste");
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&dir)?;
    Ok(dir)
}

/// Where this program is. Inside an AppImage the running file sits in a temporary mount, so
/// this is the AppImage itself.
pub fn app_path() -> PathBuf {
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| "m4ssc0py".into())
}

/// A command for a program outside the AppImage, which includes a new start of the AppImage
/// itself. Our own environment points at the libraries packed with us. The system's programs
/// may need newer ones, and then they don't even start.
pub fn outside(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    if let Some(appdir) = std::env::var_os("APPDIR").filter(|d| !d.is_empty()) {
        for (name, value) in without(Path::new(&appdir), std::env::vars_os()) {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
    }
    command
}

/// The variables that name something in `appdir`, with what is left of them without it.
fn without(
    appdir: &Path,
    vars: impl IntoIterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, Option<OsString>)> {
    vars.into_iter()
        .filter_map(|(name, value)| {
            let (ours, rest): (Vec<_>, Vec<_>) =
                std::env::split_paths(&value).partition(|p| p.starts_with(appdir));
            if ours.is_empty() {
                return None;
            }
            // An empty entry would mean the current folder.
            let rest: Vec<_> = rest
                .into_iter()
                .filter(|p| !p.as_os_str().is_empty())
                .collect();
            let rest = std::env::join_paths(rest).ok().filter(|r| !r.is_empty());
            Some((name, rest))
        })
        .collect()
}

#[cfg(windows)]
pub fn tell_user(text: &str) {
    use windows::{
        core::{w, HSTRING},
        Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING},
    };
    // SAFETY: both strings outlive the call.
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("m4ssc0py"), MB_ICONWARNING) };
}

#[cfg(not(windows))]
pub fn tell_user(text: &str) {
    let _ = outside("notify-send")
        .args(["-a", "m4ssc0py", "m4ssc0py did not paste", "--", text])
        .status();
}

#[cfg(test)]
mod tests;
