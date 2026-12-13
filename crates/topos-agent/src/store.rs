use crate::checkpoint::GitCheckpoint;
use crate::types::{AgentStatus, ChatMessage, PromptTimings, TokenUsage};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const SETTING_SUMMARY_MODEL: &str = "summary_model";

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
    pub inject_repo_outline: bool,
    pub max_outline_lines: usize,
    pub max_turns: Option<usize>,
    pub profile_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

pub const DEFAULT_OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderProfileView {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub has_api_key: bool,
    pub api_key_preview: Option<String>,
    pub base_url: Option<String>,
    pub default_model: Option<String>,
    pub is_active: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertProfileInput {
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
    pub profile_id: Option<String>,
    pub provider: String,
    pub api_key: String,
    pub base_url: String,
}

#[derive(Debug, Clone)]
struct ProfileRow {
    id: String,
    name: String,
    provider: String,
    api_key: Option<String>,
    base_url: Option<String>,
    default_model: Option<String>,
    is_active: bool,
    created_at: i64,
    updated_at: i64,
}

impl ProfileRow {
    fn into_view(self) -> ProviderProfileView {
        let trimmed_key = self
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let has_api_key = trimmed_key.is_some();
        let api_key_preview = trimmed_key.map(mask_api_key);

        ProviderProfileView {
            id: self.id,
            name: self.name,
            provider: self.provider,
            has_api_key,
            api_key_preview,
            base_url: self.base_url,
            default_model: self.default_model,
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
    if let Ok(p) = std::env::var("TOPOS_DB_PATH")
        && !p.trim().is_empty()
    {
        return PathBuf::from(p.trim());
    }
    if let Some(base) = dirs::data_local_dir() {
        return base.join("topos").join("topos.db");
    }
    if let Some(home) = dirs::home_dir() {
        return home.join(".topos").join("topos.db");
    }
    PathBuf::from(".topos").join("topos.db")
}

pub struct AuthStore {
    conn: Mutex<Connection>,
    db_path: PathBuf,
}

impl AuthStore {
    pub fn open_default() -> Result<Self> {
        Self::open(&default_db_path())
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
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
            CREATE TABLE IF NOT EXISTS provider_profiles (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                provider TEXT NOT NULL DEFAULT 'openrouter',
                api_key TEXT,
                base_url TEXT,
                default_model TEXT,
                is_active INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_provider_profiles_active
                ON provider_profiles (is_active);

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
                messages_json TEXT NOT NULL,
                usage_json TEXT NOT NULL,
                turn INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                timings_json TEXT NOT NULL,
                inject_repo_outline INTEGER NOT NULL DEFAULT 1,
                max_outline_lines INTEGER NOT NULL DEFAULT 120,
                max_turns INTEGER NOT NULL DEFAULT 0,
                profile_id TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_agent_sessions_repo_updated
                ON agent_sessions (repo, updated_at DESC);
            ",
        )
        .context("failed to initialize store schema")?;

        Ok(Self {
            conn: Mutex::new(conn),
            db_path: path.to_path_buf(),
        })
    }

    pub fn list_profiles(&self) -> Result<Vec<ProviderProfileView>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT id, name, provider, api_key, base_url, default_model, is_active, created_at, updated_at
             FROM provider_profiles
             ORDER BY is_active DESC, updated_at DESC, name ASC",
        )?;
        let rows = stmt.query_map([], map_profile_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?.into_view());
        }
        Ok(out)
    }

    pub fn upsert_profile(&self, input: UpsertProfileInput) -> Result<ProviderProfileView> {
        let name = input.name.trim().to_string();
        if name.is_empty() {
            anyhow::bail!("profile name cannot be empty");
        }

        let provider = input
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("openrouter")
            .to_lowercase();
        if provider != "openrouter" {
            anyhow::bail!("unsupported provider '{provider}' (currently only 'openrouter' is supported)");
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
        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let tx = conn.transaction()?;

        let target_id = if let Some(existing_id) = input
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let existing: Option<ProfileRow> = tx
                .query_row(
                    "SELECT id, name, provider, api_key, base_url, default_model, is_active, created_at, updated_at
                     FROM provider_profiles WHERE id = ?1",
                    params![existing_id],
                    map_profile_row,
                )
                .optional()?;
            let Some(existing) = existing else {
                anyhow::bail!("profile '{existing_id}' not found");
            };

            let next_api_key = if input.clear_api_key == Some(true) {
                None
            } else if let Some(k) = input.api_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(k.to_string())
            } else {
                existing.api_key
            };

            let next_default_model = default_model.or(existing.default_model);

            if input.activate == Some(true) {
                tx.execute("UPDATE provider_profiles SET is_active = 0", [])?;
            }
            let next_active = if input.activate == Some(true) {
                1i64
            } else if existing.is_active {
                1i64
            } else {
                0i64
            };

            tx.execute(
                "UPDATE provider_profiles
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
                tx.query_row("SELECT COUNT(*) FROM provider_profiles", [], |r| r.get(0))?;
            let should_activate = input.activate == Some(true) || count == 0;
            if should_activate {
                tx.execute("UPDATE provider_profiles SET is_active = 0", [])?;
            }
            let api_key = input
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            tx.execute(
                "INSERT INTO provider_profiles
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
            "SELECT id, name, provider, api_key, base_url, default_model, is_active, created_at, updated_at
             FROM provider_profiles WHERE id = ?1",
            params![target_id],
            map_profile_row,
        )?;
        tx.commit()?;
        Ok(saved.into_view())
    }

    pub fn activate_profile(&self, id: &str) -> Result<ProviderProfileView> {
        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let tx = conn.transaction()?;

        let exists: Option<String> = tx
            .query_row(
                "SELECT id FROM provider_profiles WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            anyhow::bail!("profile '{id}' not found");
        }

        tx.execute("UPDATE provider_profiles SET is_active = 0", [])?;
        tx.execute(
            "UPDATE provider_profiles SET is_active = 1, updated_at = ?1 WHERE id = ?2",
            params![unix_now(), id],
        )?;

        let row = tx.query_row(
            "SELECT id, name, provider, api_key, base_url, default_model, is_active, created_at, updated_at
             FROM provider_profiles WHERE id = ?1",
            params![id],
            map_profile_row,
        )?;
        tx.commit()?;
        Ok(row.into_view())
    }

    pub fn delete_profile(&self, id: &str) -> Result<bool> {
        let mut conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let tx = conn.transaction()?;

        let was_active: Option<i64> = tx
            .query_row(
                "SELECT is_active FROM provider_profiles WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(was_active) = was_active else {
            return Ok(false);
        };

        tx.execute("DELETE FROM provider_profiles WHERE id = ?1", params![id])?;

        if was_active != 0 {
            let next_id: Option<String> = tx
                .query_row(
                    "SELECT id FROM provider_profiles ORDER BY updated_at DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(nid) = next_id {
                tx.execute(
                    "UPDATE provider_profiles SET is_active = 1 WHERE id = ?1",
                    params![nid],
                )?;
            }
        }

        tx.commit()?;
        Ok(true)
    }

    pub fn update_profile_model(&self, id: &str, model: &str) -> Result<()> {
        let model = model.trim();
        if model.is_empty() {
            return Ok(());
        }
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        conn.execute(
            "UPDATE provider_profiles SET default_model = ?1, updated_at = ?2 WHERE id = ?3",
            params![model, unix_now(), id],
        )?;
        Ok(())
    }

    pub fn resolve_auth(
        &self,
        profile_id: Option<&str>,
        api_key_override: Option<&str>,
        base_url_override: Option<&str>,
    ) -> Result<ResolvedProviderAuth> {
        let profile = self.load_target_profile(profile_id)?;

        let base_url = base_url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                profile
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
                profile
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
                    "OpenRouter API key not configured (save a profile, pass api_key, or set OPENROUTER_API_KEY)"
                )
            })?;

        Ok(ResolvedProviderAuth {
            profile_id: profile.as_ref().map(|p| p.id.clone()),
            provider: profile
                .as_ref()
                .map(|p| p.provider.clone())
                .unwrap_or_else(|| "openrouter".to_string()),
            api_key,
            base_url,
        })
    }

    pub fn resolve_catalog_auth(
        &self,
        profile_id: Option<&str>,
    ) -> Result<(String, String, Option<String>)> {
        let profile = self.load_target_profile(profile_id)?;

        let provider = profile
            .as_ref()
            .map(|p| p.provider.clone())
            .unwrap_or_else(|| "openrouter".to_string());

        let base_url = profile
            .as_ref()
            .and_then(|p| p.base_url.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_OPENROUTER_BASE_URL)
            .trim_end_matches('/')
            .to_string();

        let api_key = profile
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

    fn load_target_profile(&self, profile_id: Option<&str>) -> Result<Option<ProfileRow>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        if let Some(pid) = profile_id.map(str::trim).filter(|s| !s.is_empty()) {
            let row = conn
                .query_row(
                    "SELECT id, name, provider, api_key, base_url, default_model, is_active, created_at, updated_at
                     FROM provider_profiles WHERE id = ?1",
                    params![pid],
                    map_profile_row,
                )
                .optional()?;
            if row.is_none() {
                anyhow::bail!("profile '{pid}' not found");
            }
            return Ok(row);
        }

        let row = conn
            .query_row(
                "SELECT id, name, provider, api_key, base_url, default_model, is_active, created_at, updated_at
                 FROM provider_profiles WHERE is_active = 1 LIMIT 1",
                [],
                map_profile_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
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
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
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

    pub fn save_session(&self, rec: &PersistedSessionRecord) -> Result<()> {
        let checkpoint_json = rec
            .checkpoint
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let messages_json = serde_json::to_string(&rec.messages)?;
        let usage_json = serde_json::to_string(&rec.usage)?;
        let timings_json = serde_json::to_string(&rec.timings)?;
        let status_str = serde_json::to_string(&rec.status)?;

        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        conn.execute(
            "INSERT INTO agent_sessions (
                session_id, repo, summary, model, status, checkpoint_json,
                messages_json, usage_json, turn, last_error, timings_json,
                inject_repo_outline, max_outline_lines, max_turns, profile_id,
                created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10, ?11,
                ?12, ?13, ?14, ?15,
                ?16, ?17
             )
             ON CONFLICT(session_id) DO UPDATE SET
                repo = excluded.repo,
                summary = COALESCE(excluded.summary, agent_sessions.summary),
                model = excluded.model,
                status = excluded.status,
                checkpoint_json = excluded.checkpoint_json,
                messages_json = excluded.messages_json,
                usage_json = excluded.usage_json,
                turn = excluded.turn,
                last_error = excluded.last_error,
                timings_json = excluded.timings_json,
                inject_repo_outline = excluded.inject_repo_outline,
                max_outline_lines = excluded.max_outline_lines,
                max_turns = excluded.max_turns,
                profile_id = excluded.profile_id,
                updated_at = excluded.updated_at",
            params![
                rec.session_id,
                rec.repo,
                rec.summary,
                rec.model,
                status_str,
                checkpoint_json,
                messages_json,
                usage_json,
                rec.turn as i64,
                rec.last_error,
                timings_json,
                if rec.inject_repo_outline { 1i64 } else { 0i64 },
                rec.max_outline_lines as i64,
                rec.max_turns.unwrap_or(0) as i64,
                rec.profile_id,
                rec.created_at,
                rec.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_session_summary(&self, session_id: &str, summary: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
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
    ) -> Result<Vec<PersistedSessionRecord>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT session_id, repo, summary, model, status, checkpoint_json,
                    messages_json, usage_json, turn, last_error, timings_json,
                    inject_repo_outline, max_outline_lines, max_turns, profile_id,
                    created_at, updated_at
             FROM agent_sessions
             WHERE repo = ?1
             ORDER BY updated_at DESC, created_at DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![repo, limit as i64], map_session_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn load_session(&self, session_id: &str) -> Result<Option<PersistedSessionRecord>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let row = conn
            .query_row(
                "SELECT session_id, repo, summary, model, status, checkpoint_json,
                        messages_json, usage_json, turn, last_error, timings_json,
                        inject_repo_outline, max_outline_lines, max_turns, profile_id,
                        created_at, updated_at
                 FROM agent_sessions
                 WHERE session_id = ?1",
                params![session_id],
                map_session_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn latest_session_id_for_repo(&self, repo: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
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
}

fn map_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PersistedSessionRecord> {
    let status_str: String = row.get(4)?;
    let checkpoint_json: Option<String> = row.get(5)?;
    let messages_json: String = row.get(6)?;
    let usage_json: String = row.get(7)?;
    let timings_json: String = row.get(10)?;

    let status: AgentStatus = serde_json::from_str(&status_str).unwrap_or(AgentStatus::Completed);
    let checkpoint: Option<GitCheckpoint> = checkpoint_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());
    let messages: Vec<ChatMessage> = serde_json::from_str(&messages_json).unwrap_or_default();
    let usage: TokenUsage = serde_json::from_str(&usage_json).unwrap_or_default();
    let timings: Vec<PromptTimings> = serde_json::from_str(&timings_json).unwrap_or_default();

    Ok(PersistedSessionRecord {
        session_id: row.get(0)?,
        repo: row.get(1)?,
        summary: row.get(2)?,
        model: row.get(3)?,
        status,
        checkpoint,
        messages,
        usage,
        turn: row.get::<_, i64>(8)?.max(0) as usize,
        last_error: row.get(9)?,
        timings,
        inject_repo_outline: row.get::<_, i64>(11)? != 0,
        max_outline_lines: row.get::<_, i64>(12)?.max(1) as usize,
        max_turns: match row.get::<_, i64>(13)? {
            v if v > 0 => Some(v as usize),
            _ => None,
        },
        profile_id: row.get(14)?,
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
    })
}

fn map_profile_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProfileRow> {
    let is_active_int: i64 = row.get(6)?;
    Ok(ProfileRow {
        id: row.get(0)?,
        name: row.get(1)?,
        provider: row.get(2)?,
        api_key: row.get(3)?,
        base_url: row.get(4)?,
        default_model: row.get(5)?,
        is_active: is_active_int != 0,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
