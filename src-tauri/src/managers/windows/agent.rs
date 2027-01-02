//! The background process that catches Ctrl+V.
//!
//! A low-level keyboard hook sees every key before its program does. It only looks closer at
//! Ctrl+V, and keeps the key only if a file list has the keyboard and there are files on the
//! clipboard. Windows drops hooks that are slow, so the hook decides with cheap calls and a
//! second thread does the work. If the app refuses, that thread presses the key again.

use super::{
    folder::{class, file_list, shown_in, Kind},
    AGENT_MUTEX, STOP_EVENT,
};
use crate::paste;
use std::{
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc, OnceLock,
    },
    thread,
};
use windows::Win32::{
    Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM},
    System::{
        Com::{CoInitializeEx, COINIT_APARTMENTTHREADED},
        DataExchange::IsClipboardFormatAvailable,
        Ole::CF_HDROP,
        Threading::{
            CreateEventW, CreateMutexW, GetCurrentThreadId, OpenEventW, OpenMutexW, SetEvent,
            WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE, SYNCHRONIZATION_SYNCHRONIZE,
        },
    },
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
            KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN,
            VK_SHIFT, VK_V,
        },
        WindowsAndMessaging::{
            CallNextHookEx, GetForegroundWindow, GetGUIThreadInfo, GetMessageW,
            GetWindowThreadProcessId, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
            GUITHREADINFO, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_UP, MSG, WH_KEYBOARD_LL, WM_KEYDOWN,
            WM_QUIT,
        },
    },
};

/// Marks the keys this process sends, so the hook lets them through.
const OURS: usize = 0x6d34_7373;

/// The file list that had the keyboard when Ctrl+V was pressed.
#[derive(Clone, Copy, PartialEq)]
struct Place {
    kind: Kind,
    top: HWND,
    list: HWND,
}
// SAFETY: window handles are plain numbers that any thread may use.
unsafe impl Send for Place {}

static PASTES: OnceLock<mpsc::Sender<Place>> = OnceLock::new();
/// When the last key-down of V came, in the clock of the hook. 0 after the key is released.
static V_DOWN: AtomicU32 = AtomicU32::new(0);
/// Whether the press that V_DOWN is about was kept from its program.
static KEPT: AtomicBool = AtomicBool::new(false);
/// A held key repeats sooner than this, even with the slowest settings. A press after a longer
/// gap is a new one whose release was not seen, for example because the screen got locked.
const REPEATS_WITHIN: u32 = 1200;

fn focused_list() -> Option<Place> {
    // SAFETY: the structure says its own size, and bad handles only make the calls fail.
    let (top, focus) = unsafe {
        let top = GetForegroundWindow();
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        GetGUIThreadInfo(GetWindowThreadProcessId(top, None), &mut info).ok()?;
        (top, info.hwndFocus)
    };
    Some(Place {
        kind: Kind::of(&class(top))?,
        top,
        list: file_list(focus)?,
    })
}

fn is_down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: no pointers involved.
    unsafe { GetAsyncKeyState(key.0.into()) < 0 }
}

/// Whether to keep this key from the program it was meant for.
fn take(message: u32, key: &KBDLLHOOKSTRUCT) -> bool {
    if key.vkCode != u32::from(VK_V.0) || key.dwExtraInfo == OURS {
        return false;
    }
    if key.flags.contains(LLKHF_UP) {
        V_DOWN.store(0, Ordering::Relaxed);
        return false;
    }
    let last = V_DOWN.swap(key.time.max(1), Ordering::Relaxed);
    if last != 0 && key.time.wrapping_sub(last) < REPEATS_WITHIN {
        // The key is being held down. One press is one paste.
        return KEPT.load(Ordering::Relaxed);
    }
    let keep = message == WM_KEYDOWN && start_paste();
    KEPT.store(keep, Ordering::Relaxed);
    keep
}

