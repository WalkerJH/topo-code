use crate::checkpoint::GitCheckpoint;
use crate::output_artifacts::OutputArtifacts;
use crate::types::{AgentStatus, ChatMessage, PromptTimings, TokenUsage};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const SETTING_SUMMARY_MODEL: &str = "summary_model";

#[derive(Debug, Clone)]
pub struct PersistedSessionSummary {
    pub session_id: String,
    pub repo: String,
    pub summary: Option<String>,
    pub model: String,
    pub status: AgentStatus,
    pub checkpoint: Option<GitCheckpoint>,
    pub usage: TokenUsage,
    pub turn: usize,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct PersistedSessionMeta<'a> {
    pub session_id: &'a str,
    pub repo: &'a str,
    pub summary: Option<&'a str>,
    pub model: &'a str,
    pub status: AgentStatus,
    pub checkpoint: Option<&'a GitCheckpoint>,
    pub usage: &'a TokenUsage,
    pub turn: usize,
    pub last_error: Option<&'a str>,
    pub timings: &'a [PromptTimings],
    pub max_turns: Option<usize>,
    pub model_provider_id: Option<&'a str>,
    pub reasoning_effort: Option<&'a str>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct PersistedSessionRecord {
    pub session_id: String,
    pub repo: String,
    pub summary: Option<String>,
    pub model: String,
    pub status: AgentStatus,
    pub checkpoint: Option<GitCheckpoint>,
    pub messages: Vec<ChatMessage>,
    pub usage: TokenUsage,
    pub turn: usize,
    pub last_error: Option<String>,
    pub timings: Vec<PromptTimings>,
    pub max_turns: Option<usize>,
    pub model_provider_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

pub const DEFAULT_OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProviderView {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub has_api_key: bool,
    pub api_key_preview: Option<String>,
    pub base_url: Option<String>,
    pub default_model: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub is_active: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertModelProviderInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: Option<bool>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub activate: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct ResolvedProviderAuth {
    pub model_provider_id: Option<String>,
    pub provider: String,
    pub api_key: String,
    pub base_url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchProviderConfig {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub max_results: Option<usize>,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchProviderView {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub has_api_key: bool,
    pub api_key_preview: Option<String>,
    pub base_url: Option<String>,
    pub config: SearchProviderConfig,
    pub is_active: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertSearchProviderInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: Option<bool>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub config: Option<SearchProviderConfig>,
    #[serde(default)]
    pub activate: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct ResolvedSearchProvider {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub api_key: String,
    pub base_url: String,
    pub config: SearchProviderConfig,
}

#[derive(Debug, Clone)]
struct SearchProviderRow {
    id: String,
    name: String,
    provider: String,
    api_key: Option<String>,
    base_url: Option<String>,
    config_json: String,
    is_active: bool,
    created_at: i64,
    updated_at: i64,
}

impl SearchProviderRow {
    fn into_view(self) -> SearchProviderView {
        let trimmed_key = self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let has_api_key = trimmed_key.is_some();
        let api_key_preview = trimmed_key.map(mask_api_key);
        let config: SearchProviderConfig =
            serde_json::from_str(&self.config_json).unwrap_or_default();

        SearchProviderView {
            id: self.id,
            name: self.name,
            provider: self.provider,
            has_api_key,
            api_key_preview,
            base_url: self.base_url,
            config,
            is_active: self.is_active,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

#[derive(Debug, Clone)]
struct ModelProviderRow {
    id: String,
    name: String,
    provider: String,
    api_key: Option<String>,
    base_url: Option<String>,
    default_model: Option<String>,
    default_reasoning_effort: Option<String>,
    is_active: bool,
    created_at: i64,
    updated_at: i64,
}

impl ModelProviderRow {
    fn into_view(self) -> ModelProviderView {
        let trimmed_key = self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let has_api_key = trimmed_key.is_some();
        let api_key_preview = trimmed_key.map(mask_api_key);

        ModelProviderView {
            id: self.id,
            name: self.name,
            provider: self.provider,
            has_api_key,
            api_key_preview,
            base_url: self.base_url,
            default_model: self.default_model,
            default_reasoning_effort: self.default_reasoning_effort,
            is_active: self.is_active,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

pub fn mask_api_key(key: &str) -> String {
    let trimmed = key.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 10 {
        return "••••".to_string();
    }
    let prefix: String = chars.iter().take(6).collect();
    let suffix: String = chars.iter().skip(chars.len() - 4).collect();
    format!("{prefix}...{suffix}")
}

pub fn env_openrouter_key_available() -> bool {
    std::env::var("OPENROUTER_API_KEY")
        .ok()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

pub fn default_db_path() -> PathBuf {
    if let Ok(p) = std::env::var("TOPO_CODE_DB_PATH")
        && !p.trim().is_empty()
    {
        return PathBuf::from(p.trim());
    }
    if let Some(base) = dirs::data_local_dir() {
        return base.join("topo-code").join("topo-code.db");
    }
    if let Some(home) = dirs::home_dir() {
        return home.join(".topo-code").join("topo-code.db");
    }
    PathBuf::from(".topo-code").join("topo-code.db")
}

pub struct Store {
    conn: Arc<Mutex<Connection>>,
    db_path: PathBuf,
}

impl Store {
    pub fn open_default() -> Result<Self> {
        Self::open(&default_db_path())
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn output_artifacts(&self, session_id: &str) -> OutputArtifacts {
        let root = self
            .db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join("topo-code-outputs");
        OutputArtifacts::for_session(&root, session_id)
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create db dir {}", parent.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }

        let conn = Connection::open(path)
            .with_context(|| format!("failed to open sqlite db {}", path.display()))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if path.exists() {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            }
        }

        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA busy_timeout = 5000;
            PRAGMA foreign_keys = ON;
            CREATE TABLE IF NOT EXISTS model_providers (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                provider TEXT NOT NULL DEFAULT 'openrouter',
                api_key TEXT,
                base_url TEXT,
                default_model TEXT,
                default_reasoning_effort TEXT,
                is_active INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_model_providers_active
                ON model_providers (is_active);

            CREATE TABLE IF NOT EXISTS search_providers (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                provider TEXT NOT NULL,
                api_key TEXT,
                base_url TEXT,
                config_json TEXT NOT NULL DEFAULT '{}',
                is_active INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_search_providers_active
                ON search_providers (is_active);

            CREATE TABLE IF NOT EXISTS app_settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS agent_sessions (
                session_id TEXT PRIMARY KEY,
                repo TEXT NOT NULL,
                summary TEXT,
                model TEXT NOT NULL,
                status TEXT NOT NULL,
                checkpoint_json TEXT,
                usage_json TEXT NOT NULL,
                turn INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                timings_json TEXT NOT NULL,
                max_turns INTEGER,
                model_provider_id TEXT REFERENCES model_providers(id) ON DELETE SET NULL,
                reasoning_effort TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_agent_sessions_repo_updated
                ON agent_sessions (repo, updated_at DESC);

            CREATE TABLE IF NOT EXISTS session_messages (
                session_id TEXT NOT NULL REFERENCES agent_sessions(session_id) ON DELETE CASCADE,
                msg_index INTEGER NOT NULL,
                payload_json TEXT NOT NULL,
                PRIMARY KEY (session_id, msg_index)
            );
            ",
        )
        .context("failed to initialize store schema")?;

        // Migration for databases created before reasoning_effort was persisted.
        let _ = conn.execute(
            "ALTER TABLE agent_sessions ADD COLUMN reasoning_effort TEXT",
            [],
        );

        // Migration for databases created before the provider reasoning effort default was persisted.
        let _ = conn.execute(
            "ALTER TABLE model_providers ADD COLUMN default_reasoning_effort TEXT",
            [],
        );

        // Drop the legacy FTS5 output index tables. Large tool outputs are now
        // stored as plain session-scoped files inspected with `read`/`grep`.
        conn.execute_batch(
            "
            DROP TABLE IF EXISTS output_chunks;
            DROP TABLE IF EXISTS output_sources;
            DROP TABLE IF EXISTS output_chunks_porter;
            DROP TABLE IF EXISTS output_chunks_trigram;
            ",
        )
        .context("failed to remove legacy output store schema")?;

        // Remove search providers that are no longer supported.
        conn.execute(
            "DELETE FROM search_providers WHERE provider NOT IN ('exa', 'openrouter', 'tinyfish')",
            [],
        )
        .context("failed to prune unsupported search providers")?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: path.to_path_buf(),
        })
    }

    pub fn list_model_providers(&self) -> Result<Vec<ModelProviderView>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT id, name, provider, api_key, base_url, default_model, default_reasoning_effort, is_active, created_at, updated_at
             FROM model_providers
             ORDER BY is_active DESC, updated_at DESC, name ASC",
        )?;
        let rows = stmt.query_map([], map_model_provider_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?.into_view());
        }
        Ok(out)
    }

    pub fn upsert_model_provider(
        &self,
        input: UpsertModelProviderInput,
    ) -> Result<ModelProviderView> {
        let name = input.name.trim().to_string();
        if name.is_empty() {
            anyhow::bail!("model provider name cannot be empty");
        }

        let provider = input
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("openrouter")
            .to_lowercase();
        if provider != "openrouter" {
            anyhow::bail!(
                "unsupported provider '{provider}' (currently only 'openrouter' is supported)"
            );
        }

        let base_url = input
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_string());

        let default_model = input
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let now = unix_now();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let tx = conn.transaction()?;

        let target_id = if let Some(existing_id) =
            input.id.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let existing: Option<ModelProviderRow> = tx
                .query_row(
                    "SELECT id, name, provider, api_key, base_url, default_model, default_reasoning_effort, is_active, created_at, updated_at
                     FROM model_providers WHERE id = ?1",
                    params![existing_id],
                    map_model_provider_row,
                )
                .optional()?;
            let Some(existing) = existing else {
                anyhow::bail!("model provider '{existing_id}' not found");
            };

            let next_api_key = if input.clear_api_key == Some(true) {
                None
            } else if let Some(k) = input
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(k.to_string())
            } else {
                existing.api_key
            };

            let next_default_model = default_model.or(existing.default_model);

            if input.activate == Some(true) {
                tx.execute("UPDATE model_providers SET is_active = 0", [])?;
            }
            let next_active = if input.activate == Some(true) {
                1i64
            } else if existing.is_active {
                1i64
            } else {
                0i64
            };

            tx.execute(
                "UPDATE model_providers
                 SET name = ?1, provider = ?2, api_key = ?3, base_url = ?4, default_model = ?5, is_active = ?6, updated_at = ?7
                 WHERE id = ?8",
                params![
                    name,
                    provider,
                    next_api_key,
                    base_url,
                    next_default_model,
                    next_active,
                    now,
                    existing_id
                ],
            )?;
            existing_id.to_string()
        } else {
            let new_id = Uuid::new_v4().to_string();
            let count: i64 =
                tx.query_row("SELECT COUNT(*) FROM model_providers", [], |r| r.get(0))?;
            let should_activate = input.activate == Some(true) || count == 0;
            if should_activate {
                tx.execute("UPDATE model_providers SET is_active = 0", [])?;
            }
            let api_key = input
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            tx.execute(
                "INSERT INTO model_providers
                 (id, name, provider, api_key, base_url, default_model, is_active, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    new_id,
                    name,
                    provider,
                    api_key,
                    base_url,
                    default_model,
                    if should_activate { 1i64 } else { 0i64 },
                    now,
                    now
                ],
            )?;
            new_id
        };

        let saved = tx.query_row(
            "SELECT id, name, provider, api_key, base_url, default_model, default_reasoning_effort, is_active, created_at, updated_at
             FROM model_providers WHERE id = ?1",
            params![target_id],
            map_model_provider_row,
        )?;
        tx.commit()?;
        Ok(saved.into_view())
    }

    pub fn activate_model_provider(&self, id: &str) -> Result<ModelProviderView> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let tx = conn.transaction()?;

        let exists: Option<String> = tx
            .query_row(
                "SELECT id FROM model_providers WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            anyhow::bail!("model provider '{id}' not found");
        }

        tx.execute("UPDATE model_providers SET is_active = 0", [])?;
        tx.execute(
            "UPDATE model_providers SET is_active = 1, updated_at = ?1 WHERE id = ?2",
            params![unix_now(), id],
        )?;

        let row = tx.query_row(
            "SELECT id, name, provider, api_key, base_url, default_model, default_reasoning_effort, is_active, created_at, updated_at
             FROM model_providers WHERE id = ?1",
            params![id],
            map_model_provider_row,
        )?;
        tx.commit()?;
        Ok(row.into_view())
    }

    pub fn deactivate_model_providers(&self) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        conn.execute("UPDATE model_providers SET is_active = 0", [])?;
        Ok(())
    }

    pub fn delete_model_provider(&self, id: &str) -> Result<bool> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let tx = conn.transaction()?;

        let was_active: Option<i64> = tx
            .query_row(
                "SELECT is_active FROM model_providers WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(was_active) = was_active else {
            return Ok(false);
        };

        tx.execute("DELETE FROM model_providers WHERE id = ?1", params![id])?;

        if was_active != 0 {
            let next_id: Option<String> = tx
                .query_row(
                    "SELECT id FROM model_providers ORDER BY updated_at DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(nid) = next_id {
                tx.execute(
                    "UPDATE model_providers SET is_active = 1 WHERE id = ?1",
                    params![nid],
                )?;
            }
        }

        tx.commit()?;
        Ok(true)
    }

    pub fn update_model_provider_selection(
        &self,
        id: &str,
        model: &str,
        reasoning_effort: Option<&str>,
    ) -> Result<()> {
        let model = model.trim();
        if model.is_empty() {
            return Ok(());
        }
        let reasoning_effort = reasoning_effort
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        conn.execute(
            "UPDATE model_providers
             SET default_model = ?1, default_reasoning_effort = ?2, updated_at = ?3
             WHERE id = ?4",
            params![model, reasoning_effort, unix_now(), id],
        )?;
        Ok(())
    }

    pub fn resolve_auth(
        &self,
        model_provider_id: Option<&str>,
        api_key_override: Option<&str>,
        base_url_override: Option<&str>,
    ) -> Result<ResolvedProviderAuth> {
        let provider_row = self.load_target_model_provider(model_provider_id)?;

        let base_url = base_url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                provider_row
                    .as_ref()
                    .and_then(|p| p.base_url.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(DEFAULT_OPENROUTER_BASE_URL)
            .trim_end_matches('/')
            .to_string();

        let api_key = api_key_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                provider_row
                    .as_ref()
                    .and_then(|p| p.api_key.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .or_else(|| {
                std::env::var("OPENROUTER_API_KEY")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "OpenRouter API key not configured (save a model provider, pass api_key, or set OPENROUTER_API_KEY)"
                )
            })?;

        Ok(ResolvedProviderAuth {
            model_provider_id: provider_row.as_ref().map(|p| p.id.clone()),
            provider: provider_row
                .as_ref()
                .map(|p| p.provider.clone())
                .unwrap_or_else(|| "openrouter".to_string()),
            api_key,
            base_url,
        })
    }

    pub fn resolve_catalog_auth(
        &self,
        model_provider_id: Option<&str>,
    ) -> Result<(String, String, Option<String>)> {
        let provider_row = self.load_target_model_provider(model_provider_id)?;

        let provider = provider_row
            .as_ref()
            .map(|p| p.provider.clone())
            .unwrap_or_else(|| "openrouter".to_string());

        let base_url = provider_row
            .as_ref()
            .and_then(|p| p.base_url.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_OPENROUTER_BASE_URL)
            .trim_end_matches('/')
            .to_string();

        let api_key = provider_row
            .as_ref()
            .and_then(|p| p.api_key.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                std::env::var("OPENROUTER_API_KEY")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            });

        Ok((provider, base_url, api_key))
    }

    /// Resolves the catalog (provider, base_url, api_key) for a specific search
    /// provider by id. Falls back to per-provider env key and default base URL,
    /// mirroring `resolve_catalog_auth` but reading from `search_providers`.
    pub fn resolve_search_catalog_auth(
        &self,
        search_provider_id: &str,
    ) -> Result<(String, String, Option<String>)> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let row = conn
            .query_row(
                "SELECT id, name, provider, api_key, base_url, config_json, is_active, created_at, updated_at
                 FROM search_providers WHERE id = ?1",
                params![search_provider_id],
                map_search_provider_row,
            )
            .optional()?;
        let Some(row) = row else {
            anyhow::bail!("search provider '{search_provider_id}' not found");
        };

        let provider = row.provider;

        let base_url = row
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_search_base_url(&provider))
            .trim_end_matches('/')
            .to_string();

        let api_key = row
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| env_search_api_key(&provider));

        Ok((provider, base_url, api_key))
    }

