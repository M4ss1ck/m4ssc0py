mod copy;
mod managers;
mod paste;
pub mod queue;
mod scan;
mod window;

use queue::{
    Collision, FileAction, FilePage, FileStatus, JobAction, JobSpec, Queue, Selection, Snapshot,
};
use std::{path::PathBuf, thread, time::Duration};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WebviewWindow, WindowEvent};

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

#[tauri::command(async)]
fn view_state(views: State<window::Views>) -> window::View {
    views.get()
}

#[tauri::command(async)]
fn set_compact(app: AppHandle, compact: bool) {
    window::set_compact(&app, compact);
}

/// Without `force` the window only closes if nothing is left to copy, and from then on a paste
/// is refused, so the file manager does it.
#[tauri::command(async)]
fn close_window(window: WebviewWindow, queue: State<Queue>, force: bool) -> Reply {
    if force || queue.stop_if_idle() {
        window.destroy().map_err(|e| e.to_string())?;
    }
    Ok(())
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
        let Some(job) = paste::receive(&queue, &request) else {
            window::refused(&app);
            return;
        };
        window::pasted(&app, job);
        let _ = app.emit("job-pasted", ());
        // Don't steal the focus from the file manager, unless nothing would happen without it.
        if queue.snapshot().paused {
            window::show(&app);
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
    let request = paste::request_in(std::env::args_os());
    tauri::Builder::default()
        .manage(match request {
            Some(_) => window::Views::by_paste(),
            None => window::Views::default(),
        })
        // Two copies of the app would fight over one saved queue.
        .plugin(tauri_plugin_single_instance::init(
            |app, args, _| match paste::request_in(args) {
                Some(request) => take_paste(app, request),
                None => {
                    window::set_compact(app, false);
                    window::show(app);
                }
            },
        ))
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            let store = app.path().app_data_dir()?.join("queue.json");
            let handle = app.handle().clone();
            window::open(app.handle())?;
            app.manage(Queue::start(Some(store), move |view| {
                window::follow(&handle, &view);
                let _ = handle.emit("queue-changed", view);
            }));
            thread::spawn(managers::refresh);
            if let Some(request) = request {
                take_paste(app.handle(), request);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                if window::busy(app) {
                    api.prevent_close();
                    window::show(app);
                    let _ = app.emit("close-asked", ());
                }
            }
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
            set_file_manager,
            view_state,
            set_compact,
            close_window
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                let queue = app.state::<Queue>();
                window::forget_pastes(app, &queue);
                queue.shutdown();
            }
        });
}
