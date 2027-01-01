mod copy;
pub mod queue;
mod scan;

use queue::{
    Collision, FileAction, FilePage, FileStatus, JobAction, JobSpec, Queue, Selection, Snapshot,
};
use tauri::{Emitter, Manager, RunEvent, State};

type Reply<T = ()> = Result<T, String>;

// Commands are async so a long list or a slow disk never blocks the window.

#[tauri::command(async)]
fn queue_state(queue: State<Queue>) -> Snapshot {
    queue.snapshot()
}

#[tauri::command(async)]
fn add_job(queue: State<Queue>, spec: JobSpec) -> Reply<u64> {
    queue.add(spec)
}

#[tauri::command(async)]
fn set_paused(queue: State<Queue>, paused: bool) -> Reply {
    queue.set_paused(paused)
}

#[tauri::command(async)]
fn set_speed_limit(queue: State<Queue>, bytes_per_second: u64) -> Reply {
    queue.set_speed_limit(bytes_per_second)
}

#[tauri::command(async)]
fn move_job(queue: State<Queue>, id: u64, to: usize) -> Reply {
    queue.move_job(id, to)
}

#[tauri::command(async)]
fn clear_finished(queue: State<Queue>) -> Reply {
    queue.clear_finished()
}

#[tauri::command(async)]
fn job_action(queue: State<Queue>, id: u64, action: JobAction) -> Reply {
    queue.job_action(id, action)
}

#[tauri::command(async)]
fn skip_current(queue: State<Queue>, id: u64, file: usize) -> Reply {
    queue.skip_current(id, file)
}

#[tauri::command(async)]
fn file_action(queue: State<Queue>, id: u64, action: FileAction, selection: Selection) -> Reply {
    queue.file_action(id, action, selection)
}

#[tauri::command(async)]
fn list_files(
    queue: State<Queue>,
    id: u64,
    filter: Option<FileStatus>,
    search: String,
    offset: usize,
    limit: usize,
) -> Reply<FilePage> {
    queue.files(id, filter, &search, offset, limit)
}

#[tauri::command(async)]
fn answer_conflict(
    queue: State<Queue>,
    id: u64,
    file: usize,
    choice: Collision,
    for_all: bool,
) -> Reply {
    queue.answer(id, file, choice, for_all)
}

#[tauri::command(async)]
fn save_report(queue: State<Queue>, id: u64, path: String) -> Reply {
    std::fs::write(path, queue.report(id)?).map_err(|e| format!("The report was not saved: {e}"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // Two copies of the app would fight over one saved queue.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let store = app.path().app_data_dir()?.join("queue.json");
            let handle = app.handle().clone();
            app.manage(Queue::start(Some(store), move |view| {
                let _ = handle.emit("queue-changed", view);
            }));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            queue_state,
            add_job,
            set_paused,
            set_speed_limit,
            move_job,
            clear_finished,
            job_action,
            skip_current,
            file_action,
            list_files,
            answer_conflict,
            save_report
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                app.state::<Queue>().shutdown();
            }
        });
}
