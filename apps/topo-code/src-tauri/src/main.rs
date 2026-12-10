use std::path::PathBuf;
use topos_core::NeighborhoodResponse;
use topos_protocol::SystemDelta;

#[tauri::command]
fn list_branches(repo: String) -> Result<Vec<String>, String> {
    topos_core::list_branches(&PathBuf::from(repo)).map_err(|e| e.to_string())
}

#[tauri::command]
fn compute_delta(repo: String, base: String) -> Result<SystemDelta, String> {
    topos_core::compute_delta(&PathBuf::from(repo), &base, None).map_err(|e| e.to_string())
}

#[tauri::command]
fn get_neighborhood(
    repo: String,
    base: String,
    node_id: String,
) -> Result<NeighborhoodResponse, String> {
    let repo_path = PathBuf::from(repo);
    let delta = topos_core::compute_delta(&repo_path, &base, None).map_err(|e| e.to_string())?;
    topos_core::get_neighborhood(&delta, &repo_path, &node_id, "both").map_err(|e| e.to_string())
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            list_branches,
            compute_delta,
            get_neighborhood
        ])
        .run(tauri::generate_context!())
        .expect("error while running Topo Code");
}
