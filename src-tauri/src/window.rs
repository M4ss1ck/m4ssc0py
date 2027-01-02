//! The window has two views. The full one has every feature. The compact one only shows the
//! progress, and is what a paste opens.
use crate::queue::{Queue, Snapshot};
use serde::Serialize;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, UserAttentionType, WebviewWindow,
    WebviewWindowBuilder,
};

const FULL: (f64, f64) = (600.0, 360.0);
const COMPACT: (f64, f64) = (420.0, 150.0);
/// Room for the question about a file that already exists.
const COMPACT_ASKING: (f64, f64) = (420.0, 202.0);

fn size(compact: bool, asking: bool) -> (f64, f64) {
    match (compact, asking) {
        (false, _) => FULL,
        (true, false) => COMPACT,
        (true, true) => COMPACT_ASKING,
    }
}

/// Where a window has to start to be inside `start..start + room`, if it fits there.
fn inside(at: f64, length: f64, start: f64, room: f64) -> f64 {
    at.min(start + room - length).max(start)
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub compact: bool,
    /// A paste started the app, so the compact window closes by itself when the work is done.
    pub by_paste: bool,
    /// Jobs pasted since the app started.
    pub pasted: Vec<u64>,
}

#[derive(Default)]
pub struct Views {
    view: Mutex<View>,
    asking: AtomicBool,
}

impl Views {
    pub fn by_paste() -> Self {
        let view = View {
            compact: true,
            by_paste: true,
            pasted: vec![],
        };
        Views {
            view: Mutex::new(view),
            asking: AtomicBool::new(false),
        }
    }
    pub fn get(&self) -> View {
        self.view.lock().unwrap().clone()
    }
}

fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("main")
}

pub fn open(app: &AppHandle) -> tauri::Result<()> {
    let config = &app.config().app.windows[0];
    let compact = app.state::<Views>().get().compact;
    let (width, height) = size(compact, false);
    let mut window = WebviewWindowBuilder::from_config(app, config)?.inner_size(width, height);
    if fixed_by_limits(compact) {
        window = window
            .resizable(true)
            .min_inner_size(width, height)
            .max_inner_size(width, height);
    }
    window.build()?;
    Ok(())
}

pub fn show(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// GTK makes every window that can't be resized at least 200 pixels tall. The compact one is
/// less, so there its size is fixed by an equal minimum and maximum.
fn fixed_by_limits(compact: bool) -> bool {
    cfg!(target_os = "linux") && compact
}

/// Gives the window the size of what it shows.
fn fit(app: &AppHandle) {
    let handle = app.clone();
    // Reading the position waits for the main thread, which waits for the queue when closing.
    let _ = app.run_on_main_thread(move || {
        let Some(window) = main_window(&handle) else {
            return;
        };
        let views = handle.state::<Views>();
        let compact = views.get().compact;
        let (width, height) = size(compact, views.asking.load(Ordering::Relaxed));
        let size = LogicalSize::new(width, height);
        if cfg!(target_os = "linux") {
            // GTK ignores a new size while the window can't be resized, or outside the limits.
            let _ = window.set_resizable(true);
            let _ = window.set_min_size(Some(size));
            let _ = window.set_max_size(Some(size));
        }
        let _ = window.set_size(size);
        if cfg!(target_os = "linux") {
            let _ = window.set_resizable(fixed_by_limits(compact));
        }
        let _ = keep_on_screen(&window, width, height);
    });
}

/// A compact window in a corner would grow past the edge of the screen.
fn keep_on_screen(window: &WebviewWindow, width: f64, height: f64) -> tauri::Result<()> {
    let Some(monitor) = window.current_monitor()? else {
        return Ok(());
    };
    let scale = window.scale_factor()?;
    let at = window.outer_position()?.to_logical::<f64>(scale);
    // The old frame may be the only one known yet, but its borders don't change.
    let border = window.outer_size()?.to_logical::<f64>(scale).height
        - window.inner_size()?.to_logical::<f64>(scale).height;
    let area = monitor.work_area();
    let start = area.position.to_logical::<f64>(scale);
    let room = area.size.to_logical::<f64>(scale);
    let x = inside(at.x, width, start.x, room.width);
    let y = inside(at.y, height + border.max(0.0), start.y, room.height);
    if (x, y) != (at.x, at.y) {
        window.set_position(LogicalPosition::new(x, y))?;
    }
    Ok(())
}

fn change(app: &AppHandle, f: impl FnOnce(&mut View)) {
    let views = app.state::<Views>();
    let (before, after) = {
        let mut view = views.view.lock().unwrap();
        let before = view.compact;
        f(&mut view);
        (before, view.clone())
    };
    if before != after.compact {
        fit(app);
    }
    let _ = app.emit("view-changed", after);
}

pub fn set_compact(app: &AppHandle, compact: bool) {
    change(app, |view| view.compact = compact);
}

pub fn pasted(app: &AppHandle, job: u64) {
    change(app, |view| view.pasted.push(job));
}

/// The paste that started the app was refused, so there is no progress to show.
pub fn refused(app: &AppHandle) {
    change(app, |view| {
        if view.by_paste && view.pasted.is_empty() {
            view.compact = false;
        }
    });
}

/// A pasted job can stop on a question while the window is behind others.
pub fn follow(app: &AppHandle, queue: &Snapshot) {
    let views = app.state::<Views>();
    let asks = queue.prompt.is_some();
    if views.asking.swap(asks, Ordering::Relaxed) == asks {
        return;
    }
    if asks {
        if let Some(window) = main_window(app) {
            let _ = window.request_user_attention(Some(UserAttentionType::Critical));
        }
    }
    if views.get().compact {
        fit(app);
    }
}

/// Closing now would stop a copy the user is waiting for.
pub fn busy(app: &AppHandle) -> bool {
    let pasted = app.state::<Views>().get().pasted;
    app.try_state::<Queue>()
        .is_some_and(|queue| queue.unfinished(&pasted))
}

/// Pastes that went well leave nothing behind, as in a file manager. The queue of somebody who
/// never opens the full window would only grow.
pub fn forget_pastes(app: &AppHandle, queue: &Queue) {
    let view = app.state::<Views>().get();
    if view.compact && view.by_paste {
        queue.forget(&view.pasted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_compact_window_grows_for_a_question() {
        assert_eq!(size(false, true), size(false, false));
        assert!(size(true, true).1 > size(true, false).1);
    }

    #[test]
    fn a_window_that_grows_stays_on_the_screen() {
        assert_eq!(inside(100.0, 600.0, 0.0, 1920.0), 100.0);
        assert_eq!(inside(1500.0, 600.0, 0.0, 1920.0), 1320.0);
        assert_eq!(inside(3400.0, 600.0, 1920.0, 1920.0), 3240.0);
        // Too big for the screen: the title bar matters most.
        assert_eq!(inside(50.0, 600.0, 0.0, 500.0), 0.0);
    }
}
