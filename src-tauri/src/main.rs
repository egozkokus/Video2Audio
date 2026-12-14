// Prevents additional console window on Windows in release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod convert;
mod dialog;
mod ffmpeg;
mod media;
mod process;

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager};

pub(crate) struct AppState {
    pub(crate) child_pid: Mutex<Option<u32>>,
    pub(crate) paused: Mutex<bool>,
    pub(crate) cancelled: Mutex<bool>,
    pub(crate) output_path: Mutex<Option<String>>,
    pub(crate) conversion_id: Mutex<u32>,
    pub(crate) ffmpeg_path: PathBuf,
    pub(crate) scan_cancelled: Arc<AtomicBool>,
}

/// Read startup paths after the frontend is ready, then validate them through
/// the same command used by the file picker. argv already preserves spaces.
/// Paths from later launches (the Explorer menu on several files, a drop on the
/// shortcut), kept for the window that is already open until it takes them.
#[derive(Default)]
pub(crate) struct PendingPaths(Mutex<Vec<String>>);

#[tauri::command]
fn take_pending_paths(pending: tauri::State<PendingPaths>) -> Vec<String> {
    std::mem::take(&mut *pending.0.lock().unwrap())
}

#[tauri::command]
fn get_startup_files() -> Vec<String> {
    std::env::args_os()
        .skip(1)
        .filter(|arg| arg.as_os_str() != std::ffi::OsStr::new("--convert"))
        .filter_map(|arg| arg.into_string().ok())
        .collect()
}

/// Open a file's parent folder in Explorer with the file highlighted.
/// If the path is a folder (or the file vanished), opens the folder itself.
#[tauri::command]
fn open_in_explorer(path: String) {
    use std::os::windows::process::CommandExt;
    let p = std::path::Path::new(&path);
    // Quote only the path. `Command::arg` would wrap the whole "/select,..."
    // token in quotes when the path has a space, and Explorer then ignores it
    // and opens Documents instead. Windows paths cannot contain '"'.
    let arg = if p.is_file() {
        format!("/select,\"{}\"", path)
    } else {
        // A folder, or a file that was moved/deleted meanwhile: open its folder.
        let dir = if p.is_dir() { p } else { p.parent().unwrap_or(p) };
        format!("\"{}\"", dir.display())
    };
    let _ = std::process::Command::new("explorer.exe")
        .raw_arg(arg)
        .creation_flags(0x08000000)
        .spawn();
}

/// Build an output path for each input file, auto-renaming on collision
/// against both on-disk files and other paths in this same batch.
/// Outputs go next to each input, or into `folder` when one is given.
#[tauri::command]
fn build_source_output_paths(
    input_paths: Vec<String>,
    extension: String,
    folder: Option<String>,
) -> Vec<String> {
    use std::collections::HashSet;
    let mut outputs = Vec::with_capacity(input_paths.len());
    // Track in-batch claims case-insensitively (Windows filesystem semantics).
    let mut claimed: HashSet<String> = HashSet::new();

    for input_path in input_paths {
        let input = std::path::Path::new(&input_path);
        let parent = match &folder {
            Some(f) => std::path::Path::new(f),
            None => input.parent().unwrap_or(std::path::Path::new(".")),
        };
        let stem = input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("output");

        let mut candidate = parent.join(format!("{}.{}", stem, extension));
        let mut counter: u32 = 2;
        loop {
            let candidate_str = candidate.to_string_lossy().to_string();
            let candidate_lower = candidate_str.to_lowercase();
            if !candidate.exists() && !claimed.contains(&candidate_lower) {
                claimed.insert(candidate_lower);
                outputs.push(candidate_str);
                break;
            }
            candidate = parent.join(format!("{} ({}).{}", stem, counter, extension));
            counter += 1;
            if counter > 9999 {
                let s = candidate.to_string_lossy().to_string();
                claimed.insert(s.to_lowercase());
                outputs.push(s);
                break;
            }
        }
    }

    outputs
}

