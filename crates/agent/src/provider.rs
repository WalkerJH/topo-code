use crate::openrouter::{self, CompletionResult};
use crate::types::{ChatMessage, ModelInfo};
use anyhow::Result;
use serde_json::Value;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    OpenRouter,
}

impl ProviderKind {
    pub fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_lowercase().as_str() {
            "" | "openrouter" => Ok(Self::OpenRouter),
            other => anyhow::bail!("unsupported provider '{other}'"),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OpenRouter => "openrouter",
        }
    }
}

pub async fn fetch_models(
    provider: ProviderKind,
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<ModelInfo>> {
    match provider {
        ProviderKind::OpenRouter => openrouter::fetch_models(client, base_url, api_key).await,
    }
}

pub fn build_chat_request_body(
    provider: ProviderKind,
    base_url: &str,
    model: &str,
    messages: &[ChatMessage],
    tools: &Value,
    reasoning_effort: Option<&str>,
) -> Result<Vec<u8>> {
    match provider {
        ProviderKind::OpenRouter => {
            openrouter::build_chat_request_body(base_url, model, messages, tools, reasoning_effort)
        }
    }
}

pub async fn stream_chat_completion_with_body<F, R>(
    provider: ProviderKind,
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
    match provider {
        ProviderKind::OpenRouter => {
            openrouter::stream_chat_completion_with_body(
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
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn stream_chat_completion<F, R>(
    provider: ProviderKind,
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
    match provider {
        ProviderKind::OpenRouter => {
            openrouter::stream_chat_completion(
                client,
                base_url,
                api_key,
                model,
                messages,
                tools,
                reasoning_effort,
                cancel_rx,
                on_text_delta,
                on_reasoning_delta,
            )
            .await
        }
    }
}

pub async fn complete_short_text(
    provider: ProviderKind,
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    system_prompt: &str,
    user_prompt: &str,
) -> Result<String> {
    match provider {
        ProviderKind::OpenRouter => {
            openrouter::complete_short_text(
                client,
                base_url,
                api_key,
                model,
                system_prompt,
                user_prompt,
            )
            .await
        }
    }
}
