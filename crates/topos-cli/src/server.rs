use anyhow::Result;
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tiny_http::{Header, Method, Response, Server, StatusCode};
use topos_protocol::SystemDelta;

#[derive(Default)]
struct DeltaCache {
    key: Option<(PathBuf, String, Option<String>)>,
    delta: Option<SystemDelta>,
}

/// Runs a local HTTP API server for the Topo Code Inspector UI (with CORS enabled).
/// Optionally serves built static UI assets if `dist_dir` is provided.
pub fn run_http_server(
    default_repo: PathBuf,
    port: u16,
    dist_dir: Option<PathBuf>,
) -> Result<()> {
    let addr = format!("127.0.0.1:{port}");
    let server = Server::http(&addr).map_err(|e| anyhow::anyhow!("failed to bind {addr}: {e}"))?;
    eprintln!("topos server listening on http://{addr}");
    let mut cache = DeltaCache::default();

    for req in server.incoming_requests() {
        if *req.method() == Method::Options {
            let mut resp = Response::empty(StatusCode(204));
            add_cors(&mut resp);
            let _ = req.respond(resp);
            continue;
        }

        let url = req.url().to_string();
        let (path, query_str) = url.split_once('?').unwrap_or((&url, ""));
        let params = parse_query(query_str);

        if path.starts_with("/api/") {
            let result = handle_api(path, &params, &default_repo, &mut cache);
            let mut resp = match result {
                Ok(body) => Response::from_string(body)
                    .with_header(Header::from_bytes("Content-Type", "application/json").unwrap()),
                Err(e) => Response::from_string(json!({ "error": e.to_string() }).to_string())
                    .with_status_code(StatusCode(400))
                    .with_header(Header::from_bytes("Content-Type", "application/json").unwrap()),
            };
            add_cors(&mut resp);
            let _ = req.respond(resp);
            continue;
        }

        if let Some(dist) = &dist_dir {
            if let Some(resp) = serve_static(dist, path) {
                let _ = req.respond(resp);
                continue;
            }
        }

        let mut resp = Response::from_string("Not Found").with_status_code(StatusCode(404));
        add_cors(&mut resp);
        let _ = req.respond(resp);
    }

    Ok(())
}

fn handle_api(
    path: &str,
    params: &HashMap<String, String>,
    default_repo: &Path,
    cache: &mut DeltaCache,
) -> Result<String> {
    let repo = params
        .get("repo")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_repo.to_path_buf());

    match path {
        "/api/health" => Ok(json!({
            "status": "ok",
            "default_repo": default_repo.to_string_lossy()
        })
        .to_string()),
        "/api/branches" => {
            let branches = topos_core::list_branches(&repo)?;
            Ok(serde_json::to_string(&json!({ "branches": branches }))?)
        }
        "/api/delta" => {
            let base = params.get("base").map(|s| s.as_str()).unwrap_or("HEAD");
            let head = params
                .get("head")
                .map(|s| s.as_str())
                .filter(|s| !s.is_empty());
            let delta = topos_core::compute_delta(&repo, base, head)?;
            let body = serde_json::to_string(&delta)?;
            cache.key = Some((repo, base.to_string(), head.map(str::to_string)));
            cache.delta = Some(delta);
            Ok(body)
        }
        "/api/neighborhood" => {
            let base = params.get("base").map(|s| s.as_str()).unwrap_or("HEAD");
            let head = params
                .get("head")
                .map(|s| s.as_str())
                .filter(|s| !s.is_empty());
            let node_id = params
                .get("node_id")
                .ok_or_else(|| anyhow::anyhow!("missing node_id"))?;
            let direction = params
                .get("direction")
                .map(|s| s.as_str())
                .unwrap_or("both");
            let req_key = (repo.clone(), base.to_string(), head.map(str::to_string));
            let res = if cache.key.as_ref() == Some(&req_key) {
                if let Some(delta) = cache.delta.as_ref() {
                    topos_core::get_neighborhood(delta, &repo, node_id, direction)?
                } else {
                    let delta = topos_core::compute_delta(&repo, base, head)?;
                    let r = topos_core::get_neighborhood(&delta, &repo, node_id, direction)?;
                    cache.key = Some(req_key);
                    cache.delta = Some(delta);
                    r
                }
            } else {
                let delta = topos_core::compute_delta(&repo, base, head)?;
                let r = topos_core::get_neighborhood(&delta, &repo, node_id, direction)?;
                cache.key = Some(req_key);
                cache.delta = Some(delta);
                r
            };
            Ok(serde_json::to_string(&res)?)
        }
        "/api/file-lines" => {
            let file = params
                .get("file")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("missing file"))?;
            let start: usize = params
                .get("start")
                .ok_or_else(|| anyhow::anyhow!("missing start"))?
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid start line"))?;
            let end: usize = params
                .get("end")
                .ok_or_else(|| anyhow::anyhow!("missing end"))?
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid end line"))?;
            let git_ref = params
                .get("ref")
                .map(|s| s.as_str())
                .filter(|s| !s.is_empty());
            let lines = topos_core::read_file_lines(&repo, file, start, end, git_ref)?;
            Ok(serde_json::to_string(&json!({
                "file": file,
                "start": start.max(1),
                "lines": lines,
            }))?)
        }
        _ => anyhow::bail!("unknown endpoint: {path}"),
    }
}

fn serve_static(dist: &Path, path: &str) -> Option<Response<std::io::Cursor<Vec<u8>>>> {
    let rel = path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    let candidate = dist.join(rel);
    let file_path = if candidate.is_file() {
        candidate
    } else {
        dist.join("index.html")
    };
    let bytes = std::fs::read(&file_path).ok()?;
    let mime = match file_path.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    };
    Some(
        Response::from_data(bytes)
            .with_header(Header::from_bytes("Content-Type", mime).unwrap()),
    )
}

fn add_cors<R: std::io::Read>(resp: &mut Response<R>) {
    resp.add_header(Header::from_bytes("Access-Control-Allow-Origin", "*").unwrap());
    resp.add_header(Header::from_bytes("Access-Control-Allow-Methods", "GET, OPTIONS").unwrap());
    resp.add_header(Header::from_bytes("Access-Control-Allow-Headers", "Content-Type").unwrap());
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(percent_decode(k), percent_decode(v));
        }
    }
    map
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}
