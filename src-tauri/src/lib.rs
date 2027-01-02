mod copy;
mod managers;
mod paste;
pub mod queue;
mod scan;

use queue::{
    Collision, FileAction, FilePage, FileStatus, JobAction, JobSpec, Queue, Selection, Snapshot,
};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, UserAttentionType};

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
fn dismiss_notice(queue: State<Queue>) -> Reply {
    queue.dismiss_notice()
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

#[tauri::command(async)]
fn file_managers() -> Vec<managers::Manager> {
    managers::list()
}

#[tauri::command(async)]
fn set_file_manager(id: String, feature: managers::Feature, on: bool) -> Reply {
    managers::set(&id, feature, on)
}

fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Takes a paste from a file manager and answers it, away from the interface thread.
fn take_paste(app: &AppHandle, request: PathBuf) {
    let app = app.clone();
    thread::spawn(move || {
        // A request can arrive while the app is still starting.
        while app.try_state::<Queue>().is_none() {
            thread::sleep(Duration::from_millis(20));
        }
        let queue = app.state::<Queue>();
        if paste::receive(&queue, &request) {
            let _ = app.emit("job-pasted", ());
            // Don't steal the focus from the file manager, unless nothing would happen without it.
            if queue.snapshot().paused {
                show_window(&app);
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if let Some(code) = paste::command_line() {
        std::process::exit(code);
    }
    #[cfg(windows)]
    match std::env::args_os().nth(1).as_ref().and_then(|a| a.to_str()) {
        Some("--paste-agent") => std::process::exit(managers::run_agent()),
        Some("--stop-paste-agent") => {
            managers::stop_agent();
            std::process::exit(0);
        }
        _ => {}
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--remove-integrations")
    {
        let result = managers::remove_all();
        if let Err(e) = &result {
            eprintln!("{e}");
        }
        std::process::exit(result.is_err() as i32);
    }
    tauri::Builder::default()
        // Two copies of the app would fight over one saved queue.
        .plugin(tauri_plugin_single_instance::init(
            |app, args, _| match paste::request_in(args) {
                Some(request) => take_paste(app, request),
                None => show_window(app),
            },
        ))
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let store = app.path().app_data_dir()?.join("queue.json");
            let handle = app.handle().clone();
            let asking = AtomicBool::new(false);
            app.manage(Queue::start(Some(store), move |view| {
                // A pasted job can stop on a question while the window is behind others.
                let asks = view.prompt.is_some();
                if asks && !asking.load(Ordering::Relaxed) {
                    if let Some(window) = handle.get_webview_window("main") {
                        let _ = window.request_user_attention(Some(UserAttentionType::Critical));
                    }
                }
                asking.store(asks, Ordering::Relaxed);
                let _ = handle.emit("queue-changed", view);
            }));
            thread::spawn(managers::refresh);
            if let Some(request) = paste::request_in(std::env::args_os()) {
                take_paste(app.handle(), request);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            queue_state,
            add_job,
            set_paused,
            dismiss_notice,
            set_speed_limit,
            move_job,
            clear_finished,
            job_action,
            skip_current,
            file_action,
            list_files,
            answer_conflict,
            save_report,
            file_managers,
            set_file_manager
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                app.state::<Queue>().shutdown();
            }
        });
}
