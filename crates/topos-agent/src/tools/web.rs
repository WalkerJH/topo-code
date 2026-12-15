use super::ToolContext;
use crate::web_search::{WebSearchRequest, execute_web_fetch, execute_web_search};
use anyhow::Result;
use serde_json::Value;

pub(super) async fn tool_web_search(ctx: &ToolContext<'_>, args: &Value) -> Result<(String, f64)> {
    let Some(provider) = ctx.search_provider else {
        anyhow::bail!("No active search provider configured in Settings.");
    };
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing `query`"))?
        .to_string();
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .or(provider.config.max_results)
        .unwrap_or(5);
    let include_domains = args
        .get("include_domains")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| {
                    x.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    let exclude_domains = args
        .get("exclude_domains")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| {
                    x.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    let recency = args
        .get("recency")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let mode = args
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let owned_client;
    let client = match ctx.http_client {
        Some(c) => c,
        None => {
            owned_client = reqwest::Client::new();
            &owned_client
        }
    };

    let outcome = execute_web_search(
        client,
        provider,
        ctx.output_artifacts,
        WebSearchRequest {
            query,
            max_results,
            include_domains,
            exclude_domains,
            recency,
            mode,
        },
    )
    .await?;
    Ok((outcome.output, outcome.cost_usd))
}

pub(super) async fn tool_web_fetch(ctx: &ToolContext<'_>, args: &Value) -> Result<String> {
    if ctx.search_provider.is_none() {
        anyhow::bail!("No active search provider configured in Settings.");
    }
    let url = args
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing `url`"))?;
    let query = args.get("query").and_then(|v| v.as_str());
    let owned_client;
    let client = match ctx.http_client {
        Some(c) => c,
        None => {
            owned_client = reqwest::Client::new();
            &owned_client
        }
    };
    execute_web_fetch(client, url, query, ctx.output_artifacts).await
}
