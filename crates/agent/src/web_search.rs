use crate::store::ResolvedSearchProvider;
use anyhow::{Context, Result};
use regex::Regex;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAX_SNIPPET_CHARS: usize = 1_500;
const MAX_INLINE_BYTES: usize = 8_192;
const MAX_FETCH_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_FETCH_MATCH_SECTIONS: usize = 5;
const MAX_FETCH_MATCH_BYTES: usize = 6_000;
const MAX_FETCH_EXCERPT_SECTION_BYTES: usize = 2_000;
const FETCH_MATCH_CONTEXT_LINES: usize = 3;
const MAX_JSON_ARRAY_ITEMS: usize = 100;
const MAX_JSON_DEPTH: usize = 12;
const MAX_JSON_LEAF_CHARS: usize = 240;
const MAX_JSON_RENDER_LINES: usize = 20_000;
const MAX_JSON_RENDER_BYTES: usize = 512 * 1024;
const MAX_JSON_OUTLINE_LINES: usize = 80;
const MAX_JSON_OUTLINE_DEPTH: usize = 8;
const CACHE_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct CacheKey {
    provider: String,
    base_url: String,
    query: String,
    max_results: usize,
    include_domains: Vec<String>,
    exclude_domains: Vec<String>,
    recency: Option<String>,
    mode: String,
}

struct CachedEntry {
    inserted_at: Instant,
    full_text: String,
}

