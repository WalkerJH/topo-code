mod mcp;
mod server;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;
use topos_protocol::{RecommendedView, StructuralHunk, SystemDelta};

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
            let Some(node) = delta
                .nodes
                .iter()
                .find(|n| n.handle == target || n.id == target || n.qualified_name == target)
            else {
                bail!("node '{target}' not found in delta");
            };

            println!("Node: {} ({})", node.qualified_name, node.handle);
            println!("  id: {}", node.id);
            println!("  ops: {:?}", node.ops);
            if let Some(p) = node.preservation_ratio {
                println!(
                    "  preservation: {:.0}% | fragmentation: {} | recommended_view: {:?}",
                    p * 100.0,
                    node.fragmentation.unwrap_or(0),
                    node.recommended_view
                );
            }

            let mode = match view.unwrap_or(ViewOverride::Auto) {
                ViewOverride::Auto => node.recommended_view,
                ViewOverride::Structural => RecommendedView::Structural,
                ViewOverride::TextDiff => RecommendedView::TextDiff,
            };

            match mode {
                RecommendedView::Structural if !node.structural_hunks.is_empty() => {
                    println!("\n--- Structural View ---");
                    for hunk in &node.structural_hunks {
                        match hunk {
                            StructuralHunk::Wrapper {
                                wrapper_kind,
                                outer_lines,
                                preserved_before_lines,
                                preserved_after_lines,
                                preserved_line_count,
                            } => {
                                println!(
                                    "[WRAPPED in {wrapper_kind}] lines {}..{} (preserved {} unchanged lines: before {}..{} -> after {}..{})",
                                    outer_lines.0,
                                    outer_lines.1,
                                    preserved_line_count,
                                    preserved_before_lines.0,
                                    preserved_before_lines.1,
                                    preserved_after_lines.0,
                                    preserved_after_lines.1
                                );
                            }
                            StructuralHunk::Unwrapper {
                                removed_wrapper_kind,
                                preserved_line_count,
                                ..
                            } => {
                                println!(
                                    "[UNWRAPPED {removed_wrapper_kind}] preserved {preserved_line_count} unchanged lines"
                                );
                            }
                            StructuralHunk::UnchangedBlock {
                                before_lines,
                                after_lines,
                                line_count,
                            } => {
                                println!(
                                    "[UNCHANGED {line_count} lines] before {}..{} -> after {}..{}",
                                    before_lines.0, before_lines.1, after_lines.0, after_lines.1
                                );
                            }
                            StructuralHunk::Inserted {
                                after_lines,
                                snippet,
                            } => {
                                println!("[INSERTED lines {}..{}]\n{snippet}", after_lines.0, after_lines.1);
                            }
                            StructuralHunk::Deleted {
                                before_lines,
                                snippet,
                            } => {
                                println!("[DELETED lines {}..{}]\n{snippet}", before_lines.0, before_lines.1);
                            }
                            StructuralHunk::LiteralDiff {
                                node_kind,
                                after_lines,
                                diff,
                                ..
                            } => {
                                println!(
                                    "[LITERAL DIFF ({node_kind}) lines {}..{}]\n{diff}",
                                    after_lines.0, after_lines.1
                                );
                            }
                        }
                    }
                }
                _ => {
                    println!("\n--- Text Diff ---");
                    if let Some(diff) = &node.text_diff {
                        print!("{diff}");
                    }
                }
            }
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
    }

    Ok(())
}
