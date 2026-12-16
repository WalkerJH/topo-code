use anyhow::{Result, bail};
use std::path::PathBuf;

fn main() -> Result<()> {
    code_analysis::init_thread_pool(None);

    let mut repo: Option<PathBuf> = None;
    let mut port: u16 = 4780;
    let mut dist: Option<PathBuf> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--repo" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--repo requires a path"))?;
                repo = Some(PathBuf::from(value));
            }
            "--port" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--port requires a port number"))?;
                port = value
                    .parse()
                    .map_err(|_| anyhow::anyhow!("invalid port: {value}"))?;
            }
            "--dist" => {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--dist requires a directory"))?;
                dist = Some(PathBuf::from(value));
            }
            "--help" | "-h" => {
                println!(
                    "Usage: topos-server [--repo PATH] [--port PORT] [--dist DIR]\n\n\
                     Runs the local Topos HTTP/SSE server used by Topo Code."
                );
                return Ok(());
            }
            other => bail!("unknown argument: {other}"),
        }
    }

    topos_server::run_http_server(repo, port, dist)
}