fn search_cache() -> &'static Mutex<HashMap<CacheKey, CachedEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<CacheKey, CachedEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Debug, Clone)]
pub struct WebSearchRequest {
    pub query: String,
    pub max_results: usize,
    pub include_domains: Vec<String>,
    pub exclude_domains: Vec<String>,
    pub recency: Option<String>,
    pub mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSearchResultItem {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub published_date: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WebSearchOutcome {
    pub output: String,
    pub cost_usd: f64,
}

struct ProviderSearchResult {
    items: Vec<WebSearchResultItem>,
    cost_usd: f64,
}

fn sanitize_cost(cost: f64) -> f64 {
    if cost.is_finite() && cost > 0.0 {
        cost
    } else {
        0.0
    }
}

pub async fn execute_web_search(
    client: &reqwest::Client,
    provider: &ResolvedSearchProvider,
    req: WebSearchRequest,
) -> Result<WebSearchOutcome> {
    let query = req.query.trim().to_string();
    if query.is_empty() {
        anyhow::bail!("`query` cannot be empty");
    }

    let max_results = req.max_results.max(1).min(10);
    let mode = if req.mode.trim().is_empty() {
        provider
            .config
            .mode
            .clone()
            .unwrap_or_else(|| "fast".to_string())
    } else {
        req.mode.trim().to_lowercase()
    };

    let cache_key = CacheKey {
        provider: provider.provider.clone(),
        base_url: provider.base_url.clone(),
        query: query.clone(),
        max_results,
        include_domains: req.include_domains.clone(),
        exclude_domains: req.exclude_domains.clone(),
        recency: req.recency.clone(),
        mode: mode.clone(),
    };

    let cached = if let Ok(mut cache) = search_cache().lock() {
        if let Some(entry) = cache.get(&cache_key) {
            if entry.inserted_at.elapsed() < CACHE_TTL {
                Some(entry.full_text.clone())
            } else {
                cache.remove(&cache_key);
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    if let Some(full_text) = cached {
        return Ok(WebSearchOutcome {
            output: present_search_results(&full_text),
            cost_usd: 0.0,
        });
    }

    let normalized_req = WebSearchRequest {
        query,
        max_results,
        include_domains: req.include_domains,
        exclude_domains: req.exclude_domains,
        recency: req.recency,
        mode,
    };

    let provider_result = match provider.provider.as_str() {
        "exa" => search_exa(client, provider, &normalized_req).await?,
        "openrouter" => search_openrouter(client, provider, &normalized_req).await?,
        "tinyfish" => ProviderSearchResult {
            items: search_tinyfish(client, provider, &normalized_req).await?,
            cost_usd: 0.0,
        },
        other => anyhow::bail!("unsupported search provider '{other}'"),
    };

    let full_text = format_search_results_items(&normalized_req.query, &provider_result.items);

    if let Ok(mut cache) = search_cache().lock() {
        if cache.len() > 256 {
            cache.retain(|_, v| v.inserted_at.elapsed() < CACHE_TTL);
        }
        cache.insert(
            cache_key,
            CachedEntry {
                inserted_at: Instant::now(),
                full_text: full_text.clone(),
            },
        );
    }

    Ok(WebSearchOutcome {
        output: present_search_results(&full_text),
        cost_usd: sanitize_cost(provider_result.cost_usd),
    })
}

async fn search_exa(
    client: &reqwest::Client,
    provider: &ResolvedSearchProvider,
    req: &WebSearchRequest,
) -> Result<ProviderSearchResult> {
    let url = format!("{}/search", provider.base_url);
    let search_type = if req.mode == "deep" { "deep" } else { "auto" };

    let mut body = serde_json::json!({
        "query": req.query,
        "type": search_type,
        "numResults": req.max_results,
        "contents": {
            "highlights": {
                "numSentences": 4,
                "highlightsPerUrl": 2
            }
        }
    });
    if !req.include_domains.is_empty() {
        body["includeDomains"] = serde_json::json!(req.include_domains);
    }
    if !req.exclude_domains.is_empty() {
        body["excludeDomains"] = serde_json::json!(req.exclude_domains);
    }

    let resp = client
        .post(&url)
        .header("x-api-key", &provider.api_key)
        .timeout(Duration::from_secs(20))
        .json(&body)
        .send()
        .await
        .context("Exa search request failed")?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!(
            "Exa search failed ({status}): {}",
            truncate_chars(&text, 400)
        );
    }

    parse_exa_search_response(&text)
}

fn parse_exa_search_response(text: &str) -> Result<ProviderSearchResult> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Resp {
        #[serde(default)]
        results: Vec<Item>,
        #[serde(default)]
        cost_dollars: Option<CostDollars>,
    }
    #[derive(Deserialize)]
    struct CostDollars {
        #[serde(default)]
        total: f64,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Item {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        url: String,
        #[serde(default)]
        published_date: Option<String>,
        #[serde(default)]
        highlights: Vec<String>,
        #[serde(default)]
        text: Option<String>,
    }

    let parsed: Resp = serde_json::from_str(text).context("failed to parse Exa search response")?;
    let items = parsed
        .results
        .into_iter()
        .map(|r| {
            let snippet = if !r.highlights.is_empty() {
                r.highlights.join("\n...\n")
            } else {
                r.text.unwrap_or_default()
            };
            WebSearchResultItem {
                title: r.title.unwrap_or_else(|| r.url.clone()),
                url: r.url,
                snippet,
                published_date: r.published_date,
            }
        })
        .collect();
    let cost_usd = parsed.cost_dollars.map(|cost| cost.total).unwrap_or(0.0);
    Ok(ProviderSearchResult { items, cost_usd })
}

const DEFAULT_OPENROUTER_SEARCH_MODEL: &str = "openai/gpt-4o-mini";

async fn search_openrouter(
    client: &reqwest::Client,
    provider: &ResolvedSearchProvider,
    req: &WebSearchRequest,
) -> Result<ProviderSearchResult> {
    let base = provider.base_url.trim_end_matches('/');
    let url = format!("{base}/chat/completions");
    let model = provider
        .config
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_OPENROUTER_SEARCH_MODEL);

    let exa_mode = if req.mode == "deep" { "deep" } else { "fast" };
    let search_context_size = if req.mode == "deep" { "high" } else { "low" };
    let mut tool_params = serde_json::json!({
        "engine": "exa",
        "mode": exa_mode,
        "max_results": req.max_results,
        "max_uses": 1,
        "search_context_size": search_context_size,
    });
    if !req.include_domains.is_empty() {
        tool_params["allowed_domains"] = serde_json::json!(req.include_domains);
    }
    if !req.exclude_domains.is_empty() {
        tool_params["excluded_domains"] = serde_json::json!(req.exclude_domains);
    }

    let body = serde_json::json!({
        "model": model,
        "tools": [
            {
                "type": "openrouter:web_search",
                "parameters": tool_params,
            }
        ],
        "max_tokens": 512,
        "messages": [
            {
                "role": "system",
                "content": "You are a web search assistant. Always call the openrouter:web_search tool for the user's query and return a concise, cited summary."
            },
            {
                "role": "user",
                "content": req.query
            }
        ]
    });

    let resp = client
        .post(&url)
        .bearer_auth(&provider.api_key)
        .header("HTTP-Referer", "https://github.com/WalkerJH/topo-code")
        .header("X-Title", "Topo Code")
        // This is a full LLM chat-completion round trip (tool call + Exa
        // search + cited summary generation), not a simple API call. A 30s
        // cap consistently times out; 120s accommodates the multi-hop turn.
        .timeout(Duration::from_secs(120))
        .json(&body)
        .send()
        .await
        .context("OpenRouter search request failed")?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!(
            "OpenRouter search failed ({status}): {}",
            truncate_chars(&text, 400)
        );
    }

    parse_openrouter_search_response(&text, &provider.base_url)
}

async fn search_tinyfish(
    client: &reqwest::Client,
    provider: &ResolvedSearchProvider,
    req: &WebSearchRequest,
) -> Result<Vec<WebSearchResultItem>> {
    let url = provider.base_url.trim_end_matches('/');
    let mut query_params: Vec<(&str, String)> = vec![("query", req.query.clone())];
    if !req.include_domains.is_empty() {
        query_params.push(("include_domains", req.include_domains.join(",")));
    }
    if !req.exclude_domains.is_empty() {
        query_params.push(("exclude_domains", req.exclude_domains.join(",")));
    }
    if let Some(recency) = req.recency.as_deref() {
        let minutes = match recency {
            "day" => Some(1_440),
            "week" => Some(10_080),
            "month" => Some(43_200),
            "year" => Some(525_600),
            _ => None,
        };
        if let Some(m) = minutes {
            query_params.push(("recency_minutes", m.to_string()));
        }
    }

    let resp = client
        .get(url)
        .header("X-API-Key", &provider.api_key)
        .query(&query_params)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .context("TinyFish search request failed")?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!(
            "TinyFish search failed ({status}): {}",
            truncate_chars(&text, 400)
        );
    }

    parse_tinyfish_search_response(&text, req.max_results)
}

fn parse_tinyfish_search_response(
    text: &str,
    max_results: usize,
) -> Result<Vec<WebSearchResultItem>> {
    #[derive(Deserialize)]
    struct Resp {
        #[serde(default)]
        results: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        #[serde(default)]
        title: String,
        #[serde(default)]
        url: String,
        #[serde(default)]
        snippet: String,
        #[serde(default)]
        date: Option<String>,
    }

    let parsed: Resp =
        serde_json::from_str(text).context("failed to parse TinyFish search response")?;
    Ok(parsed
        .results
        .into_iter()
        .take(max_results)
        .map(|r| WebSearchResultItem {
            title: if r.title.trim().is_empty() {
                r.url.clone()
            } else {
                r.title
            },
            url: r.url,
            snippet: r.snippet,
            published_date: r.date,
        })
        .collect())
}

fn parse_openrouter_search_response(text: &str, base_url: &str) -> Result<ProviderSearchResult> {
    #[derive(Deserialize)]
    struct Resp {
        #[serde(default)]
        choices: Vec<Choice>,
        #[serde(default)]
        usage: Option<SearchUsage>,
    }
    #[derive(Deserialize)]
    struct SearchUsage {
        #[serde(default)]
        cost: Option<f64>,
    }
    #[derive(Deserialize)]
    struct Choice {
        #[serde(default)]
        message: Option<Message>,
    }
    #[derive(Deserialize)]
    struct Message {
        #[serde(default)]
        content: Option<String>,
        #[serde(default)]
        annotations: Vec<Annotation>,
    }
    #[derive(Deserialize)]
    struct Annotation {
        #[serde(rename = "type", default)]
        kind: String,
        #[serde(default)]
        url_citation: Option<UrlCitation>,
    }
    #[derive(Deserialize)]
    struct UrlCitation {
        #[serde(default)]
        url: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        content: Option<String>,
    }

    let parsed: Resp =
        serde_json::from_str(text).context("failed to parse OpenRouter search response")?;
    let cost_usd = parsed.usage.and_then(|usage| usage.cost).unwrap_or(0.0);
    let Some(message) = parsed.choices.into_iter().find_map(|c| c.message) else {
        return Ok(ProviderSearchResult {
            items: Vec::new(),
            cost_usd,
        });
    };

    let mut seen_urls = std::collections::HashSet::new();
    let mut items = Vec::new();
    for ann in message.annotations {
        if ann.kind != "url_citation" {
            continue;
        }
        let Some(cit) = ann.url_citation else {
            continue;
        };
        let url = cit.url.trim().to_string();
        if url.is_empty() || !seen_urls.insert(url.clone()) {
            continue;
        }
        let title = cit
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| url.clone());
        let snippet = cit
            .content
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        items.push(WebSearchResultItem {
            title,
            url,
            snippet,
            published_date: None,
        });
    }

