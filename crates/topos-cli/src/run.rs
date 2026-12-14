use anyhow::{Result, bail};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use topos_agent::{AgentConfig, AgentEvent, AgentRuntime, AgentStatus};

pub struct RunOptions {
    pub prompt: String,
    pub repo: PathBuf,
    pub model: String,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub inject_repo_outline: bool,
    pub max_outline_lines: usize,
    pub max_turns: Option<usize>,
    pub json: bool,
}

pub fn run_headless(opts: RunOptions) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run_headless_async(opts))
}

async fn run_headless_async(opts: RunOptions) -> Result<()> {
    let started = Instant::now();
    let index_cache = Arc::new(Mutex::new(topos_core::RepoIndexCache::open_default()));
    let runtime = AgentRuntime::new(index_cache, None);
    let mut rx = runtime.subscribe();

    let config = AgentConfig {
        repo: opts.repo,
        model: opts.model,
        model_provider_id: None,
        api_key: opts.api_key,
        base_url: opts.base_url,
        inject_repo_outline: opts.inject_repo_outline,
        max_outline_lines: opts.max_outline_lines,
        max_turns: opts.max_turns,
        client_send_at_ms: None,
    };

    runtime.start_prompt(config, opts.prompt)?;

    let mut need_newline = false;
    loop {
        match rx.recv().await {
            Ok(ev) => match ev {
                AgentEvent::AssistantDelta { text } => {
                    if !opts.json {
                        print!("{text}");
                        let _ = std::io::stdout().flush();
                        need_newline = !text.ends_with('\n');
                    }
                }
                AgentEvent::ToolCallStarted {
                    name, arguments, ..
                } => {
                    if !opts.json {
                        if need_newline {
                            println!();
                            need_newline = false;
                        }
                        let preview: String = arguments.chars().take(100).collect();
                        eprintln!("[tool] {name} {preview}");
                    }
                }
                AgentEvent::ToolCallCompleted {
                    name,
                    is_error,
                    duration_ms,
                    boundary_warning,
                    ..
                } => {
                    if !opts.json {
                        let status = if is_error { "ERR" } else { "ok" };
                        eprintln!("[tool] {name} -> {status} ({duration_ms}ms)");
                        if let Some(warn) = boundary_warning {
                            eprintln!("[boundary_warning]\n{warn}");
                        }
                    }
                }
                AgentEvent::StatusChanged { status, message } => {
                    if status != AgentStatus::Running {
                        if !opts.json && need_newline {
                            println!();
                        }
                        if status == AgentStatus::Error && !opts.json {
                            if let Some(msg) = &message {
                                eprintln!("Agent error: {msg}");
                            }
                        }
                        break;
                    }
                }
                _ => {}
            },
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }

    let duration_ms = started.elapsed().as_millis() as u64;
    let snapshot = runtime
        .snapshot()
        .ok_or_else(|| anyhow::anyhow!("agent session snapshot missing after run"))?;

    if opts.json {
        let payload = serde_json::json!({
            "duration_ms": duration_ms,
            "session": snapshot,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        eprintln!(
            "[done] status={:?} turns={} tokens={} (in={} out={}) cost=${:.4} duration={}ms",
            snapshot.status,
            snapshot.turn,
            snapshot.usage.total_tokens,
            snapshot.usage.prompt_tokens,
            snapshot.usage.completion_tokens,
            snapshot.usage.cost_usd,
            duration_ms,
        );
    }

    if snapshot.status == AgentStatus::Error {
        bail!(
            "{}",
            snapshot
                .last_error
                .unwrap_or_else(|| "agent session failed".to_string())
        );
    }

    Ok(())
}
