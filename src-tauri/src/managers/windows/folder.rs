//! Finds which folder a file list on screen is showing.

use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
use windows::{
    core::{Interface, GUID, PWSTR},
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::{
            Com::{CoCreateInstance, CoTaskMemFree, IServiceProvider, CLSCTX_ALL},
            Variant::VARIANT,
        },
        UI::{
            Shell::{
                FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
                FOLDERID_Pictures, FOLDERID_Videos, IFolderView, IPersistFolder2, IShellBrowser,
                IShellItem, IShellWindows, SHGetKnownFolderItem, SHGetKnownFolderPath,
                SHGetNameFromIDList, SID_STopLevelBrowser, ShellWindows, KF_FLAG_DEFAULT,
                SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY,
            },
            WindowsAndMessaging::{
                FindWindowExW, GetAncestor, GetClassNameW, SendMessageTimeoutW, GA_PARENT,
                SMTO_ABORTIFHUNG, WM_GETTEXT,
            },
        },
    },
};

pub fn class(window: HWND) -> String {
    let mut name = [0; 64];
    // SAFETY: the slice carries its own length.
    let len = unsafe { GetClassNameW(window, &mut name) };
    String::from_utf16_lossy(&name[..len as usize])
}

/// The kinds of window that have a file list.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Explorer,
    Desktop,
    Dialog,
}

impl Kind {
    pub fn of(top_class: &str) -> Option<Kind> {
        match top_class {
            "CabinetWClass" | "ExploreWClass" => Some(Kind::Explorer),
            "Progman" | "WorkerW" => Some(Kind::Desktop),
            "#32770" => Some(Kind::Dialog),
            _ => None,
        }
    }
}

/// The file list that contains this control. `None` for the address bar, the search box, the
/// folder tree and a name being edited.
pub fn file_list(focus: HWND) -> Option<HWND> {
    if matches!(
        class(focus).as_str(),
        "Edit" | "RichEdit20W" | "RICHEDIT50W"
    ) {
        return None;
    }
    let mut window = focus;
    for _ in 0..12 {
        if window.is_invalid() {
            return None;
        }
        if class(window) == "SHELLDLL_DefView" {
            return Some(window);
        }
        // SAFETY: takes any handle and returns null for a bad one.
        window = unsafe { GetAncestor(window, GA_PARENT) };
    }
    None
}

/// The folder that `list` shows. COM must be started on this thread.
pub fn shown_in(kind: Kind, top: HWND, list: HWND) -> Option<PathBuf> {
    match kind {
        Kind::Desktop => known_path(&FOLDERID_Desktop),
        Kind::Explorer => explorer(list).ok().flatten(),
        Kind::Dialog => match address(&breadcrumb(top)?)? {
            Address::Path(path) => Some(path),
            Address::Name(name) => named(&name),
        },
    }
}

/// Every tab is a separate entry in the list of shell windows, all with the handle of the same
/// top window. The handle of the file list tells them apart.
fn explorer(list: HWND) -> windows::core::Result<Option<PathBuf>> {
    // SAFETY: COM calls through checked interfaces. The item list is freed once.
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
        for i in 0..windows.Count()? {
            let view = || {
                let window = windows.Item(&VARIANT::from(i))?;
                let services: IServiceProvider = window.cast()?;
                let browser: IShellBrowser = services.QueryService(&SID_STopLevelBrowser)?;
                browser.QueryActiveShellView()
            };
            // Windows come and go while this runs.
            let Ok(view) = view() else { continue };
            if view.GetWindow() != Ok(list) {
                continue;
            }
            let folder: IPersistFolder2 = view.cast::<IFolderView>()?.GetFolder()?;
            let id = folder.GetCurFolder()?;
            let name = SHGetNameFromIDList(id, SIGDN_FILESYSPATH);
            CoTaskMemFree(Some(id.cast()));
            return Ok(Some(take(name?)));
        }
    }
    Ok(None)
}