    if items.is_empty() {
        if let Some(content) = message
            .content
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            items.push(WebSearchResultItem {
                title: "OpenRouter Web Search".to_string(),
                url: base_url.to_string(),
                snippet: content.to_string(),
                published_date: None,
            });
        }
    }

    Ok(ProviderSearchResult { items, cost_usd })
}

fn format_search_results_items(query: &str, items: &[WebSearchResultItem]) -> String {
    if items.is_empty() {
        return format!("No web search results found for `{query}`.");
    }

    let mut out = String::new();
    for (idx, item) in items.iter().enumerate() {
        let num = idx + 1;
        let title = if item.title.trim().is_empty() {
            item.url.as_str()
        } else {
            item.title.trim()
        };
        let date_suffix = item
            .published_date
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        out.push_str(&format!("[{num}] {title} - {}{date_suffix}\n", item.url));

        let snippet = item.snippet.trim();
        if !snippet.is_empty() {
            let clipped = truncate_chars(snippet, MAX_SNIPPET_CHARS);
            for line in clipped.lines() {
                out.push_str("> ");
                out.push_str(line);
                out.push('\n');
            }
        }
        out.push('\n');
    }

    out.trim_end().to_string()
}

fn present_search_results(full: &str) -> String {
    if full.len() <= MAX_INLINE_BYTES {
        return full.to_string();
    }

    let total_bytes = full.len();
    format!(
        "{}\n\n[truncated: showing first {MAX_INLINE_BYTES} of {total_bytes} bytes]",
        truncate_chars(full, MAX_INLINE_BYTES)
    )
}