/// Hands a new Ctrl+V to the other thread, if it is a paste of files into a folder. Pastes are
/// done one after another, so a second one waits for the answer to the first.
fn start_paste() -> bool {
    if !is_down(VK_CONTROL)
        || [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
            .into_iter()
            .any(is_down)
    {
        return false;
    }
    let Some(place) = focused_list() else {
        return false;
    };
    // SAFETY: no pointers involved.
    if unsafe { IsClipboardFormatAvailable(CF_HDROP.0.into()) }.is_err() {
        return false;
    }
    PASTES.get().is_some_and(|p| p.send(place).is_ok())
}

unsafe extern "system" fn on_key(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && take(message.0 as u32, &*(data.0 as *const KBDLLHOOKSTRUCT)) {
        return LRESULT(1);
    }
    CallNextHookEx(None, code, message, data)
}

fn handle(place: Place) {
    let result = (|| {
        let folder =
            shown_in(place.kind, place.top, place.list).ok_or("This folder is not on a disk.")?;
        let clip = paste::read_clipboard()?;
        paste::submit(&paste::Request {
            sources: clip.sources.clone(),
            folder,
            operation: clip.operation,
        })?;
        paste::forget_cut(&clip);
        Ok::<_, String>(())
    })();
    if let Err(why) = result {
        if focused_list() == Some(place) {
            press_again();
        } else {
            // A normal paste would now land somewhere else.
            thread::spawn(move || {
                paste::tell_user(&format!("Nothing was pasted. Press Ctrl+V again.\n\n{why}"))
            });
        }
    }
}

fn press_again() {
    let key = |key: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: flags,
                dwExtraInfo: OURS,
                ..Default::default()
            },
        },
    };
    let down = KEYBD_EVENT_FLAGS(0);
    let mut keys = vec![key(VK_V, down), key(VK_V, KEYEVENTF_KEYUP)];
    // Releasing a Ctrl the user still holds would break their next shortcut.
    if !is_down(VK_CONTROL) {
        keys.insert(0, key(VK_CONTROL, down));
        keys.push(key(VK_CONTROL, KEYEVENTF_KEYUP));
    }
    // SAFETY: the size is that of one element.
    unsafe { SendInput(&keys, size_of::<INPUT>() as i32) };
}

/// Runs until `stop` is called or the user logs out. Returns the exit code.
pub fn run() -> i32 {
    // SAFETY: handles stay open until the process ends, and the hook is removed before that.
    unsafe {
        let Ok(_only_one) = CreateMutexW(None, true, AGENT_MUTEX) else {
            return 1;
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return 0;
        }
        let Ok(stop) = CreateEventW(None, true, false, STOP_EVENT) else {
            return 1;
        };
        let (send, pastes) = mpsc::channel();
        let _ = PASTES.set(send);
        thread::spawn(move || {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            pastes.into_iter().for_each(handle);
        });
        let main = GetCurrentThreadId();
        let stop = stop.0 as isize;
        thread::spawn(move || {
            WaitForSingleObject(windows::Win32::Foundation::HANDLE(stop as _), INFINITE);
            let _ = PostThreadMessageW(main, WM_QUIT, WPARAM(0), LPARAM(0));
        });
        let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), None, 0) else {
            return 1;
        };
        // The hook is called from inside this loop.
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {}
        let _ = UnhookWindowsHookEx(hook);
    }
    0
}

fn is_running() -> bool {
    // SAFETY: the handle is closed right away.
    unsafe {
        OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, AGENT_MUTEX)
            .is_ok_and(|mutex| CloseHandle(mutex).is_ok())
    }
}

pub fn start() -> Result<(), String> {
    if is_running() {
        return Ok(());
    }
    Command::new(paste::app_path())
        .arg("--paste-agent")
        .spawn()
        .map(drop)
        .map_err(|e| format!("The helper did not start: {e}"))
}

/// Asks the helper to end and waits a moment for it, so an installer can replace the program.
pub fn stop() {
    // SAFETY: the handle is closed once.
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, STOP_EVENT) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
    for _ in 0..50 {
        if !is_running() {
            return;
        }
        thread::sleep(std::time::Duration::from_millis(20));
    }
}