/// Copies a string that the system allocated, and frees it.
unsafe fn take(text: PWSTR) -> PathBuf {
    let path = OsString::from_wide(text.as_wide()).into();
    CoTaskMemFree(Some(text.0.cast()));
    path
}

fn known_path(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the result is ours to free, which `take` does.
    unsafe { Some(take(SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?)) }
}

/// Dialogs belong to other programs and have no interface to ask, but their address bar holds
/// text such as "Address: C:\Users".
fn breadcrumb(dialog: HWND) -> Option<String> {
    let mut stack = vec![dialog];
    let mut seen = 0;
    while let Some(window) = stack.pop() {
        seen += 1;
        if seen > 500 {
            break;
        }
        let mut child = HWND::default();
        // SAFETY: walks handles, and the text buffer is as long as the size passed.
        unsafe {
            while let Ok(next) = FindWindowExW(Some(window), Some(child), None, None) {
                child = next;
                if class(window) == "Breadcrumb Parent" && class(child) == "ToolbarWindow32" {
                    let mut text = vec![0u16; 4096];
                    let mut len = 0;
                    SendMessageTimeoutW(
                        child,
                        WM_GETTEXT,
                        WPARAM(text.len()),
                        LPARAM(text.as_mut_ptr() as isize),
                        SMTO_ABORTIFHUNG,
                        500,
                        Some(&mut len),
                    );
                    return Some(String::from_utf16_lossy(&text[..len.min(text.len())]));
                }
                stack.push(child);
            }
        }
    }
    None
}

#[derive(Debug, PartialEq)]
enum Address {
    Path(PathBuf),
    /// Folders such as Downloads show only their name.
    Name(String),
}

/// Splits off the word for "Address", which is in the user's language.
fn address(text: &str) -> Option<Address> {
    let rest = text.split_once(": ").map_or(text, |(_, rest)| rest).trim();
    let bytes = rest.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == b":\\";
    if drive || rest.starts_with(r"\\") {
        Some(Address::Path(rest.into()))
    } else if rest.is_empty() || rest.contains('\\') {
        None
    } else {
        Some(Address::Name(rest.into()))
    }
}

/// Finds one of the user's own folders by the name Windows shows for it.
fn named(name: &str) -> Option<PathBuf> {
    let folders = [
        FOLDERID_Desktop,
        FOLDERID_Documents,
        FOLDERID_Downloads,
        FOLDERID_Music,
        FOLDERID_Pictures,
        FOLDERID_Videos,
    ];
    folders.iter().find_map(|id| {
        // SAFETY: the string is ours to free, which `take` does.
        let shown = unsafe {
            let item: IShellItem = SHGetKnownFolderItem(id, KF_FLAG_DEFAULT, None).ok()?;
            take(item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?)
        };
        (shown.to_str() == Some(name)).then(|| known_path(id))?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_in_any_language() {
        let path = |p: &str| Some(Address::Path(p.into()));
        let name = |n: &str| Some(Address::Name(n.into()));
        assert_eq!(address(r"Address: C:\a: b"), path(r"C:\a: b"));
        assert_eq!(address(r"Adresse : D:\"), path(r"D:\"));
        assert_eq!(address(r"Dirección: \\nas\x"), path(r"\\nas\x"));
        assert_eq!(address("Address: Downloads"), name("Downloads"));
        assert_eq!(address("Address: "), None);
        assert_eq!(address(r"Address: This PC\Phone"), None);
    }

    #[test]
    fn only_known_windows_count() {
        assert_eq!(Kind::of("CabinetWClass"), Some(Kind::Explorer));
        assert_eq!(Kind::of("WorkerW"), Some(Kind::Desktop));
        assert_eq!(Kind::of("#32770"), Some(Kind::Dialog));
        assert_eq!(Kind::of("Notepad"), None);
        assert_eq!(file_list(HWND::default()), None);
    }
}