pub async fn execute_web_fetch(
    client: &reqwest::Client,
    url_raw: &str,
    query: Option<&str>,
    json_path: Option<&str>,
) -> Result<String> {
    let url = validate_public_url(url_raw)?;

    let resp = client
        .get(url.clone())
        .header(
            "User-Agent",
            "TopoCode/1.0 (+https://github.com/WalkerJH/topo-code)",
        )
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/html;q=0.9, */*;q=0.8",
        )
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .with_context(|| format!("failed to fetch {url}"))?;

    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("HTTP {status} fetching {url}");
    }

    let final_url = resp.url().clone();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let content_type_opt = (!content_type.is_empty()).then_some(content_type.as_str());

    let bytes = resp
        .bytes()
        .await
        .with_context(|| format!("failed to read body from {url}"))?;
    let capped = if bytes.len() > MAX_FETCH_BODY_BYTES {
        &bytes[..MAX_FETCH_BODY_BYTES]
    } else {
        &bytes[..]
    };
    let raw_text = String::from_utf8_lossy(capped);

    let json_candidate = content_type.contains("application/json")
        || content_type.contains("+json")
        || looks_like_json(&raw_text);
    let parsed_json = if json_candidate {
        serde_json::from_str::<Value>(&raw_text).ok()
    } else {
        None
    };

    let json_path_trimmed = json_path.map(str::trim).filter(|p| !p.is_empty());
    if let Some(json_path) = json_path_trimmed {
        let Some(root) = parsed_json.as_ref() else {
            anyhow::bail!(
                "`json_path` was provided, but the response from {final_url} is not valid JSON (content-type: {})",
                content_type_opt.unwrap_or("unknown")
            );
        };
        let (selected, canonical) = select_json_pointer(root, json_path)?;
        let rendered = render_json(selected, &canonical);
        return Ok(format_fetched_content_with_outline(
            final_url.as_str(),
            content_type_opt,
            &rendered,
            query,
            OutlineKind::Json {
                value: selected,
                base_pointer: &canonical,
            },
        ));
    }

    if let Some(root) = parsed_json.as_ref() {
        let rendered = render_json(root, "");
        return Ok(format_fetched_content_with_outline(
            final_url.as_str(),
            content_type_opt,
            &rendered,
            query,
            OutlineKind::Json {
                value: root,
                base_pointer: "",
            },
        ));
    }

    let cleaned = if content_type.contains("text/html") || raw_text.trim_start().starts_with('<') {
        html_to_markdown(&raw_text)
    } else {
        raw_text.into_owned()
    };

    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return Ok(format!(
            "Fetched {final_url}, but extracted content was empty."
        ));
    }

    Ok(format_fetched_content_with_outline(
        final_url.as_str(),
        content_type_opt,
        cleaned,
        query,
        OutlineKind::Markdown,
    ))
}

enum OutlineKind<'a> {
    Markdown,
    Json {
        value: &'a Value,
        base_pointer: &'a str,
    },
}

fn format_fetched_content_with_outline(
    url: &str,
    content_type: Option<&str>,
    cleaned: &str,
    query: Option<&str>,
    outline_kind: OutlineKind<'_>,
) -> String {
    let display_url = match content_type.map(str::trim).filter(|ct| !ct.is_empty()) {
        Some(ct) => format!("{url} ({ct})"),
        None => url.to_string(),
    };
    if cleaned.len() <= MAX_INLINE_BYTES {
        return format!("Source: {display_url}\n\n{cleaned}");
    }

    let query_trimmed = query.map(str::trim).filter(|s| !s.is_empty());
    let total_bytes = cleaned.len();
    let total_lines = cleaned.lines().count();

    if let Some(q) = query_trimmed
        && let Some((sections, excerpts)) =
            matching_excerpts(cleaned, q, MAX_FETCH_MATCH_SECTIONS, MAX_FETCH_MATCH_BYTES)
    {
        return format!(
            "Fetched {display_url} ({total_bytes} bytes, {total_lines} lines).\nShowing {sections} matching section(s) for \"{q}\":\n\n{excerpts}\n\n[truncated: showing matching sections of a large page; re-fetch with a more specific `{{\"query\":\"...\"}}` to inspect other parts.]"
        );
    }

    let (outline_heading, outline, outline_noun, truncation_note) = match outline_kind {
        OutlineKind::Markdown => (
            "Headings",
            extract_markdown_outline(cleaned, 25),
            "page",
            format!(
                "[truncated: showing outline and preview of a {total_bytes}-byte page; re-fetch with `{{\"query\":\"...\"}}` to find specific sections.]"
            ),
        ),
        OutlineKind::Json {
            value,
            base_pointer,
        } => (
            "Structure",
            json_structure_outline(value, base_pointer, MAX_JSON_OUTLINE_LINES),
            "JSON",
            format!(
                "[truncated: showing structure and preview of a {total_bytes}-byte JSON response; re-fetch with `{{\"query\":\"...\"}}` or `{{\"json_path\":\"/...\"}}` to inspect specific fields.]"
            ),
        ),
    };
    let preview = truncate_chars(cleaned, 2_000);
    let mut msg = String::new();
    if let Some(q) = query_trimmed {
        msg.push_str(&format!(
            "No matches for \"{q}\" on {display_url}; showing {outline_noun} outline instead.\n\n"
        ));
    }
    msg.push_str(&format!(
        "Fetched {display_url} ({total_bytes} bytes, {total_lines} lines).\n"
    ));
    if !outline.is_empty() {
        msg.push_str(&format!("\n{outline_heading}:\n"));
        msg.push_str(&outline);
        msg.push('\n');
    }
    msg.push_str(&format!("\nPreview:\n{preview}\n\n{truncation_note}"));
    msg
}

fn looks_like_json(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with('{') || trimmed.starts_with('[')
}

fn json_pointer_escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn join_json_pointer(base: &str, token: &str) -> String {
    format!("{base}/{}", json_pointer_escape(token))
}

fn display_json_pointer(pointer: &str) -> &str {
    if pointer.is_empty() {
        "(root)"
    } else {
        pointer
    }
}

fn parse_json_pointer(pointer: &str) -> Vec<String> {
    let trimmed = pointer.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let body = trimmed.strip_prefix('/').unwrap_or(trimmed);
    body.split('/')
        .map(|token| token.replace("~1", "/").replace("~0", "~"))
        .collect()
}

fn select_json_pointer<'a>(root: &'a Value, pointer: &str) -> Result<(&'a Value, String)> {
    let tokens = parse_json_pointer(pointer);
    let mut current = root;
    let mut canonical = String::new();
    for token in tokens {
        match current {
            Value::Object(map) => {
                let Some(next) = map.get(&token) else {
                    let keys: Vec<&str> = map.keys().take(12).map(String::as_str).collect();
                    let suffix = if map.len() > keys.len() { ", …" } else { "" };
                    anyhow::bail!(
                        "json_path '{pointer}' not found: key '{token}' is missing at {} (available keys: {}{suffix})",
                        display_json_pointer(&canonical),
                        keys.join(", ")
                    );
                };
                canonical = join_json_pointer(&canonical, &token);
                current = next;
            }
            Value::Array(items) => {
                let idx: usize = token.parse().with_context(|| {
                    format!(
                        "json_path '{pointer}' is invalid: '{token}' is not an array index at {}",
                        display_json_pointer(&canonical)
                    )
                })?;
                let Some(next) = items.get(idx) else {
                    anyhow::bail!(
                        "json_path '{pointer}' not found: index {idx} is out of range at {} (array has {} items)",
                        display_json_pointer(&canonical),
                        items.len()
                    );
                };
                canonical = join_json_pointer(&canonical, &token);
                current = next;
            }
            _ => anyhow::bail!(
                "json_path '{pointer}' not found: cannot descend into a scalar value at {}",
                display_json_pointer(&canonical)
            ),
        }
    }
    Ok((current, canonical))
}

struct JsonLineRenderer {
    lines: Vec<String>,
    bytes: usize,
    budget_exceeded: bool,
}

impl JsonLineRenderer {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            bytes: 0,
            budget_exceeded: false,
        }
    }

    fn push(&mut self, line: String) {
        if self.budget_exceeded {
            return;
        }
        let addition = line.len() + 1;
        if self.lines.len() >= MAX_JSON_RENDER_LINES
            || self.bytes + addition > MAX_JSON_RENDER_BYTES
        {
            self.budget_exceeded = true;
            return;
        }
        self.bytes += addition;
        self.lines.push(line);
    }

    fn finish(mut self) -> String {
        if self.budget_exceeded {
            self.lines.push(
                "[truncated: JSON response exceeded the display budget; use `{\"json_path\":\"/...\"}` to select a smaller subtree.]"
                    .to_string(),
            );
        }
        self.lines.join("\n")
    }
}

fn render_json(value: &Value, base_pointer: &str) -> String {
    let mut renderer = JsonLineRenderer::new();
    render_json_value(value, base_pointer, 0, &mut renderer);
    renderer.finish()
}

fn render_json_value(value: &Value, pointer: &str, depth: usize, out: &mut JsonLineRenderer) {
    if out.budget_exceeded {
        return;
    }
    let label = display_json_pointer(pointer);
    if depth >= MAX_JSON_DEPTH {
        let serialized = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
        out.push(format!(
            "{label}: {}",
            truncate_chars(&serialized, MAX_JSON_LEAF_CHARS)
        ));
        return;
    }
    match value {
        Value::Object(map) => {
            if map.is_empty() {
                out.push(format!("{label}: {{}}"));
                return;
            }
            for (key, child) in map {
                let child_pointer = join_json_pointer(pointer, key);
                render_json_value(child, &child_pointer, depth + 1, out);
                if out.budget_exceeded {
                    return;
                }
            }
        }
        Value::Array(items) => {
            if items.is_empty() {
                out.push(format!("{label}: []"));
                return;
            }
            let shown = items.len().min(MAX_JSON_ARRAY_ITEMS);
            if items.len() > shown {
                out.push(format!(
                    "{label}: [array of {} items; showing first {shown}]",
                    items.len()
                ));
            } else {
                out.push(format!("{label}: [array of {} items]", items.len()));
            }
            for (idx, child) in items.iter().take(shown).enumerate() {
                let child_pointer = join_json_pointer(pointer, &idx.to_string());
                render_json_value(child, &child_pointer, depth + 1, out);
                if out.budget_exceeded {
                    return;
                }
            }
            if items.len() > shown {
                let next_pointer = join_json_pointer(pointer, &shown.to_string());
                let pointer_json =
                    serde_json::to_string(&next_pointer).unwrap_or_else(|_| "\"\"".to_string());
                out.push(format!(
                    "{label}/*: … ({} more items not shown; use `{{\"json_path\":{pointer_json}}}`)",
                    items.len() - shown
                ));
            }
        }
        _ => {
            let serialized = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
            out.push(format!(
                "{label}: {}",
                truncate_chars(&serialized, MAX_JSON_LEAF_CHARS)
            ));
        }
    }
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn json_structure_outline(value: &Value, base_pointer: &str, max_lines: usize) -> String {
    let mut lines = Vec::new();
    let mut truncated = false;
    push_json_outline(
        value,
        base_pointer,
        0,
        &mut lines,
        max_lines,
        &mut truncated,
    );
    if truncated {
        lines.push(
            "… (outline truncated; use `{\"json_path\":\"/...\"}` to select a subtree)".to_string(),
        );
    }
    lines.join("\n")
}

fn push_json_outline(
    value: &Value,
    pointer: &str,
    depth: usize,
    lines: &mut Vec<String>,
    max_lines: usize,
    truncated: &mut bool,
) {
    if lines.len() >= max_lines {
        *truncated = true;
        return;
    }
    let label = display_json_pointer(pointer);
    match value {
        Value::Object(map) => {
            if map.is_empty() {
                lines.push(format!("{label}: object (empty)"));
                return;
            }
            lines.push(format!("{label}: object ({} keys)", map.len()));
            if depth >= MAX_JSON_OUTLINE_DEPTH {
                return;
            }
            for (key, child) in map {
                if lines.len() >= max_lines {
                    *truncated = true;
                    return;
                }
                let child_pointer = join_json_pointer(pointer, key);
                push_json_outline(
                    child,
                    &child_pointer,
                    depth + 1,
                    lines,
                    max_lines,
                    truncated,
                );
            }
        }
        Value::Array(items) => {
            if items.is_empty() {
                lines.push(format!("{label}: array (empty)"));
                return;
            }
            let first = &items[0];
            let first_is_container = matches!(first, Value::Object(_) | Value::Array(_));
            let detail = if first_is_container {
                if items.len() > 1 {
                    let sample_pointer = join_json_pointer(pointer, "0");
                    format!("; sample at {sample_pointer}")
                } else {
                    String::new()
                }
            } else {
                format!(" of {}", json_type_name(first))
            };
            lines.push(format!("{label}: array ({} items{detail})", items.len()));
            if depth >= MAX_JSON_OUTLINE_DEPTH {
                return;
            }
            if first_is_container {
                let first_pointer = join_json_pointer(pointer, "0");
                push_json_outline(
                    first,
                    &first_pointer,
                    depth + 1,
                    lines,
                    max_lines,
                    truncated,
                );
            }
        }
        other => lines.push(format!("{label}: {}", json_type_name(other))),
    }
}

/// Find case-insensitive phrase matches (or lines containing all whitespace-separated terms)
/// and render compact, line-numbered context windows around them.
fn matching_excerpts(
    md: &str,
    query: &str,
    max_sections: usize,
    max_bytes: usize,
) -> Option<(usize, String)> {
    let lines: Vec<&str> = md.lines().collect();
    if lines.is_empty() {
        return None;
    }
    let needle = query.to_lowercase();
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|term| !term.is_empty())
        .collect();

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let lower = line.to_lowercase();
        let matched = lower.contains(&needle)
            || (terms.len() > 1 && terms.iter().all(|term| lower.contains(term.as_str())));
        if !matched {
            continue;
        }
        let start = idx.saturating_sub(FETCH_MATCH_CONTEXT_LINES);
        let end = (idx + FETCH_MATCH_CONTEXT_LINES + 1).min(lines.len());
        if let Some(last) = ranges.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            ranges.push((start, end));
        }
    }

    if ranges.is_empty() {
        return None;
    }

    let mut out = String::new();
    let mut shown = 0usize;
    for (start, end) in ranges {
        if shown >= max_sections {
            break;
        }
        let mut section = format!("--- L{}-L{} ---\n", start + 1, end);
        for (offset, line) in lines[start..end].iter().enumerate() {
            let line_no = start + offset + 1;
            let clipped = truncate_chars(line.trim_end(), 400);
            section.push_str(&format!("L{line_no}: {clipped}\n"));
            if section.len() > MAX_FETCH_EXCERPT_SECTION_BYTES {
                section.push_str("... (section clipped)\n");
                break;
            }
        }
        if shown > 0 && out.len() + section.len() > max_bytes {
            break;
        }
        out.push_str(&section);
        shown += 1;
    }

    if shown == 0 {
        None
    } else {
        Some((shown, out.trim_end().to_string()))
    }
}

fn validate_public_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw.trim()).with_context(|| format!("invalid URL '{raw}'"))?;
    match url.scheme() {
        "http" | "https" => {}
        other => anyhow::bail!("unsupported URL scheme '{other}' (only http/https allowed)"),
    }
    let Some(host) = url.host_str() else {
        anyhow::bail!("URL '{raw}' is missing a host");
    };
    let host_lower = host.to_lowercase();
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
    {
        anyhow::bail!("refusing to fetch local/internal host '{host}'");
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_private_or_reserved_ip(ip) {
            anyhow::bail!("refusing to fetch private/reserved IP '{ip}'");
        }
    }
    Ok(url)
}

fn is_private_or_reserved_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn html_to_markdown(html: &str) -> String {
    use std::sync::OnceLock;
    static RE_STRIP_BLOCKS: OnceLock<Regex> = OnceLock::new();
    static RE_HEADINGS: OnceLock<Regex> = OnceLock::new();
    static RE_PRE: OnceLock<Regex> = OnceLock::new();
    static RE_LI: OnceLock<Regex> = OnceLock::new();
    static RE_BREAKS: OnceLock<Regex> = OnceLock::new();
    static RE_MULTI_NL: OnceLock<Regex> = OnceLock::new();

    let re_strip_blocks = RE_STRIP_BLOCKS.get_or_init(|| {
        Regex::new(r"(?is)<(?:script|style|noscript|svg|nav|footer|aside)\b[^>]*>(?:.*?</(?:script|style|noscript|svg|nav|footer|aside)\b[^>]*>)?").unwrap()
    });
    let without_blocks = re_strip_blocks.replace_all(html, "\n");

    let re_headings =
        RE_HEADINGS.get_or_init(|| Regex::new(r"(?is)<h([1-6])\b[^>]*>(.*?)</h[1-6]\b[^>]*>").unwrap());
    let with_headings = re_headings.replace_all(&without_blocks, |caps: &regex::Captures| {
        let level: usize = caps[1].parse().unwrap_or(2);
        let hashes = "#".repeat(level.min(6));
        format!("\n\n{hashes} {}\n\n", strip_tags(&caps[2]).trim())
    });

    let re_pre = RE_PRE.get_or_init(|| Regex::new(r"(?is)<pre\b[^>]*>(.*?)</pre>").unwrap());
    let with_pre = re_pre.replace_all(&with_headings, |caps: &regex::Captures| {
        format!(
            "\n\n```\n{}\n```\n\n",
            decode_entities(&strip_tags(&caps[1])).trim()
        )
    });

    let re_li = RE_LI.get_or_init(|| Regex::new(r"(?is)<li\b[^>]*>").unwrap());
    let with_li = re_li.replace_all(&with_pre, "\n- ");

    let re_breaks = RE_BREAKS.get_or_init(|| {
        Regex::new(r"(?is)</?(p|div|section|article|br|tr|blockquote)\b[^>]*>").unwrap()
    });
    let with_breaks = re_breaks.replace_all(&with_li, "\n");

    let plain = decode_entities(&strip_tags(&with_breaks));
    let re_multi_nl = RE_MULTI_NL.get_or_init(|| Regex::new(r"\n{3,}").unwrap());
    let collapsed = re_multi_nl.replace_all(&plain, "\n\n");
    collapsed
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_tags(s: &str) -> String {
    use std::sync::OnceLock;
    static RE_TAGS: OnceLock<Regex> = OnceLock::new();
    let re_tags = RE_TAGS.get_or_init(|| Regex::new(r"(?s)<[^>]+>").unwrap());
    re_tags.replace_all(s, "").into_owned()
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

fn extract_markdown_outline(md: &str, max_headings: usize) -> String {
    let mut in_fence = false;
    let mut headings = Vec::new();
    for (idx, line) in md.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.starts_with('#') && trimmed.chars().take_while(|&c| c == '#').count() <= 6 {
            headings.push(format!("{trimmed} [L{}]", idx + 1));
            if headings.len() >= max_headings {
                break;
            }
        }
    }
    headings.join("\n")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let end = s
        .char_indices()
        .nth(max_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(s.len());
    format!("{}…", &s[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_renders_minified_response_as_pointer_lines() {
        let value: Value = serde_json::from_str(
            r#"{"data":{"results":[{"id":1,"title":"Widget","tags":["a","b"]}],"meta":{"total":1}}}"#,
        )
        .unwrap();
        let rendered = render_json(&value, "");
        assert!(rendered.contains("/data/results/0/id: 1"), "{rendered}");
        assert!(
            rendered.contains("/data/results/0/title: \"Widget\""),
            "{rendered}"
        );
        assert!(
            rendered.contains("/data/results/0/tags/0: \"a\""),
            "{rendered}"
        );
        assert!(rendered.contains("/data/meta/total: 1"), "{rendered}");
    }

    #[test]
    fn json_large_array_collapses_with_pointer_hint() {
        let value = serde_json::json!({"items": (0..125).collect::<Vec<_>>()});
        let rendered = render_json(&value, "");
        assert!(
            rendered.contains("/items: [array of 125 items; showing first 100]"),
            "{rendered}"
        );
        assert!(rendered.contains("/items/99: 99"), "{rendered}");
        assert!(!rendered.contains("/items/100: 100"), "{rendered}");
        assert!(
            rendered.contains(
                "/items/*: … (25 more items not shown; use `{\"json_path\":\"/items/100\"}`)"
            ),
            "{rendered}"
        );
    }

    #[test]
    fn json_query_on_large_response_returns_matching_pointer_line() {
        let items: Vec<Value> = (0..50)
            .map(|i| {
                serde_json::json!({
                    "id": i,
                    "title": format!("Widget {i}"),
                    "description": "x".repeat(200)
                })
            })
            .collect();
        let value = serde_json::json!({"data": {"results": items}});
        let rendered = render_json(&value, "");
        let out = format_fetched_content_with_outline(
            "https://example.com/api",
            Some("application/json"),
            &rendered,
            Some("Widget 42"),
            OutlineKind::Json {
                value: &value,
                base_pointer: "",
            },
        );
        assert!(
            out.contains("/data/results/42/title: \"Widget 42\""),
            "{out}"
        );
        assert!(
            out.contains("Showing 1 matching section(s) for \"Widget 42\""),
            "{out}"
        );
        assert!(!out.contains("Widget 10"), "{out}");
    }

    #[test]
    fn json_outline_lists_structure_and_sample_item() {
        let value = serde_json::json!({
            "data": {
                "results": [
                    {"id": 1, "title": "Widget"},
                    {"id": 2, "title": "Gadget"}
                ],
                "meta": {"total": 2}
            }
        });
        let outline = json_structure_outline(&value, "", MAX_JSON_OUTLINE_LINES);
        assert!(outline.contains("(root): object (1 keys)"), "{outline}");
        assert!(
            outline.contains("/data/results: array (2 items; sample at /data/results/0)"),
            "{outline}"
        );
        assert!(outline.contains("/data/results/0/id: number"), "{outline}");
        assert!(outline.contains("/data/meta/total: number"), "{outline}");
    }

    #[test]
    fn json_path_selection_handles_arrays_and_escaped_keys() {
        let value = serde_json::json!({"a/b": {"c~d": [{"ok": true}]}});
        let (selected, canonical) = select_json_pointer(&value, "/a~1b/c~0d/0/ok").unwrap();
        assert_eq!(selected, &Value::Bool(true));
        assert_eq!(canonical, "/a~1b/c~0d/0/ok");
        assert_eq!(render_json(selected, &canonical), "/a~1b/c~0d/0/ok: true");

        let err = select_json_pointer(&value, "/missing")
            .unwrap_err()
            .to_string();
        assert!(err.contains("available keys: a/b"), "{err}");

        let err = select_json_pointer(&value, "/a~1b/c~0d/5")
            .unwrap_err()
            .to_string();
        assert!(err.contains("out of range"), "{err}");
    }

    #[test]
    fn fetched_content_header_includes_content_type() {
        let out = format_fetched_content_with_outline(
            "https://example.com/api",
            Some("application/json"),
            "/a: 1",
            None,
            OutlineKind::Markdown,
        );
        assert_eq!(
            out,
            "Source: https://example.com/api (application/json)\n\n/a: 1"
        );
    }

    #[test]
    fn markdown_outline_skips_fences_and_includes_line_numbers() {
        let md = "# Intro\nText\n```\n# Not a heading\n```\n## Details\n";
        let outline = extract_markdown_outline(md, 10);
        assert_eq!(outline, "# Intro [L1]\n## Details [L6]");
    }

    #[test]
    fn web_fetch_small_page_bypasses_query_filter() {
        let small = "# Title\nSome concise docs without the exact keyword.";
        let out = format_fetched_content_with_outline(
            "https://example.com",
            None,
            small,
            Some("missing_term"),
            OutlineKind::Markdown,
        );
        assert!(out.contains("Some concise docs without the exact keyword."));
        assert!(!out.contains("truncated"));
    }

    #[test]
    fn web_fetch_large_page_outline_query_and_zero_hit_fallback() {
        let mut large = String::from("# Overview\nIntro text.\n```\n# Fake comment\n```\n");
        for i in 0..250 {
            large.push_str(&format!("Filler line {i}: padding content for size.\n"));
        }
        large.push_str("## Rate Limits\nRequests are capped at 100 req/s per token.\n");
        for i in 0..100 {
            large.push_str(&format!("Trailing line {i}: more padding content.\n"));
        }

        // 1. Without query -> heading outline with line numbers
        let outline_res = format_fetched_content_with_outline(
            "https://example.com/docs",
            None,
            &large,
            None,
            OutlineKind::Markdown,
        );
        let headings_section = outline_res.split("\nPreview:\n").next().unwrap();
        assert!(headings_section.contains("# Overview [L1]"));
        assert!(headings_section.contains("## Rate Limits [L256]"));
        assert!(!headings_section.contains("# Fake comment"));

        // 2. With matching query -> direct matching excerpts
        let hit_res = format_fetched_content_with_outline(
            "https://example.com/docs",
            None,
            &large,
            Some("Rate Limits"),
            OutlineKind::Markdown,
        );
        assert!(hit_res.contains("100 req/s per token"));
        assert!(hit_res.contains("L256: ## Rate Limits"));
        assert!(hit_res.contains("Showing 1 matching section(s) for \"Rate Limits\""));

        // 3. With zero-hit query -> graceful fallback to outline
        let miss_res = format_fetched_content_with_outline(
            "https://example.com/docs",
            None,
            &large,
            Some("nonexistent_xyz_token"),
            OutlineKind::Markdown,
        );
        assert!(miss_res.contains("No matches for \"nonexistent_xyz_token\" on https://example.com/docs; showing page outline instead."));
        assert!(miss_res.contains("## Rate Limits [L256]"));
    }

    #[test]
    fn openrouter_search_response_parses_and_deduplicates_citations() {
        let payload = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "Summary with [example.com](https://example.com/a).",
                    "annotations": [
                        {
                            "type": "url_citation",
                            "url_citation": {
                                "url": "https://example.com/a",
                                "title": "Example A",
                                "content": "Excerpt A"
                            }
                        },
                        {
                            "type": "url_citation",
                            "url_citation": {
                                "url": "https://example.com/a",
                                "title": "Example A",
                                "content": "Duplicate"
                            }
                        },
                        {
                            "type": "url_citation",
                            "url_citation": {
                                "url": "https://example.com/b",
                                "title": "",
                                "content": "Excerpt B"
                            }
                        }
                    ]
                }
            }],
            "usage": {
                "prompt_tokens": 120,
                "completion_tokens": 40,
                "total_tokens": 160,
                "cost": 0.0123
            }
        })
        .to_string();

        let result =
            parse_openrouter_search_response(&payload, "https://openrouter.ai/api/v1").unwrap();
        assert_eq!(result.cost_usd, 0.0123);
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.items[0].title, "Example A");
        assert_eq!(result.items[0].url, "https://example.com/a");
        assert_eq!(result.items[0].snippet, "Excerpt A");
        assert_eq!(result.items[1].title, "https://example.com/b");
        assert_eq!(result.items[1].snippet, "Excerpt B");
    }

    #[test]
    fn openrouter_search_response_falls_back_to_message_content() {
        let payload = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "Direct answer text.",
                    "annotations": []
                }
            }]
        })
        .to_string();

        let result =
            parse_openrouter_search_response(&payload, "https://openrouter.ai/api/v1").unwrap();
        assert_eq!(result.cost_usd, 0.0);
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].title, "OpenRouter Web Search");
        assert_eq!(result.items[0].snippet, "Direct answer text.");
    }

    #[test]
    fn exa_search_response_parses_cost_dollars() {
        let payload = serde_json::json!({
            "results": [
                {
                    "title": "Exa Docs",
                    "url": "https://docs.exa.ai",
                    "publishedDate": "2026-01-10",
                    "highlights": ["First highlight", "Second highlight"],
                    "text": null
                }
            ],
            "costDollars": {
                "total": 0.007,
                "search": { "neural": 0.007 }
            }
        })
        .to_string();

        let result = parse_exa_search_response(&payload).unwrap();
        assert_eq!(result.cost_usd, 0.007);
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].title, "Exa Docs");
        assert_eq!(
            result.items[0].snippet,
            "First highlight\n...\nSecond highlight"
        );
        assert_eq!(
            result.items[0].published_date.as_deref(),
            Some("2026-01-10")
        );
    }

    #[test]
    fn tinyfish_search_response_parses_and_truncates() {
        let payload = serde_json::json!({
            "query": "rust async",
            "results": [
                {
                    "position": 1,
                    "site_name": "tokio.rs",
                    "title": "Tokio",
                    "url": "https://tokio.rs",
                    "snippet": "Asynchronous runtime for Rust.",
                    "date": "2026-01-15"
                },
                {
                    "position": 2,
                    "site_name": "docs.rs",
                    "title": "",
                    "url": "https://docs.rs/tokio",
                    "snippet": "API docs"
                },
                {
                    "position": 3,
                    "site_name": "rust-lang.org",
                    "title": "Async Book",
                    "url": "https://rust-lang.github.io/async-book/",
                    "snippet": "Async programming in Rust"
                }
            ],
            "total_results": 3,
            "page": 0
        })
        .to_string();

        let items = parse_tinyfish_search_response(&payload, 2).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Tokio");
        assert_eq!(items[0].url, "https://tokio.rs");
        assert_eq!(items[0].snippet, "Asynchronous runtime for Rust.");
        assert_eq!(items[0].published_date.as_deref(), Some("2026-01-15"));
        assert_eq!(items[1].title, "https://docs.rs/tokio");
        assert_eq!(items[1].published_date, None);
    }
}
