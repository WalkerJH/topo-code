use crate::types::{ChatMessage, ModelInfo, ModelPricing, TokenUsage, ToolCall, ToolCallFunction};
use anyhow::{Context, Result};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Instant;
use tokio::sync::watch;

pub struct CompletionResult {
    pub content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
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
    tool_calls: Option<Vec<StreamToolCallDelta>>,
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
struct StreamUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
    #[serde(default)]
    cost: Option<f64>,
}

pub async fn stream_chat_completion<F, R>(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    messages: &[ChatMessage],
    tools: &Value,
    cancel_rx: &mut watch::Receiver<bool>,
    mut on_text_delta: F,
    mut on_reasoning_delta: R,
) -> Result<CompletionResult>
where
    F: FnMut(&str),
    R: FnMut(&str),
{
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let body = json!({
        "model": model,
        "messages": messages,
        "tools": tools,
        "stream": true,
        "stream_options": { "include_usage": true },
    });

    let request_started = Instant::now();
    let resp = tokio::select! {
        _ = wait_cancelled(cancel_rx) => anyhow::bail!("cancelled"),
        res = client
            .post(&url)
            .header("Authorization", format!("Bearer {api_key}"))
            .header("HTTP-Referer", "https://github.com/topos-dev/topos")
            .header("X-Title", "Topo Code")
            .json(&body)
            .send() => res.context("failed to send OpenRouter request")?,
    };
    let headers_ms = request_started.elapsed().as_millis() as u64;

    let status = resp.status();
    if !status.is_success() {
        let err_body = resp.text().await.unwrap_or_default();
        anyhow::bail!("OpenRouter API error ({status}): {err_body}");
    }

    let mut byte_stream = resp.bytes_stream();
    let mut line_buf = String::new();
    let mut content_buf = String::new();
    let mut tool_acc: BTreeMap<usize, ToolCall> = BTreeMap::new();
    let mut finish_reason: Option<String> = None;
    let mut usage = TokenUsage::default();
    let mut first_delta_ms: Option<u64> = None;

    loop {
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
                break;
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
                if let Some(c) = u.cost {
                    usage.cost_usd = c;
                }
            }

            for choice in parsed.choices {
                if let Some(reason) = choice.finish_reason {
                    finish_reason = Some(reason);
                }
                if let Some(delta) = choice.delta {
                    let reasoning_txt = delta
                        .reasoning
                        .as_deref()
                        .or(delta.reasoning_content.as_deref());
                    if let Some(txt) = reasoning_txt
                        && !txt.is_empty()
                    {
                        if first_delta_ms.is_none() {
                            first_delta_ms = Some(request_started.elapsed().as_millis() as u64);
                        }
                        on_reasoning_delta(txt);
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
        .header("HTTP-Referer", "https://github.com/topos-dev/topos")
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
        .header("HTTP-Referer", "https://github.com/topos-dev/topos")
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
            }
        })
        .collect();

    models.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(models)
}
