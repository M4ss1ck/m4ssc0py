pub mod copy_engine;

use copy_engine::{CollisionMode, CopyEvent, CopyRequest};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use tauri::{AppHandle, Emitter};

/// The UI lists 10 errors. A full disk can produce one per file, so stop sending early
/// and report the real number in `BackupComplete::error_count`.
const MAX_ERROR_EVENTS: u64 = 100;

#[derive(Clone, Serialize)]
struct BackupProgress {
    current_file: String,
    copied_count: u64,
    skipped_count: u64,
    total_count: u64,
}

#[derive(Clone, Serialize)]
struct BackupComplete {
    success: bool,
    copied_count: u64,
    skipped_count: u64,
    error_count: u64,
    message: String,
}

#[derive(Clone, Serialize)]
struct BackupError {
    message: String,
    file: Option<String>,
}

/// Copy every source to every target.
#[tauri::command]
async fn backup_directory(
    app: AppHandle,
    source_paths: Vec<String>,
    target_paths: Vec<String>,
    blacklist: Vec<String>,
    respect_gitignore: bool,
    include_source_dir: bool,
    collision_mode: String,
) -> Result<BackupComplete, String> {
    let request = CopyRequest {
        sources: source_paths.into_iter().map(PathBuf::from).collect(),
        targets: target_paths.into_iter().map(PathBuf::from).collect(),
        blacklist,
        respect_gitignore,
        include_source_dir,
        collision_mode: match collision_mode.as_str() {
            "skip" => CollisionMode::Skip,
            "rename" => CollisionMode::Rename,
            _ => CollisionMode::Overwrite,
        },
    };
    tauri::async_runtime::spawn_blocking(move || run_backup(&app, &request))
        .await
        .map_err(|e| format!("Backup stopped unexpectedly: {}", e))?
}

fn run_backup(app: &AppHandle, request: &CopyRequest) -> Result<BackupComplete, String> {
    let started = Instant::now();
    let error_events = AtomicU64::new(0);

    let summary = copy_engine::run(request, &|event| match event {
        CopyEvent::Progress {
            current_file,
            copied,
            skipped,
            total,
        } => {
            let _ = app.emit(
                "backup-progress",
                BackupProgress {
                    current_file,
                    copied_count: copied,
                    skipped_count: skipped,
                    total_count: total,
                },
            );
        }
        CopyEvent::Error { file, message } => {
            if error_events.fetch_add(1, Ordering::Relaxed) < MAX_ERROR_EVENTS {
                let file = file.map(|path| path.to_string_lossy().into_owned());
                let _ = app.emit("backup-error", BackupError { message, file });
            }
        }
    })?;

    let mut message = format!("Copied {} files", summary.copied);
    if summary.skipped > 0 {
        message += &format!(", skipped {}", summary.skipped);
    }
    if summary.errors > 0 {
        message += &format!(", {} errors", summary.errors);
    }
    message += &format!(" in {:.1}s", started.elapsed().as_secs_f64());

    let result = BackupComplete {
        success: summary.errors == 0,
        copied_count: summary.copied,
        skipped_count: summary.skipped,
        error_count: summary.errors,
        message,
    };
    let _ = app.emit("backup-complete", result.clone());
    Ok(result)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![backup_directory])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
