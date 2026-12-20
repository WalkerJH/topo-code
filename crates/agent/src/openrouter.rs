use crate::types::{
    ChatMessage, ModelInfo, ModelPricing, ModelReasoning, TokenUsage, ToolCall, ToolCallFunction,
};
use anyhow::{Context, Result};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[derive(Debug)]
pub struct CompletionResult {
    pub content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub reasoning: Option<String>,
    pub reasoning_details: Option<Vec<Value>>,
    pub finish_reason: Option<String>,
    pub usage: TokenUsage,
    pub headers_ms: u64,
    pub first_delta_ms: Option<u64>,
    pub stream_completed_ms: u64,
}

#[derive(Debug, Deserialize)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<StreamUsage>,
    #[serde(default)]
    error: Option<StreamError>,
}

#[derive(Debug, Deserialize)]
struct StreamError {
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: Option<StreamDelta>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning_details: Option<Vec<Value>>,
    #[serde(default)]
    tool_calls: Option<Vec<StreamToolCallDelta>>,
}

/// Accumulates streamed OpenRouter `reasoning_details` fragments into the complete
/// blocks that must be replayed verbatim on the assistant message in later turns.
#[derive(Debug, Default)]
struct ReasoningDetailsAccumulator {
    seen: bool,
    blocks: BTreeMap<u64, Value>,
    next_implicit_index: u64,
}

impl ReasoningDetailsAccumulator {
    fn push(&mut self, fragments: &[Value]) {
        self.seen = true;
        for fragment in fragments {
            let Some(obj) = fragment.as_object() else {
                continue;
            };
            let index = obj.get("index").and_then(Value::as_u64).unwrap_or_else(|| {
                let implicit = self.next_implicit_index;
                self.next_implicit_index += 1;
                implicit
            });
            self.next_implicit_index = self.next_implicit_index.max(index + 1);
            match self.blocks.get_mut(&index) {
                Some(existing) => merge_reasoning_detail_fragment(existing, fragment),
                None => {
                    self.blocks.insert(index, fragment.clone());
                }
            }
        }
    }

    fn finish(self) -> Option<Vec<Value>> {
        if !self.seen {
            return None;
        }
        Some(self.blocks.into_values().collect())
    }
}