/// Open a converted file with the user's default player.
/// Only an existing .mp3/.wav is accepted, so this can't launch anything else.
#[tauri::command]
fn open_output_file(path: String) {
    use std::os::windows::process::CommandExt;
    let p = std::path::Path::new(&path);
    let is_audio = p
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mp3") || e.eq_ignore_ascii_case("wav"));
    if !is_audio || !p.is_file() {
        return;
    }
    // Quote the path ourselves: raw_arg passes it to Explorer untouched.
    let _ = std::process::Command::new("explorer.exe")
        .raw_arg(format!("\"{}\"", path))
        .creation_flags(0x08000000)
        .spawn();
}

fn cleanup_on_exit(app: &tauri::AppHandle) {
    let state = app.state::<AppState>();
    let pid = state.child_pid.lock().unwrap().take();
    if let Some(pid) = pid {
        process::resume_process(pid);
        process::terminate_process_by_pid(pid);
    }
    let temp = state.output_path.lock().unwrap().take();
    if let Some(path) = temp {
        let _ = std::fs::remove_file(&path);
    }
    #[cfg(feature = "portable")]
    {
        // Only this copy's folder: other copies may still be running.
        let _ = std::fs::remove_dir_all(ffmpeg::portable_ffmpeg_dir());
        // %TEMP%\video2audio itself goes only when no other folder is left in it.
        let _ = std::fs::remove_dir(std::env::temp_dir().join("video2audio"));
    }
}

fn main() {
    #[cfg(feature = "portable")]
    let ffmpeg_path = ffmpeg::extract_ffmpeg_to_temp().expect("Fatal: failed to extract ffmpeg");
    #[cfg(feature = "portable")]
    ffmpeg::remove_stale_ffmpeg_dirs();

    dialog::warmup_file_dialog();

    let builder = tauri::Builder::default()
        // First plugin, as its docs require. A second launch hands its paths
        // to this window and exits: Explorer starts one process per selected
        // file, and they all end up in one list.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            let paths: Vec<String> = argv
                .into_iter()
                .skip(1)
                .filter(|arg| arg != "--convert")
                .collect();
            if !paths.is_empty() {
                app.state::<PendingPaths>().0.lock().unwrap().extend(paths);
                let _ = app.emit("pending-paths", ());
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .manage(PendingPaths::default());

    #[cfg(feature = "portable")]
    let builder = builder.manage(AppState {
        child_pid: Mutex::new(None),
        paused: Mutex::new(false),
        cancelled: Mutex::new(false),
        output_path: Mutex::new(None),
        conversion_id: Mutex::new(0),
        ffmpeg_path,
        scan_cancelled: Arc::new(AtomicBool::new(false)),
    });

    #[cfg(not(feature = "portable"))]
    let builder = builder.setup(|app| {
        let ffmpeg_path = app.path()
            .resolve("ffmpeg.exe", tauri::path::BaseDirectory::Resource)
            .expect("Fatal: failed to resolve ffmpeg resource path");

        app.manage(AppState {
            child_pid: Mutex::new(None),
            paused: Mutex::new(false),
            cancelled: Mutex::new(false),
            output_path: Mutex::new(None),
            conversion_id: Mutex::new(0),
            ffmpeg_path,
            scan_cancelled: Arc::new(AtomicBool::new(false)),
        });
        Ok(())
    });

    builder
        .invoke_handler(tauri::generate_handler![
            convert::convert_file,
            convert::cancel_conversion,
            convert::pause_conversion,
            media::validate_media_files,
            media::scan_folder,
            media::cancel_scan,
            get_startup_files,
            take_pending_paths,
            build_source_output_paths,
            open_in_explorer,
            open_output_file
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| match event {
            tauri::RunEvent::ExitRequested { .. } => {
                cleanup_on_exit(app);
            }
            tauri::RunEvent::WindowEvent {
                event: tauri::WindowEvent::CloseRequested { .. },
                ..
            } => {
                cleanup_on_exit(app);
            }
            _ => {}
        });
}
