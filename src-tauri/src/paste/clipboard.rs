//! Reads copied and cut files from the clipboard.

use crate::queue::Operation;
use std::path::PathBuf;

pub struct Clip {
    pub sources: Vec<PathBuf>,
    pub operation: Operation,
    /// Tells whether the clipboard has changed since it was read.
    stamp: Stamp,
}

use system::Stamp;
pub use system::{forget_cut, read};

#[cfg(target_os = "linux")]
mod system {
    use super::{super::list, Clip};
    use crate::queue::Operation;
    use gtk::gdk;
    use std::process::Command;

    pub type Stamp = Vec<u8>;

    const GNOME: &str = "x-special/gnome-copied-files";
    const MATE: &str = "x-special/mate-copied-files";
    const LINKS: &str = "text/uri-list";
    const KDE_CUT: &str = "application/x-kde-cutselection";

    fn get(kind: &str) -> Option<Vec<u8>> {
        let data = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD)
            .wait_for_contents(&gdk::Atom::intern(kind))
            .map(|d| d.data())
            .filter(|d| !d.is_empty());
        // On Wayland a program without a focused window sees an empty clipboard, except
        // through the protocol wl-paste uses. GNOME doesn't offer it.
        data.or_else(|| {
            std::env::var_os("WAYLAND_DISPLAY")?;
            let out = Command::new("wl-paste")
                .args(["--no-newline", "--type", kind])
                .output()
                .ok()?;
            (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
        })
    }

    fn raw() -> Option<(Vec<u8>, bool)> {
        get(GNOME)
            .or_else(|| get(MATE))
            .map(|data| (data, false))
            .or_else(|| {
                Some((
                    get(LINKS)?,
                    get(KDE_CUT).is_some_and(|d| d.starts_with(b"1")),
                ))
            })
    }

    pub fn read() -> Result<Clip, String> {
        gtk::init().map_err(|e| format!("The clipboard can't be read: {e}"))?;
        let (data, kde_cut) = raw().ok_or("There are no copied files on the clipboard.")?;
        let (operation, sources) = list::parse(&data)?;
        Ok(Clip {
            sources,
            operation: if kde_cut { Operation::Move } else { operation },
            stamp: data,
        })
    }

    /// After a cut is pasted it must not be pasted again. Does nothing if the user has copied
    /// something else meanwhile.
    pub fn forget_cut(clip: &Clip) {
        if clip.operation != Operation::Move || raw().is_none_or(|(now, _)| now != clip.stamp) {
            return;
        }
        // Only the owner can empty the clipboard, so take it first.
        let clipboard = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
        clipboard.set_text("");
        clipboard.clear();
        gdk::Display::default().inspect(|d| d.sync());
    }
}

#[cfg(windows)]
mod system {
    use super::Clip;
    use crate::queue::Operation;
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, thread, time::Duration};
    use windows::{
        core::w,
        Win32::{
            Foundation::HGLOBAL,
            System::{
                DataExchange::{
                    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
                    OpenClipboard, RegisterClipboardFormatW,
                },
                Memory::{GlobalLock, GlobalSize, GlobalUnlock},
                Ole::CF_HDROP,
            },
            UI::Shell::{DragQueryFileW, HDROP},
        },
    };

    pub type Stamp = u32;

    struct Opened;
    impl Opened {
        fn new() -> Result<Opened, String> {
            // Another program may be holding it for a moment.
            for _ in 0..20 {
                // SAFETY: paired with CloseClipboard in drop.
                if unsafe { OpenClipboard(None) }.is_ok() {
                    return Ok(Opened);
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err("Another program is using the clipboard.".into())
        }
    }
    impl Drop for Opened {
        fn drop(&mut self) {
            // SAFETY: the clipboard is open for as long as this value exists.
            let _ = unsafe { CloseClipboard() };
        }
    }

    pub fn read() -> Result<Clip, String> {
        let _open = Opened::new()?;
        // SAFETY: the handles belong to the clipboard, which stays open until the end, and
        // every buffer is as long as the size passed with it.
        unsafe {
            let drop = GetClipboardData(CF_HDROP.0 as u32)
                .map_err(|_| "There are no copied files on the clipboard.")?;
            let drop = HDROP(drop.0);
            let sources = (0..DragQueryFileW(drop, u32::MAX, None))
                .map(|i| {
                    let mut name = vec![0; DragQueryFileW(drop, i, None) as usize + 1];
                    let len = DragQueryFileW(drop, i, Some(&mut name)) as usize;
                    OsString::from_wide(&name[..len]).into()
                })
                .collect();
            Ok(Clip {
                sources,
                operation: if is_cut() {
                    Operation::Move
                } else {
                    Operation::Copy
                },
                stamp: GetClipboardSequenceNumber(),
            })
        }
    }

    /// The clipboard must be open.
    unsafe fn is_cut() -> bool {
        const COPY: u32 = 1;
        const MOVE: u32 = 2;
        let format = RegisterClipboardFormatW(w!("Preferred DropEffect"));
        let Ok(handle) = GetClipboardData(format) else {
            return false;
        };
        let memory = HGLOBAL(handle.0);
        let data = GlobalLock(memory) as *const u32;
        if data.is_null() {
            return false;
        }
        let effect = (GlobalSize(memory) >= 4).then(|| data.read_unaligned());
        let _ = GlobalUnlock(memory);
        // A program that allows both has not cut the files.
        effect.is_some_and(|e| e & (COPY | MOVE) == MOVE)
    }

    /// After a cut is pasted it must not be pasted again. Does nothing if the user has copied
    /// something else meanwhile.
    pub fn forget_cut(clip: &Clip) {
        if clip.operation != Operation::Move {
            return;
        }
        let Ok(_open) = Opened::new() else { return };
        // SAFETY: the clipboard is open, so it can't change between the two calls.
        unsafe {
            if GetClipboardSequenceNumber() == clip.stamp {
                let _ = EmptyClipboard();
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod system {
    use super::Clip;
    pub type Stamp = ();
    pub fn read() -> Result<Clip, String> {
        Err("Reading copied files is not supported on this system.".into())
    }
    pub fn forget_cut(clip: &Clip) {
        let () = clip.stamp;
    }
}