    fn load_target_model_provider(
        &self,
        model_provider_id: Option<&str>,
    ) -> Result<Option<ModelProviderRow>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        if let Some(pid) = model_provider_id.map(str::trim).filter(|s| !s.is_empty()) {
            let row = conn
                .query_row(
                    "SELECT id, name, provider, api_key, base_url, default_model, default_reasoning_effort, is_active, created_at, updated_at
                     FROM model_providers WHERE id = ?1",
                    params![pid],
                    map_model_provider_row,
                )
                .optional()?;
            if row.is_none() {
                anyhow::bail!("model provider '{pid}' not found");
            }
            return Ok(row);
        }

        let row = conn
            .query_row(
                "SELECT id, name, provider, api_key, base_url, default_model, default_reasoning_effort, is_active, created_at, updated_at
                 FROM model_providers WHERE is_active = 1 LIMIT 1",
                [],
                map_model_provider_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_search_providers(&self) -> Result<Vec<SearchProviderView>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT id, name, provider, api_key, base_url, config_json, is_active, created_at, updated_at
             FROM search_providers
             ORDER BY is_active DESC, updated_at DESC, name ASC",
        )?;
        let rows = stmt.query_map([], map_search_provider_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?.into_view());
        }
        Ok(out)
    }

    pub fn upsert_search_provider(
        &self,
        input: UpsertSearchProviderInput,
    ) -> Result<SearchProviderView> {
        let name = input.name.trim().to_string();
        if name.is_empty() {
            anyhow::bail!("search provider name cannot be empty");
        }
        let provider = normalize_search_provider(&input.provider)?;
        let base_url = input
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_string());
        let config_json = serde_json::to_string(&input.config.unwrap_or_default())?;
        let now = unix_now();

        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let tx = conn.transaction()?;

        let target_id = if let Some(existing_id) =
            input.id.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let existing: Option<SearchProviderRow> = tx
                .query_row(
                    "SELECT id, name, provider, api_key, base_url, config_json, is_active, created_at, updated_at
                     FROM search_providers WHERE id = ?1",
                    params![existing_id],
                    map_search_provider_row,
                )
                .optional()?;
            let Some(existing) = existing else {
                anyhow::bail!("search provider '{existing_id}' not found");
            };

            let next_api_key = if input.clear_api_key == Some(true) {
                None
            } else if let Some(k) = input
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(k.to_string())
            } else {
                existing.api_key
            };

            let next_active = match input.activate {
                Some(true) => {
                    tx.execute("UPDATE search_providers SET is_active = 0", [])?;
                    1i64
                }
                Some(false) => 0i64,
                None => {
                    if existing.is_active {
                        1i64
                    } else {
                        0i64
                    }
                }
            };

            tx.execute(
                "UPDATE search_providers
                 SET name = ?1, provider = ?2, api_key = ?3, base_url = ?4, config_json = ?5, is_active = ?6, updated_at = ?7
                 WHERE id = ?8",
                params![
                    name,
                    provider,
                    next_api_key,
                    base_url,
                    config_json,
                    next_active,
                    now,
                    existing_id
                ],
            )?;
            existing_id.to_string()
        } else {
            let new_id = Uuid::new_v4().to_string();
            let should_activate = input.activate == Some(true);
            if should_activate {
                tx.execute("UPDATE search_providers SET is_active = 0", [])?;
            }
            let api_key = input
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            tx.execute(
                "INSERT INTO search_providers
                 (id, name, provider, api_key, base_url, config_json, is_active, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    new_id,
                    name,
                    provider,
                    api_key,
                    base_url,
                    config_json,
                    if should_activate { 1i64 } else { 0i64 },
                    now,
                    now
                ],
            )?;
            new_id
        };

        let saved = tx.query_row(
            "SELECT id, name, provider, api_key, base_url, config_json, is_active, created_at, updated_at
             FROM search_providers WHERE id = ?1",
            params![target_id],
            map_search_provider_row,
        )?;
        tx.commit()?;
        Ok(saved.into_view())
    }

    pub fn activate_search_provider(&self, id: &str) -> Result<SearchProviderView> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let tx = conn.transaction()?;

        let exists: Option<String> = tx
            .query_row(
                "SELECT id FROM search_providers WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            anyhow::bail!("search provider '{id}' not found");
        }

        tx.execute("UPDATE search_providers SET is_active = 0", [])?;
        tx.execute(
            "UPDATE search_providers SET is_active = 1, updated_at = ?1 WHERE id = ?2",
            params![unix_now(), id],
        )?;

        let row = tx.query_row(
            "SELECT id, name, provider, api_key, base_url, config_json, is_active, created_at, updated_at
             FROM search_providers WHERE id = ?1",
            params![id],
            map_search_provider_row,
        )?;
        tx.commit()?;
        Ok(row.into_view())
    }

    pub fn deactivate_search_providers(&self) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        conn.execute("UPDATE search_providers SET is_active = 0", [])?;
        Ok(())
    }

    pub fn delete_search_provider(&self, id: &str) -> Result<bool> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let tx = conn.transaction()?;
        let affected = tx.execute("DELETE FROM search_providers WHERE id = ?1", params![id])?;
        tx.commit()?;
        Ok(affected > 0)
    }

    pub fn resolve_active_search_provider(&self) -> Result<Option<ResolvedSearchProvider>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let row = conn
            .query_row(
                "SELECT id, name, provider, api_key, base_url, config_json, is_active, created_at, updated_at
                 FROM search_providers WHERE is_active = 1 LIMIT 1",
                [],
                map_search_provider_row,
            )
            .optional()?;
        let Some(row) = row else {
            return Ok(None);
        };
        let api_key = row
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| env_search_api_key(&row.provider))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Search provider '{}' ({}) is active but has no API key configured",
                    row.name,
                    row.provider
                )
            })?;

        let base_url = row
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_search_base_url(&row.provider))
            .trim_end_matches('/')
            .to_string();
        let config: SearchProviderConfig =
            serde_json::from_str(&row.config_json).unwrap_or_default();

        Ok(Some(ResolvedSearchProvider {
            id: row.id,
            name: row.name,
            provider: row.provider,
            api_key,
            base_url,
            config,
        }))
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let val = conn
            .query_row(
                "SELECT value FROM app_settings WHERE key = ?1",
                params![key],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        Ok(val)
    }

    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        match value.map(str::trim).filter(|s| !s.is_empty()) {
            Some(v) => {
                conn.execute(
                    "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![key, v],
                )?;
            }
            None => {
                conn.execute("DELETE FROM app_settings WHERE key = ?1", params![key])?;
            }
        }
        Ok(())
    }

    /// Persists session metadata and appends only `messages[persisted_message_count..]`
    /// to `session_messages`, returning the new persisted message count.
    pub fn save_session_incremental(
        &self,
        meta: &PersistedSessionMeta<'_>,
        messages: &[ChatMessage],
        persisted_message_count: usize,
    ) -> Result<usize> {
        let start = persisted_message_count.min(messages.len());
        let checkpoint_json = meta.checkpoint.map(serde_json::to_string).transpose()?;
        let usage_json = serde_json::to_string(meta.usage)?;
        let timings_json = serde_json::to_string(meta.timings)?;
        let status_str = serde_json::to_string(&meta.status)?;

        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let tx = conn.transaction()?;

        tx.execute(
            "INSERT INTO agent_sessions (
                session_id, repo, summary, model, status, checkpoint_json,
                usage_json, turn, last_error, timings_json,
                max_turns, model_provider_id, reasoning_effort,
                created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10,
                ?11, ?12, ?13,
                ?14, ?15
             )
             ON CONFLICT(session_id) DO UPDATE SET
                repo = excluded.repo,
                summary = COALESCE(excluded.summary, agent_sessions.summary),
                model = excluded.model,
                status = excluded.status,
                checkpoint_json = excluded.checkpoint_json,
                usage_json = excluded.usage_json,
                turn = excluded.turn,
                last_error = excluded.last_error,
                timings_json = excluded.timings_json,
                max_turns = excluded.max_turns,
                model_provider_id = excluded.model_provider_id,
                reasoning_effort = excluded.reasoning_effort,
                updated_at = excluded.updated_at",
            params![
                meta.session_id,
                meta.repo,
                meta.summary,
                meta.model,
                status_str,
                checkpoint_json,
                usage_json,
                meta.turn as i64,
                meta.last_error,
                timings_json,
                meta.max_turns.map(|v| v as i64),
                meta.model_provider_id,
                meta.reasoning_effort,
                meta.created_at,
                meta.updated_at,
            ],
        )?;

        if start < messages.len() {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO session_messages (session_id, msg_index, payload_json)
                 VALUES (?1, ?2, ?3)",
            )?;
            for (offset, msg) in messages[start..].iter().enumerate() {
                let idx = (start + offset) as i64;
                let payload_json = serde_json::to_string(msg)?;
                stmt.execute(params![meta.session_id, idx, payload_json])?;
            }
        }

        tx.commit()?;
        Ok(messages.len())
    }

    pub fn update_session_summary(&self, session_id: &str, summary: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        conn.execute(
            "UPDATE agent_sessions SET summary = ?1 WHERE session_id = ?2",
            params![summary, session_id],
        )?;
        Ok(())
    }

    pub fn list_sessions_for_repo(
        &self,
        repo: &str,
        limit: usize,
    ) -> Result<Vec<PersistedSessionSummary>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT session_id, repo, summary, model, status, checkpoint_json,
                    usage_json, turn, created_at, updated_at
             FROM agent_sessions
             WHERE repo = ?1
             ORDER BY updated_at DESC, created_at DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![repo, limit as i64], map_session_summary_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn load_session(&self, session_id: &str) -> Result<Option<PersistedSessionRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let row = conn
            .query_row(
                "SELECT session_id, repo, summary, model, status, checkpoint_json,
                        usage_json, turn, last_error, timings_json,
                        max_turns, model_provider_id, reasoning_effort,
                        created_at, updated_at
                 FROM agent_sessions
                 WHERE session_id = ?1",
                params![session_id],
                map_session_row,
            )
            .optional()?;

        let Some(mut rec) = row else {
            return Ok(None);
        };

        let mut stmt = conn.prepare(
            "SELECT payload_json FROM session_messages
             WHERE session_id = ?1
             ORDER BY msg_index ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |r| r.get::<_, String>(0))?;
        for r in rows {
            let payload = r?;
            if let Ok(msg) = serde_json::from_str::<ChatMessage>(&payload) {
                rec.messages.push(msg);
            }
        }

        Ok(Some(rec))
    }

    pub fn latest_session_id_for_repo(&self, repo: &str) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let id = conn
            .query_row(
                "SELECT session_id FROM agent_sessions
                 WHERE repo = ?1
                 ORDER BY updated_at DESC, created_at DESC
                 LIMIT 1",
                params![repo],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        Ok(id)
    }

    pub fn delete_session(&self, session_id: &str) -> Result<bool> {
        let output_dir = self.output_artifacts(session_id).dir().to_path_buf();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let tx = conn.transaction()?;
        let deleted = tx.execute(
            "DELETE FROM agent_sessions WHERE session_id = ?1",
            params![session_id],
        )?;
        tx.commit()?;
        if deleted > 0 && output_dir.exists() {
            let _ = std::fs::remove_dir_all(&output_dir);
        }
        Ok(deleted > 0)
    }
}

