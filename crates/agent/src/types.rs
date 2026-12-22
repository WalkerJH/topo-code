use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    pub repo: PathBuf,
    pub model: String,
    pub model_provider_id: Option<String>,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub max_turns: Option<usize>,
    pub reasoning_effort: Option<String>,
    pub client_send_at_ms: Option<i64>,
}

impl AgentConfig {
    pub fn resolve_api_key(&self) -> anyhow::Result<String> {
        if let Some(key) = self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(key.to_string());
        }
        std::env::var("OPENROUTER_API_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "OpenRouter API key not configured (pass api_key or set OPENROUTER_API_KEY)"
                )
            })
    }

    pub fn resolve_base_url(&self) -> String {
        self.base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("https://openrouter.ai/api/v1")
            .trim_end_matches('/')
            .to_string()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    /// Tokens occupying the model's context window after the latest request
    /// (not cumulative across the session).
    pub context_tokens: u64,
    pub cost_usd: f64,
}

impl TokenUsage {
    pub fn accumulate(&mut self, other: &TokenUsage) {
        self.prompt_tokens += other.prompt_tokens;
        self.cached_tokens += other.cached_tokens;
        self.completion_tokens += other.completion_tokens;
        self.total_tokens += other.total_tokens;
        self.cost_usd += other.cost_usd;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Idle,
    Running,
    Completed,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallFunction {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolCallFunction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_details: Option<Vec<Value>>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
            reasoning: None,
            reasoning_details: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
            reasoning: None,
            reasoning_details: None,
        }
    }

    pub fn assistant(content: Option<String>, tool_calls: Option<Vec<ToolCall>>) -> Self {
        Self::assistant_with_reasoning(content, tool_calls, None, None)
    }

    pub fn assistant_with_reasoning(
        content: Option<String>,
        tool_calls: Option<Vec<ToolCall>>,
        reasoning: Option<String>,
        reasoning_details: Option<Vec<Value>>,
    ) -> Self {
        Self {
            role: "assistant".to_string(),
            content,
            tool_calls: tool_calls.filter(|v| !v.is_empty()),
            tool_call_id: None,
            reasoning,
            reasoning_details,
        }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: "tool".to_string(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
            reasoning: None,
            reasoning_details: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    SessionStarted {
        session_id: String,
        model: String,
    },
    SessionSummaryUpdated {
        session_id: String,
        summary: String,
    },
    TurnStarted {
        session_id: String,
        turn: usize,
    },
    AssistantReasoningDelta {
        session_id: String,
        text: String,
    },
    AssistantDelta {
        session_id: String,
        text: String,
    },
    ToolCallStarted {
        session_id: String,
        id: String,
        name: String,
        arguments: String,
    },
    ToolCallCompleted {
        session_id: String,
        id: String,
        name: String,
        output: String,
        is_error: bool,
        duration_ms: u64,
    },
    UsageUpdated {
        session_id: String,
        turn_usage: TokenUsage,
        session_usage: TokenUsage,
    },
    TurnCompleted {
        session_id: String,
        turn: usize,
        finish_reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timings: Option<TurnTimings>,
    },
    TimingsUpdated {
        session_id: String,
        timings: PromptTimings,
    },
    StatusChanged {
        session_id: String,
        status: AgentStatus,
        message: Option<String>,
    },
}

impl AgentEvent {
    pub fn session_id(&self) -> &str {
        match self {
            AgentEvent::SessionStarted { session_id, .. }
            | AgentEvent::SessionSummaryUpdated { session_id, .. }
            | AgentEvent::TurnStarted { session_id, .. }
            | AgentEvent::AssistantReasoningDelta { session_id, .. }
            | AgentEvent::AssistantDelta { session_id, .. }
            | AgentEvent::ToolCallStarted { session_id, .. }
            | AgentEvent::ToolCallCompleted { session_id, .. }
            | AgentEvent::UsageUpdated { session_id, .. }
            | AgentEvent::TurnCompleted { session_id, .. }
            | AgentEvent::TimingsUpdated { session_id, .. }
            | AgentEvent::StatusChanged { session_id, .. } => session_id,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnTimings {
    pub turn: usize,
    pub started_at_ms: i64,
    pub started_elapsed_ms: u64,
    pub llm_request_sent_ms: Option<u64>,
    pub llm_headers_ms: Option<u64>,
    pub first_delta_ms: Option<u64>,
    pub llm_stream_completed_ms: Option<u64>,
    pub tools_ms: Option<u64>,
    pub completed_ms: u64,
    pub completed_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptTimings {
    pub prompt_index: usize,
    pub client_send_at_ms: Option<i64>,
    pub server_received_at_ms: i64,
    pub auth_resolved_ms: Option<u64>,
    pub turns: Vec<TurnTimings>,
}

/// Optional anchor metadata for a Pinned Task. All fields are nullable so that
/// unpinned (Non-Pinned) Tasks store no anchor at all.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskAnchor {
    pub surface: Option<String>,
    pub file: Option<String>,
    pub line_start: Option<usize>,
    pub line_end: Option<usize>,
    pub symbol: Option<String>,
}

/// Deterministic receipt derived from successful `edit` / `write` tool calls in a
/// Task transcript. See `crate::receipt` for the exact counting rules.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeReceipt {
    pub files: usize,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub session_id: String,
    pub summary: Option<String>,
    pub status: AgentStatus,
    pub model: String,
    pub reasoning_effort: Option<String>,
    pub messages: Vec<ChatMessage>,
    pub usage: TokenUsage,
    pub turn: usize,
    pub last_error: Option<String>,
    #[serde(default)]
    pub timings: Vec<PromptTimings>,
    /// Flat anchor metadata (null for unpinned Tasks).
    pub surface: Option<String>,
    pub file: Option<String>,
    pub line_start: Option<usize>,
    pub line_end: Option<usize>,
    pub symbol: Option<String>,
    pub resolved_at: Option<i64>,
    pub scope_receipt: Option<ScopeReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionListItem {
    pub session_id: String,
    pub summary: String,
    pub repo: String,
    pub model: String,
    pub status: AgentStatus,
    pub turn: usize,
    pub usage: TokenUsage,
    pub created_at: i64,
    pub updated_at: i64,
    pub surface: Option<String>,
    pub file: Option<String>,
    pub line_start: Option<usize>,
    pub line_end: Option<usize>,
    pub symbol: Option<String>,
    pub resolved_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPricing {
    pub prompt_per_1m_usd: Option<f64>,
    pub completion_per_1m_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelReasoning {
    pub supported_efforts: Option<Vec<String>>,
    pub default_effort: Option<String>,
    pub default_enabled: Option<bool>,
    pub mandatory: Option<bool>,
    pub supports_max_tokens: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub context_length: Option<u32>,
    pub supports_tools: bool,
    pub pricing: Option<ModelPricing>,
    pub reasoning: Option<ModelReasoning>,
}
