use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{Manager, RunEvent};
use tauri_plugin_dialog::DialogExt;

struct TauriAppState {
    server_url: String,
    server_handle: Mutex<Option<server::ServerHandle>>,
    _tokio_rt: tokio::runtime::Runtime,
}

#[tauri::command]
fn server_url(state: tauri::State<'_, TauriAppState>) -> String {
    state.server_url.clone()
}

/// Opens the OS folder picker. Returns `Ok(None)` when the user cancels, and
/// an error message when the picked folder is not a git repository.
#[tauri::command]
async fn pick_repo_folder(
    app: tauri::AppHandle,
    initial: Option<String>,
) -> Result<Option<String>, String> {
    let mut file = app.dialog().file();
    if let Some(dir) = initial {
        let dir_path = PathBuf::from(dir);
        file = file.set_directory(std::fs::canonicalize(&dir_path).unwrap_or(dir_path));
    }

    let Some(picked) = file.blocking_pick_folder() else {
        return Ok(None);
    };
    let path = picked
        .into_path()
        .map_err(|e| format!("failed to resolve picked folder: {e}"))?;

    if !is_git_repo(&path) {
        return Err(format!("{} is not a git repository", path.display()));
    }
    Ok(Some(path.to_string_lossy().into_owned()))
}

fn is_git_repo(path: &Path) -> bool {
    std::process::Command::new("git")
        .current_dir(path)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .map(|out| {
            out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true"
        })
        .unwrap_or(false)
}

fn main() {
    // GTK3 uses the GLib program name as the Wayland app_id (not the
    // GtkApplication ID), so set it to the identifier to match our desktop entry.
    #[cfg(target_os = "linux")]
    glib::set_prgname(Some("dev.topocode.app"));

    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");

    let (port, server_handle) = tokio_rt
        .block_on(server::spawn_server(None, 0, None))
        .expect("failed to start embedded server");

    let state = TauriAppState {
        server_url: format!("http://127.0.0.1:{port}"),
        server_handle: Mutex::new(Some(server_handle)),
        _tokio_rt: tokio_rt,
    };

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .invoke_handler(tauri::generate_handler![server_url, pick_repo_folder])
        .build(tauri::generate_context!())
        .expect("error while building Topo Code");

    app.run(|app_handle, event| {
        if matches!(event, RunEvent::Exit) {
            let state = app_handle.state::<TauriAppState>();
            let handle = state
                .server_handle
                .lock()
                .ok()
                .and_then(|mut guard| guard.take());
            if let Some(handle) = handle {
                let _ = state._tokio_rt.block_on(handle.shutdown());
            }
        }
    });
}