fn map_session_summary_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PersistedSessionSummary> {
    let status_str: String = row.get(4)?;
    let checkpoint_json: Option<String> = row.get(5)?;
    let usage_json: String = row.get(6)?;

    let status: AgentStatus = serde_json::from_str(&status_str).unwrap_or(AgentStatus::Completed);
    let checkpoint: Option<GitCheckpoint> = checkpoint_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());
    let usage: TokenUsage = serde_json::from_str(&usage_json).unwrap_or_default();

    Ok(PersistedSessionSummary {
        session_id: row.get(0)?,
        repo: row.get(1)?,
        summary: row.get(2)?,
        model: row.get(3)?,
        status,
        checkpoint,
        usage,
        turn: row.get::<_, i64>(7)?.max(0) as usize,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

fn map_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PersistedSessionRecord> {
    let status_str: String = row.get(4)?;
    let checkpoint_json: Option<String> = row.get(5)?;
    let usage_json: String = row.get(6)?;
    let timings_json: String = row.get(9)?;

    let status: AgentStatus = serde_json::from_str(&status_str).unwrap_or(AgentStatus::Completed);
    let checkpoint: Option<GitCheckpoint> = checkpoint_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());
    let usage: TokenUsage = serde_json::from_str(&usage_json).unwrap_or_default();
    let timings: Vec<PromptTimings> = serde_json::from_str(&timings_json).unwrap_or_default();

    Ok(PersistedSessionRecord {
        session_id: row.get(0)?,
        repo: row.get(1)?,
        summary: row.get(2)?,
        model: row.get(3)?,
        status,
        checkpoint,
        messages: Vec::new(),
        usage,
        turn: row.get::<_, i64>(7)?.max(0) as usize,
        last_error: row.get(8)?,
        timings,
        max_turns: row
            .get::<_, Option<i64>>(10)?
            .filter(|&v| v > 0)
            .map(|v| v as usize),
        model_provider_id: row.get(11)?,
        reasoning_effort: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
    })
}

fn map_model_provider_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ModelProviderRow> {
    let is_active_int: i64 = row.get(7)?;
    Ok(ModelProviderRow {
        id: row.get(0)?,
        name: row.get(1)?,
        provider: row.get(2)?,
        api_key: row.get(3)?,
        base_url: row.get(4)?,
        default_model: row.get(5)?,
        default_reasoning_effort: row.get(6)?,
        is_active: is_active_int != 0,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

fn map_search_provider_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SearchProviderRow> {
    let is_active_int: i64 = row.get(6)?;
    Ok(SearchProviderRow {
        id: row.get(0)?,
        name: row.get(1)?,
        provider: row.get(2)?,
        api_key: row.get(3)?,
        base_url: row.get(4)?,
        config_json: row.get(5)?,
        is_active: is_active_int != 0,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn normalize_search_provider(raw: &str) -> Result<String> {
    match raw.trim().to_lowercase().as_str() {
        "exa" => Ok("exa".to_string()),
        "openrouter" => Ok("openrouter".to_string()),
        "tinyfish" => Ok("tinyfish".to_string()),
        other => anyhow::bail!(
            "unsupported search provider '{other}' (expected exa, openrouter, or tinyfish)"
        ),
    }
}

pub fn default_search_base_url(provider: &str) -> &'static str {
    match provider {
        "exa" => "https://api.exa.ai",
        "openrouter" => DEFAULT_OPENROUTER_BASE_URL,
        "tinyfish" => "https://api.search.tinyfish.ai",
        _ => DEFAULT_OPENROUTER_BASE_URL,
    }
}

fn env_search_api_key(provider: &str) -> Option<String> {
    let var = match provider {
        "exa" => "EXA_API_KEY",
        "openrouter" => "OPENROUTER_API_KEY",
        "tinyfish" => "TINYFISH_API_KEY",
        _ => return None,
    };
    std::env::var(var)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