fn merge_reasoning_detail_fragment(existing: &mut Value, fragment: &Value) {
    let (Some(dst), Some(src)) = (existing.as_object_mut(), fragment.as_object()) else {
        *existing = fragment.clone();
        return;
    };
    for (key, value) in src {
        if value.is_null() {
            continue;
        }
        match key.as_str() {
            "text" | "summary" | "data" => {
                if let (Some(prev), Some(next)) = (
                    dst.get(key).and_then(Value::as_str).map(str::to_string),
                    value.as_str(),
                ) {
                    dst.insert(key.clone(), Value::String(format!("{prev}{next}")));
                } else {
                    dst.insert(key.clone(), value.clone());
                }
            }
            _ => {
                dst.insert(key.clone(), value.clone());
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct StreamToolCallDelta {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    function: Option<StreamToolCallFnDelta>,
}

#[derive(Debug, Deserialize)]
struct StreamToolCallFnDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: u64,
}

#[derive(Debug, Deserialize)]
struct StreamUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
    #[serde(default)]
    cost: Option<f64>,
    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
}

fn is_openrouter_url(base_url: &str) -> bool {
    base_url.to_ascii_lowercase().contains("openrouter.ai")
}

fn needs_explicit_cache_control(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    m.starts_with("anthropic/") || m.starts_with("google/") || m.starts_with("qwen/")
}

#[derive(serde::Serialize)]
struct CacheControl {
    #[serde(rename = "type")]
    kind: &'static str,
}

#[derive(serde::Serialize)]
struct CachedTextBlock<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
    cache_control: CacheControl,
}

#[derive(serde::Serialize)]
struct CachedChatMessage<'a> {
    role: &'a str,
    content: [CachedTextBlock<'a>; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<&'a [ToolCall]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_details: Option<&'a [Value]>,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum OutgoingMessage<'a> {
    Plain(&'a ChatMessage),
    Cached(CachedChatMessage<'a>),
}

#[derive(serde::Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(serde::Serialize)]
struct ChatCompletionRequest<'a> {
    model: &'a str,
    messages: Vec<OutgoingMessage<'a>>,
    tools: &'a Value,
    stream: bool,
    stream_options: StreamOptions,
    verbosity: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
}

fn cached_message_if_text(msg: &ChatMessage) -> Option<CachedChatMessage<'_>> {
    let text = msg.content.as_deref().filter(|s| !s.is_empty())?;
    Some(CachedChatMessage {
        role: &msg.role,
        content: [CachedTextBlock {
            kind: "text",
            text,
            cache_control: CacheControl { kind: "ephemeral" },
        }],
        tool_calls: msg.tool_calls.as_deref(),
        tool_call_id: msg.tool_call_id.as_deref(),
        reasoning: msg.reasoning.as_deref(),
        reasoning_details: msg.reasoning_details.as_deref(),
    })
}

/// Serializes the outgoing chat completion request body directly from borrowed messages,
/// avoiding both cloning `ChatMessage` values and building a full `serde_json::Value` DOM.
pub fn build_chat_request_body(
    base_url: &str,
    model: &str,
    messages: &[ChatMessage],
    tools: &Value,
    reasoning_effort: Option<&str>,
) -> Result<Vec<u8>> {
    let explicit_cache = is_openrouter_url(base_url) && needs_explicit_cache_control(model);
    let system_idx = if explicit_cache {
        messages
            .first()
            .filter(|m| m.role == "system")
            .map(|_| 0usize)
    } else {
        None
    };
    let last_user_or_tool_idx = if explicit_cache {
        messages
            .iter()
            .rposition(|m| m.role == "user" || m.role == "tool")
    } else {
        None
    };

    let mut outgoing = Vec::with_capacity(messages.len());
    for (idx, msg) in messages.iter().enumerate() {
        let mark_cached = system_idx == Some(idx) || last_user_or_tool_idx == Some(idx);
        if mark_cached
            && let Some(cached) = cached_message_if_text(msg)
        {
            outgoing.push(OutgoingMessage::Cached(cached));
        } else {
            outgoing.push(OutgoingMessage::Plain(msg));
        }
    }

    let effort = reasoning_effort
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"));

    let tools_owned;
    let tools_ref = if explicit_cache
        && !model.to_ascii_lowercase().starts_with("qwen/")
    {
        let mut t = tools.clone();
        if let Some(arr) = t.as_array_mut()
            && let Some(last_tool) = arr.last_mut()
            && let Some(obj) = last_tool.as_object_mut()
        {
            obj.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
        }
        tools_owned = t;
        &tools_owned
    } else {
        tools
    };

    let req = ChatCompletionRequest {
        model,
        messages: outgoing,
        tools: tools_ref,
        stream: true,
        stream_options: StreamOptions {
            include_usage: true,
        },
        verbosity: "low",
        reasoning_effort: effort,
    };
    serde_json::to_vec(&req).context("failed to serialize OpenRouter chat request")
}

const LLM_REQUEST_TIMEOUT: Duration = Duration::from_secs(5 * 60);

fn is_retryable_status(status: reqwest::StatusCode) -> bool {
    status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status.is_server_error()
        || matches!(status.as_u16(), 520..=529)
}

pub async fn stream_chat_completion<F, R>(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    messages: &[ChatMessage],
    tools: &Value,
    reasoning_effort: Option<&str>,
    cancel_rx: &mut watch::Receiver<bool>,
    on_text_delta: F,
    on_reasoning_delta: R,
) -> Result<CompletionResult>
where
    F: FnMut(&str),
    R: FnMut(&str),
{
    let body = build_chat_request_body(base_url, model, messages, tools, reasoning_effort)?;
    stream_chat_completion_with_body_and_timeout(
        LLM_REQUEST_TIMEOUT,
        client,
        base_url,
        api_key,
        body,
        cancel_rx,
        on_text_delta,
        on_reasoning_delta,
    )
    .await
}

pub async fn stream_chat_completion_with_body<F, R>(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    body: Vec<u8>,
    cancel_rx: &mut watch::Receiver<bool>,
    on_text_delta: F,
    on_reasoning_delta: R,
) -> Result<CompletionResult>
where
    F: FnMut(&str),
    R: FnMut(&str),
{
    stream_chat_completion_with_body_and_timeout(
        LLM_REQUEST_TIMEOUT,
        client,
        base_url,
        api_key,
        body,
        cancel_rx,
        on_text_delta,
        on_reasoning_delta,
    )
    .await
}

#[cfg(test)]
async fn stream_chat_completion_with_timeout<F, R>(
    timeout: Duration,
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    messages: &[ChatMessage],
    tools: &Value,
    reasoning_effort: Option<&str>,
    cancel_rx: &mut watch::Receiver<bool>,
    on_text_delta: F,
    on_reasoning_delta: R,
) -> Result<CompletionResult>
where
    F: FnMut(&str),
    R: FnMut(&str),
{
    let body = build_chat_request_body(base_url, model, messages, tools, reasoning_effort)?;
    stream_chat_completion_with_body_and_timeout(
        timeout,
        client,
        base_url,
        api_key,
        body,
        cancel_rx,
        on_text_delta,
        on_reasoning_delta,
    )
    .await
}

async fn stream_chat_completion_with_body_and_timeout<F, R>(
    timeout: Duration,
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    body: Vec<u8>,
    cancel_rx: &mut watch::Receiver<bool>,
    on_text_delta: F,
    on_reasoning_delta: R,
) -> Result<CompletionResult>
where
    F: FnMut(&str),
    R: FnMut(&str),
{
    tokio::time::timeout(
        timeout,
        stream_chat_completion_inner(
            client,
            base_url,
            api_key,
            body,
            cancel_rx,
            on_text_delta,
            on_reasoning_delta,
        ),
    )
    .await
    .map_err(|_| anyhow::anyhow!("LLM request timed out after {}s", timeout.as_secs()))?
}

async fn stream_chat_completion_inner<F, R>(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    body: Vec<u8>,
    cancel_rx: &mut watch::Receiver<bool>,
    mut on_text_delta: F,
    mut on_reasoning_delta: R,
) -> Result<CompletionResult>
where
    F: FnMut(&str),
    R: FnMut(&str),
{
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let request_started = Instant::now();
    let backoffs_ms: [u64; 2] = [500, 1500];
    let mut attempt = 0usize;
    let resp = loop {
        let send_res = tokio::select! {
            _ = wait_cancelled(cancel_rx) => anyhow::bail!("cancelled"),
            res = client
                .post(&url)
                .header("Authorization", format!("Bearer {api_key}"))
                .header("Content-Type", "application/json")
                .header("HTTP-Referer", "https://github.com/WalkerJH/topo-code")
                .header("X-Title", "Topo Code")
                .body(body.clone())
                .send() => res,
        };

        match send_res {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    break resp;
                }
                let err_body = resp.text().await.unwrap_or_default();
                if is_retryable_status(status) && attempt < backoffs_ms.len() {
                    let wait = std::time::Duration::from_millis(backoffs_ms[attempt]);
                    attempt += 1;
                    tokio::select! {
                        _ = wait_cancelled(cancel_rx) => anyhow::bail!("cancelled"),
                        _ = tokio::time::sleep(wait) => {}
                    }
                    continue;
                }
                anyhow::bail!("OpenRouter API error ({status}): {err_body}");
            }
            Err(err) => {
                if attempt < backoffs_ms.len() {
                    let wait = std::time::Duration::from_millis(backoffs_ms[attempt]);
                    attempt += 1;
                    tokio::select! {
                        _ = wait_cancelled(cancel_rx) => anyhow::bail!("cancelled"),
                        _ = tokio::time::sleep(wait) => {}
                    }
                    continue;
                }
                return Err(err).context("failed to send OpenRouter request");
            }
        }
    };
    let headers_ms = request_started.elapsed().as_millis() as u64;

    let mut byte_stream = resp.bytes_stream();
    let mut line_buf = String::new();
    let mut content_buf = String::new();
    let mut reasoning_buf = String::new();
    let mut reasoning_details = ReasoningDetailsAccumulator::default();
    let mut tool_acc: BTreeMap<usize, ToolCall> = BTreeMap::new();
    let mut finish_reason: Option<String> = None;
    let mut usage = TokenUsage::default();
    let mut first_delta_ms: Option<u64> = None;

    'stream: loop {
        let next_chunk = tokio::select! {
            _ = wait_cancelled(cancel_rx) => anyhow::bail!("cancelled"),
            chunk = byte_stream.next() => chunk,
        };

        let Some(chunk_res) = next_chunk else {
            break;
        };
        let bytes = chunk_res.context("error reading OpenRouter SSE stream")?;
        let text = String::from_utf8_lossy(&bytes);
        line_buf.push_str(&text);

        while let Some(pos) = line_buf.find('\n') {
            let line = line_buf[..pos].trim_end_matches('\r').to_string();
            line_buf.drain(..=pos);

            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                break 'stream;
            }

            let Ok(parsed) = serde_json::from_str::<StreamChunk>(data) else {
                continue;
            };
            if let Some(err) = parsed.error
                && let Some(msg) = err.message
            {
                anyhow::bail!("OpenRouter stream error: {msg}");
            }

            if let Some(u) = parsed.usage {
                usage.prompt_tokens = u.prompt_tokens;
                usage.completion_tokens = u.completion_tokens;
                usage.total_tokens = u.total_tokens;
                if let Some(details) = u.prompt_tokens_details {
                    usage.cached_tokens = details.cached_tokens;
                }
                if let Some(c) = u.cost {
                    usage.cost_usd = c;
                }
            }

            for choice in parsed.choices {
                if let Some(reason) = choice.finish_reason {
                    finish_reason = Some(reason);
                }
                if let Some(delta) = choice.delta {
                    if let Some(details) = delta.reasoning_details.as_deref() {
                        reasoning_details.push(details);
                    }
                    let reasoning_txt = delta
                        .reasoning
                        .as_deref()
                        .or(delta.reasoning_content.as_deref())
                        .filter(|txt| !txt.is_empty());
                    let details_txt = if reasoning_txt.is_none() {
                        delta
                            .reasoning_details
                            .as_deref()
                            .map(|details| {
                                details
                                    .iter()
                                    .filter_map(|detail| {
                                        detail
                                            .get("text")
                                            .and_then(Value::as_str)
                                            .or_else(|| {
                                                detail.get("summary").and_then(Value::as_str)
                                            })
                                            .filter(|txt| !txt.is_empty())
                                    })
                                    .collect::<Vec<_>>()
                                    .join("")
                            })
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    if let Some(txt) = reasoning_txt {
                        if first_delta_ms.is_none() {
                            first_delta_ms = Some(request_started.elapsed().as_millis() as u64);
                        }
                        reasoning_buf.push_str(txt);
                        on_reasoning_delta(txt);
                    } else if !details_txt.is_empty() {
                        if first_delta_ms.is_none() {
                            first_delta_ms = Some(request_started.elapsed().as_millis() as u64);
                        }
                        on_reasoning_delta(&details_txt);
                    }
                    if let Some(txt) = delta.content
                        && !txt.is_empty()
                    {
                        if first_delta_ms.is_none() {
                            first_delta_ms = Some(request_started.elapsed().as_millis() as u64);
                        }
                        on_text_delta(&txt);
                        content_buf.push_str(&txt);
                    }
                    if let Some(tcs) = delta.tool_calls {
                        if first_delta_ms.is_none() && !tcs.is_empty() {
                            first_delta_ms = Some(request_started.elapsed().as_millis() as u64);
                        }
                        for tc in tcs {
                            let entry = tool_acc.entry(tc.index).or_insert_with(|| ToolCall {
                                id: String::new(),
                                kind: tc.kind.clone().unwrap_or_else(|| "function".to_string()),
                                function: ToolCallFunction {
                                    name: String::new(),
                                    arguments: String::new(),
                                },
                            });
                            if let Some(id) = tc.id
                                && !id.is_empty()
                            {
                                entry.id = id;
                            }
                            if let Some(k) = tc.kind
                                && !k.is_empty()
                            {
                                entry.kind = k;
                            }
                            if let Some(func) = tc.function {
                                if let Some(name) = func.name {
                                    entry.function.name.push_str(&name);
                                }
                                if let Some(args) = func.arguments {
                                    entry.function.arguments.push_str(&args);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let tool_calls: Vec<ToolCall> = tool_acc
        .into_values()
        .filter(|tc| !tc.function.name.is_empty())
        .collect();

    let stream_completed_ms = request_started.elapsed().as_millis() as u64;
    Ok(CompletionResult {
        content: if content_buf.is_empty() {
            None
        } else {
            Some(content_buf)
        },
        tool_calls,
        reasoning: if reasoning_buf.is_empty() {
            None
        } else {
            Some(reasoning_buf)
        },
        reasoning_details: reasoning_details.finish(),
        finish_reason,
        usage,
        headers_ms,
        first_delta_ms,
        stream_completed_ms,
    })
}

#[derive(Debug, Deserialize)]
struct NonStreamResponse {
    #[serde(default)]
    choices: Vec<NonStreamChoice>,
}

#[derive(Debug, Deserialize)]
struct NonStreamChoice {
    #[serde(default)]
    message: Option<NonStreamMessage>,
}

#[derive(Debug, Deserialize)]
struct NonStreamMessage {
    #[serde(default)]
    content: Option<String>,
}

pub async fn complete_short_text(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    system_prompt: &str,
    user_prompt: &str,
) -> Result<String> {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let body = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system_prompt },
            { "role": "user", "content": user_prompt }
        ],
        "stream": false,
        "max_tokens": 48,
        "temperature": 0.2
    });

    let resp = client
        .post(&url)
        .header("Authorization", format!("Bearer {api_key}"))
        .header("HTTP-Referer", "https://github.com/WalkerJH/topo-code")
        .header("X-Title", "Topo Code")
        .timeout(std::time::Duration::from_secs(15))
        .json(&body)
        .send()
        .await
        .context("failed to send summary completion request")?;

    let status = resp.status();
    if !status.is_success() {
        let err_body = resp.text().await.unwrap_or_default();
        anyhow::bail!("OpenRouter summary API error ({status}): {err_body}");
    }

    let parsed: NonStreamResponse = resp
        .json()
        .await
        .context("failed to parse summary completion response")?;
    let text = parsed
        .choices
        .into_iter()
        .next()
        .and_then(|c| c.message)
        .and_then(|m| m.content)
        .unwrap_or_default();
    Ok(text)
}

async fn wait_cancelled(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    while cancel_rx.changed().await.is_ok() {
        if *cancel_rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await
}

#[derive(Debug, Deserialize)]
struct OpenRouterModelsResponse {
    #[serde(default)]
    data: Vec<OpenRouterModelItem>,
}

#[derive(Debug, Deserialize)]
struct OpenRouterModelItem {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    context_length: Option<u32>,
    #[serde(default)]
    supported_parameters: Option<Vec<String>>,
    #[serde(default)]
    pricing: Option<OpenRouterPricing>,
    #[serde(default)]
    reasoning: Option<ModelReasoning>,
}

#[derive(Debug, Deserialize)]
struct OpenRouterPricing {
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    completion: Option<String>,
}

fn parse_per_1m_usd(raw: Option<&str>) -> Option<f64> {
    let val: f64 = raw?.trim().parse().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    Some(val * 1_000_000.0)
}

pub async fn fetch_models(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<ModelInfo>> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut req = client
        .get(&url)
        .header("HTTP-Referer", "https://github.com/WalkerJH/topo-code")
        .header("X-Title", "Topo Code");
    if let Some(key) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("Authorization", format!("Bearer {key}"));
    }

    let resp = req
        .send()
        .await
        .context("failed to fetch OpenRouter models")?;
    let status = resp.status();
    if !status.is_success() {
        let err_body = resp.text().await.unwrap_or_default();
        anyhow::bail!("OpenRouter models API error ({status}): {err_body}");
    }

    let parsed: OpenRouterModelsResponse = resp
        .json()
        .await
        .context("failed to parse OpenRouter models response")?;

    let mut models: Vec<ModelInfo> = parsed
        .data
        .into_iter()
        .map(|item| {
            let supports_tools = item
                .supported_parameters
                .as_ref()
                .map(|params| params.iter().any(|p| p == "tools"))
                .unwrap_or(true);
            let pricing = item.pricing.and_then(|p| {
                let prompt_per_1m_usd = parse_per_1m_usd(p.prompt.as_deref());
                let completion_per_1m_usd = parse_per_1m_usd(p.completion.as_deref());
                if prompt_per_1m_usd.is_none() && completion_per_1m_usd.is_none() {
                    None
                } else {
                    Some(ModelPricing {
                        prompt_per_1m_usd,
                        completion_per_1m_usd,
                    })
                }
            });

            ModelInfo {
                name: item.name.unwrap_or_else(|| item.id.clone()),
                id: item.id,
                provider: "openrouter".to_string(),
                context_length: item.context_length,
                supports_tools,
                pricing,
                reasoning: item.reasoning,
            }
        })
        .collect();

    models.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    fn spawn_stream_server(
        body: Option<String>,
    ) -> (String, mpsc::Sender<()>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut buf = [0u8; 4096];
            let mut req = Vec::new();
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => req.extend_from_slice(&buf[..n]),
                    Err(_) => break,
                }
            }
            let mut response = String::from(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
            );
            if let Some(body) = body {
                response.push_str(&format!("{:x}\r\n{}\r\n", body.len(), body));
            }
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
            // Keep the connection open without the terminating chunk so the
            // stream only completes if the client honors the [DONE] sentinel.
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
            let _ = stream.write_all(b"0\r\n\r\n");
        });
        (format!("http://{addr}"), release_tx, handle)
    }

    #[tokio::test]
    async fn stream_stops_at_done_even_if_connection_stays_open() {
        let (base_url, release, handle) = spawn_stream_server(Some(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\ndata: [DONE]\n\n"
                .to_string(),
        ));
        let client = reqwest::Client::new();
        let messages = vec![ChatMessage::user("hi")];
        let tools = json!([]);
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut text = String::new();

        let res = tokio::time::timeout(
            Duration::from_secs(2),
            stream_chat_completion(
                &client,
                &base_url,
                "test-key",
                "test/model",
                &messages,
                &tools,
                None,
                &mut cancel_rx,
                |delta| text.push_str(delta),
                |_| {},
            ),
        )
        .await;
        let _ = release.send(());
        let _ = handle.join();

        let completion = res
            .expect("stream should terminate at [DONE] without waiting for EOF")
            .unwrap();
        assert_eq!(completion.content.as_deref(), Some("hello"));
        assert_eq!(text, "hello");
    }

    #[tokio::test]
    async fn stream_captures_and_merges_reasoning_details_for_replay() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"Need to \",",
            "\"reasoning_details\":[{\"type\":\"reasoning.text\",\"text\":\"Need to \",",
            "\"index\":0,\"format\":\"deepseek-v4\",\"signature\":null}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"check files.\",",
            "\"reasoning_details\":[{\"type\":\"reasoning.text\",\"text\":\"check files.\",",
            "\"index\":0,\"signature\":\"sig-1\"}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_details\":[]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,",
            "\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read\",",
            "\"arguments\":\"{\\\"path\\\":\\\"a\\\"}\"}}]}}]}\n\n",
            "data: [DONE]\n\n"
        )
        .to_string();
        let (base_url, release, handle) = spawn_stream_server(Some(body));
        let client = reqwest::Client::new();
        let messages = vec![ChatMessage::user("hi")];
        let tools = json!([]);
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut reasoning_deltas = String::new();

        let completion = stream_chat_completion(
            &client,
            &base_url,
            "test-key",
            "test/model",
            &messages,
            &tools,
            None,
            &mut cancel_rx,
            |_| {},
            |delta| reasoning_deltas.push_str(delta),
        )
        .await
        .unwrap();
        let _ = release.send(());
        let _ = handle.join();

        assert_eq!(
            completion.reasoning.as_deref(),
            Some("Need to check files.")
        );
        assert_eq!(reasoning_deltas, "Need to check files.");
        let details = completion
            .reasoning_details
            .expect("reasoning_details should be captured");
        assert_eq!(details.len(), 1);
        assert_eq!(details[0]["type"], "reasoning.text");
        assert_eq!(details[0]["text"], "Need to check files.");
        assert_eq!(details[0]["index"], 0);
        assert_eq!(details[0]["format"], "deepseek-v4");
        assert_eq!(details[0]["signature"], "sig-1");
    }

    #[tokio::test]
    async fn empty_reasoning_details_are_preserved_and_replayed() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"short thought\",",
            "\"reasoning_details\":[]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,",
            "\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read\",",
            "\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: [DONE]\n\n"
        )
        .to_string();
        let (base_url, release, handle) = spawn_stream_server(Some(body));
        let client = reqwest::Client::new();
        let messages = vec![ChatMessage::user("hi")];
        let tools = json!([]);
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);

        let completion = stream_chat_completion(
            &client,
            &base_url,
            "test-key",
            "test/model",
            &messages,
            &tools,
            None,
            &mut cancel_rx,
            |_| {},
            |_| {},
        )
        .await
        .unwrap();
        let _ = release.send(());
        let _ = handle.join();

        assert_eq!(completion.reasoning.as_deref(), Some("short thought"));
        assert_eq!(completion.reasoning_details, Some(vec![]));

        let assistant = ChatMessage::assistant_with_reasoning(
            completion.content,
            Some(completion.tool_calls),
            completion.reasoning,
            completion.reasoning_details,
        );
        let value = serde_json::to_value(&assistant).unwrap();
        assert_eq!(value["reasoning"], "short thought");
        assert_eq!(value["reasoning_details"], json!([]));
    }

    #[tokio::test]
    async fn assistant_reasoning_is_replayed_in_outgoing_request() {
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (request_tx, request_rx) = mpsc::channel::<String>();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let mut req = Vec::new();
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
            }
            let header_end = req
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map(|i| i + 4)
                .unwrap_or(req.len());
            let headers = String::from_utf8_lossy(&req[..header_end]).to_ascii_lowercase();
            let content_length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            while req.len() < header_end + content_length {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
            }
            let body = String::from_utf8_lossy(&req[header_end..]).to_string();
            let _ = request_tx.send(body);

            let sse = "data: [DONE]\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
                sse.len(),
                sse
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        });

        let tool_calls = vec![ToolCall {
            id: "call_1".to_string(),
            kind: "function".to_string(),
            function: ToolCallFunction {
                name: "read".to_string(),
                arguments: "{\"path\":\"src/lib.rs\"}".to_string(),
            },
        }];
        let reasoning_details = vec![json!({
            "type": "reasoning.text",
            "text": "Need to inspect the file.",
            "index": 0,
            "format": "deepseek-v4",
            "signature": "sig-1"
        })];
        let messages = vec![
            ChatMessage::user("hi"),
            ChatMessage::assistant_with_reasoning(
                None,
                Some(tool_calls),
                Some("Need to inspect the file.".to_string()),
                Some(reasoning_details),
            ),
            ChatMessage::tool_result("call_1", "contents"),
        ];
        let client = reqwest::Client::new();
        let tools = json!([]);
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);

        let _ = stream_chat_completion(
            &client,
            &format!("http://{addr}"),
            "test-key",
            "test/model",
            &messages,
            &tools,
            None,
            &mut cancel_rx,
            |_| {},
            |_| {},
        )
        .await
        .unwrap();
        let request = request_rx.recv().unwrap();
        let _ = handle.join();

        let payload: Value = serde_json::from_str(&request).unwrap();
        assert_eq!(payload["verbosity"], json!("low"));
        let assistant = &payload["messages"][1];
        assert_eq!(assistant["role"], "assistant");
        assert_eq!(assistant["reasoning"], "Need to inspect the file.");
        assert_eq!(
            assistant["reasoning_details"][0]["signature"],
            json!("sig-1")
        );
        assert_eq!(
            assistant["reasoning_details"][0]["text"],
            json!("Need to inspect the file.")
        );
        assert_eq!(assistant["tool_calls"][0]["id"], json!("call_1"));
        let tool_message = &payload["messages"][2];
        assert_eq!(tool_message["role"], json!("tool"));
        assert_eq!(tool_message["content"], json!("contents"));
        assert!(
            tool_message.get("name").is_none(),
            "tool messages must not include nonstandard name: {tool_message}"
        );
    }

    #[tokio::test]
    async fn fetch_models_parses_reasoning_variants() {
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let mut req = Vec::new();
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = std::io::Read::read(&mut stream, &mut buf).unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
            }
            let body = r#"{
                "data": [
                    {
                        "id": "deepseek/deepseek-v4-flash-0731",
                        "name": "DeepSeek V4 Flash",
                        "context_length": 1048576,
                        "supported_parameters": ["tools", "reasoning", "reasoning_effort"],
                        "reasoning": {
                            "mandatory": false,
                            "default_enabled": true,
                            "supported_efforts": ["max", "high", "low", "none"],
                            "default_effort": "high"
                        }
                    },
                    {
                        "id": "openai/gpt-4.1",
                        "name": "GPT-4.1",
                        "supported_parameters": ["tools"]
                    }
                ]
            }"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
        });

        let client = reqwest::Client::new();
        let models = fetch_models(&client, &format!("http://{addr}"), None)
            .await
            .unwrap();
        let _ = handle.join();

        assert_eq!(models.len(), 2);
        let deepseek = models
            .iter()
            .find(|m| m.id == "deepseek/deepseek-v4-flash-0731")
            .unwrap();
        let reasoning = deepseek.reasoning.as_ref().expect("reasoning metadata");
        assert_eq!(
            reasoning.supported_efforts.as_deref(),
            Some(
                ["max", "high", "low", "none"]
                    .map(str::to_string)
                    .as_slice()
            )
        );
        assert_eq!(reasoning.default_effort.as_deref(), Some("high"));
        assert_eq!(reasoning.default_enabled, Some(true));
        assert_eq!(reasoning.mandatory, Some(false));

        let gpt = models.iter().find(|m| m.id == "openai/gpt-4.1").unwrap();
        assert!(gpt.reasoning.is_none());
    }

    #[tokio::test]
    async fn stream_times_out_when_provider_never_responds() {
        let (base_url, release, handle) = spawn_stream_server(None);
        let client = reqwest::Client::new();
        let messages = vec![ChatMessage::user("hi")];
        let tools = json!([]);
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);

        let res = stream_chat_completion_with_timeout(
            Duration::from_millis(150),
            &client,
            &base_url,
            "test-key",
            "test/model",
            &messages,
            &tools,
            None,
            &mut cancel_rx,
            |_| {},
            |_| {},
        )
        .await;
        let _ = release.send(());
        let _ = handle.join();

        let err = res.expect_err("stalled stream should fail with a timeout");
        assert!(
            err.to_string().contains("timed out"),
            "unexpected error: {err:#}"
        );
    }
}
