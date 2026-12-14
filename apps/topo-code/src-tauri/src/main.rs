use std::path::PathBuf;

struct TauriAppState {
    server_url: String,
    _tokio_rt: tokio::runtime::Runtime,
    _server_handle: tokio::task::JoinHandle<anyhow::Result<()>>,
}

#[tauri::command]
fn server_url(state: tauri::State<'_, TauriAppState>) -> String {
    state.server_url.clone()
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
        .manage(state)
        .invoke_handler(tauri::generate_handler![server_url])
        .run(tauri::generate_context!())
        .expect("error while running Topo Code");
}
