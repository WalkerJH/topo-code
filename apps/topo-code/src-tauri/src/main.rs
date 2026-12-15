use std::path::{Path, PathBuf};
use tauri_plugin_dialog::DialogExt;

struct TauriAppState {
    server_url: String,
    _tokio_rt: tokio::runtime::Runtime,
    _server_handle: tokio::task::JoinHandle<anyhow::Result<()>>,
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
    topos_core::init_thread_pool(None);

    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");

    let repo_path = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (port, server_handle) = tokio_rt
        .block_on(topos_server::spawn_server(repo_path, 0, None))
        .expect("failed to start embedded topos-server");

    let state = TauriAppState {
        server_url: format!("http://127.0.0.1:{port}"),
        _tokio_rt: tokio_rt,
        _server_handle: server_handle,
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .invoke_handler(tauri::generate_handler![server_url, pick_repo_folder])
        .run(tauri::generate_context!())
        .expect("error while running Topo Code");
}
