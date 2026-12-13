mod mcp;
mod run;
mod server;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;
use topos_protocol::{RecommendedView, SystemDelta};

#[derive(Parser)]
#[command(
    name = "topos",
    about = "System Graph Delta protocol & CLI (alternative to raw line diffs)"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Compute the System Graph Delta between a base ref and head (or working tree).
    Diff {
        /// Path to the git repository.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Base git ref (e.g. HEAD, main, commit hash).
        #[arg(long, default_value = "HEAD")]
        base: String,

        /// Optional head git ref. Omit to compare against working tree (staged + unstaged + untracked).
        #[arg(long)]
        head: Option<String>,

        /// Output format.
        #[arg(long, value_enum, default_value_t = OutputFormat::Manifest)]
        format: OutputFormat,
    },

    /// Inspect a specific node by handle (e.g. n1) or canonical id from a delta.
    Inspect {
        /// Node handle (e.g. n1) or canonical id.
        target: String,

        #[arg(long, default_value = ".")]
        repo: PathBuf,

        #[arg(long, default_value = "HEAD")]
        base: String,

        #[arg(long)]
        head: Option<String>,

        /// Force a specific view mode.
        #[arg(long, value_enum)]
        view: Option<ViewOverride>,
    },

    /// Print a compact structural outline of the repository.
    Outline {
        /// Path to the git repository.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Maximum symbols shown per file (0 = files only).
        #[arg(long, default_value_t = 10)]
        max_symbols: usize,

        /// Optional max line budget; when exceeded, switches to graph-ranked package + hub outline.
        #[arg(long)]
        max_lines: Option<usize>,

        /// Optional package root filter (e.g. "apps/studio" or "crates/topos-core").
        #[arg(long)]
        package: Option<String>,
    },

    /// Generate a task-seeded cold-start context packet using Personalized PageRank.
    Prime {
        /// Task prompt or query used to seed Personalized PageRank.
        task: String,

        /// Path to the git repository.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Max line budget for the primed context packet.
        #[arg(long, default_value_t = 220)]
        max_lines: usize,
    },

    /// Print the canonical JSON Schema for SystemDelta v0.1.
    Schema,

    /// Run a JSON-RPC 2.0 MCP server over stdio for AI coding agents.
    Mcp {
        /// Default git repository path.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },

    /// Run a local HTTP API / UI server for the Topo Code Inspector.
    Serve {
        /// Default git repository path.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Port to listen on.
        #[arg(long, default_value_t = 4780)]
        port: u16,

        /// Optional static UI dist directory to serve.
        #[arg(long)]
        dist: Option<PathBuf>,
    },

    /// Run a headless coding agent session from the CLI.
    Run {
        /// Task prompt for the coding agent.
        prompt: String,

        /// Path to the git repository.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Model ID (OpenRouter format, e.g. anthropic/claude-sonnet-4.5).
        #[arg(long, default_value = "anthropic/claude-sonnet-4.5")]
        model: String,

        /// Optional API key (defaults to OPENROUTER_API_KEY env var).
        #[arg(long)]
        api_key: Option<String>,

        /// Optional OpenAI-compatible base URL.
        #[arg(long)]
        base_url: Option<String>,

        /// Disable injecting <repo_outline> at session start.
        #[arg(long)]
        no_outline: bool,

        /// Max line budget for injected <repo_outline>.
        #[arg(long, default_value_t = 120)]
        max_outline_lines: usize,

        /// Optional maximum agent turns before stopping (unlimited by default).
        #[arg(long)]
        max_turns: Option<usize>,

        /// Emit final SessionSnapshot and duration_ms as JSON to stdout.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Copy, Clone, ValueEnum)]
enum OutputFormat {
    Manifest,
    Json,
}

#[derive(Copy, Clone, ValueEnum)]
enum ViewOverride {
    Auto,
    Structural,
    TextDiff,
}

fn main() -> Result<()> {
    topos_core::init_thread_pool(None);
    let cli = Cli::parse();

    match cli.command {
        Commands::Diff {
            repo,
            base,
            head,
            format,
        } => {
            let delta = topos_core::compute_delta(&repo, &base, head.as_deref())?;
            match format {
                OutputFormat::Manifest => print!("{}", delta.to_manifest()),
                OutputFormat::Json => println!("{}", serde_json::to_string_pretty(&delta)?),
            }
        }
        Commands::Inspect {
            target,
            repo,
            base,
            head,
            view,
        } => {
            let delta = topos_core::compute_delta(&repo, &base, head.as_deref())?;
            let Some(node) = topos_core::find_node(&delta, &target) else {
                bail!("node '{target}' not found in delta");
            };

            let view_override = match view.unwrap_or(ViewOverride::Auto) {
                ViewOverride::Auto => None,
                ViewOverride::Structural => Some(RecommendedView::Structural),
                ViewOverride::TextDiff => Some(RecommendedView::TextDiff),
            };

            print!("{}", topos_protocol::manifest::format_node_diff(node, view_override));
        }
        Commands::Outline {
            repo,
            max_symbols,
            max_lines,
            package,
        } => {
            let index = topos_core::RepoIndex::build(&repo, &std::collections::HashSet::new())?;
            print!(
                "{}",
                index.repo_outline_with_options(
                    Some(max_symbols),
                    max_lines,
                    package.as_deref(),
                )
            );
        }
        Commands::Prime {
            task,
            repo,
            max_lines,
        } => {
            let index = topos_core::RepoIndex::build(&repo, &std::collections::HashSet::new())?;
            print!("{}", index.prime(&repo, &task, Some(max_lines)));
        }
        Commands::Schema => {
            let schema = SystemDelta::json_schema();
            println!("{}", serde_json::to_string_pretty(&schema)?);
        }
        Commands::Mcp { repo } => {
            mcp::run_mcp_server(repo)?;
        }
        Commands::Serve { repo, port, dist } => {
            server::run_http_server(repo, port, dist)?;
        }
        Commands::Run {
            prompt,
            repo,
            model,
            api_key,
            base_url,
            no_outline,
            max_outline_lines,
            max_turns,
            json,
        } => {
            run::run_headless(run::RunOptions {
                prompt,
                repo,
                model,
                api_key,
                base_url,
                inject_repo_outline: !no_outline,
                max_outline_lines,
                max_turns,
                json,
            })?;
        }
    }

    Ok(())
}
