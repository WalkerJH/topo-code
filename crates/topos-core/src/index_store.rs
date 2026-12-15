use crate::index::{FileStamp, IndexedFile};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use topos_protocol::SystemDelta;

/// Bump whenever `IndexedFile`, tree-sitter grammars, or extraction queries change.
pub(crate) const INDEX_SCHEMA_VERSION: u32 = 1;

/// Bump whenever the `SystemDelta` cache payload (postcard) changes shape.
pub(crate) const DELTA_CACHE_SCHEMA_VERSION: u32 = 1;

pub fn default_index_cache_path() -> PathBuf {
    if let Ok(p) = std::env::var("TOPOS_INDEX_CACHE_PATH")
        && !p.trim().is_empty()
    {
        return PathBuf::from(p.trim());
    }
    if let Some(base) = dirs::cache_dir() {
        return base.join("topos").join("index.db");
    }
    if let Some(base) = dirs::data_local_dir() {
        return base.join("topos").join("index.db");
    }
    if let Some(home) = dirs::home_dir() {
        return home.join(".topos").join("index.db");
    }
    PathBuf::from(".topos").join("index.db")
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CachedRepoInfo {
    pub repo_key: String,
    pub file_count: usize,
    pub complete: bool,
    pub last_accessed_at: i64,
}

pub(crate) struct LoadedRepo {
    pub stamps: HashMap<String, FileStamp>,
    pub files: Vec<IndexedFile>,
    pub complete: bool,
}

pub(crate) struct IndexDiskStore {
    path: PathBuf,
    conn: Connection,
}

impl fmt::Debug for IndexDiskStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IndexDiskStore")
            .field("path", &self.path)
            .finish()
    }
}

impl IndexDiskStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create index cache dir {}", parent.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }

        let conn = Connection::open(path)
            .with_context(|| format!("failed to open index cache db {}", path.display()))?;

        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 5000;
            CREATE TABLE IF NOT EXISTS cached_repos (
                repo_key TEXT PRIMARY KEY,
                schema_version INTEGER NOT NULL,
                complete INTEGER NOT NULL DEFAULT 0,
                last_accessed_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS indexed_files (
                repo_key TEXT NOT NULL,
                rel_path TEXT NOT NULL,
                mtime_secs INTEGER NOT NULL,
                mtime_nanos INTEGER NOT NULL,
                file_len INTEGER NOT NULL,
                payload BLOB,
                PRIMARY KEY (repo_key, rel_path)
            );
            CREATE TABLE IF NOT EXISTS delta_cache (
                repo_key TEXT NOT NULL,
                base_sha TEXT NOT NULL,
                head_sha TEXT,
                schema_version INTEGER NOT NULL,
                base_ref TEXT NOT NULL,
                head_ref TEXT,
                stored_at INTEGER NOT NULL,
                delta BLOB NOT NULL,
                PRIMARY KEY (repo_key, base_sha, head_sha)
            );
            ",
        )
        .context("failed to initialize index cache schema")?;

        Ok(Self {
            path: path.to_path_buf(),
            conn,
        })
    }

    pub fn load_repo(&mut self, repo_key: &str) -> Result<Option<LoadedRepo>> {
        let meta: Option<(u32, i64)> = self
            .conn
            .query_row(
                "SELECT schema_version, complete FROM cached_repos WHERE repo_key = ?1",
                params![repo_key],
                |row| Ok((row.get::<_, u32>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?;

        let Some((schema_version, complete_flag)) = meta else {
            return Ok(None);
        };

        if schema_version != INDEX_SCHEMA_VERSION {
            self.delete_repo(repo_key)?;
            return Ok(None);
        }

        let _ = self.conn.execute(
            "UPDATE cached_repos SET last_accessed_at = ?1 WHERE repo_key = ?2",
            params![now_unix_secs(), repo_key],
        );

        let mut stmt = self.conn.prepare(
            "SELECT rel_path, mtime_secs, mtime_nanos, file_len, payload
             FROM indexed_files
             WHERE repo_key = ?1",
        )?;

        let mut stamps = HashMap::new();
        let mut files = Vec::new();

        let rows = stmt.query_map(params![repo_key], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, u32>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<Vec<u8>>>(4)?,
            ))
        })?;

        for row in rows {
            let (rel_path, mtime_secs, mtime_nanos, file_len, payload) = row?;
            let stamp = FileStamp {
                modified: decode_system_time(mtime_secs, mtime_nanos),
                len: file_len.max(0) as u64,
            };
            match payload {
                Some(bytes) => {
                    if let Ok(indexed) = postcard::from_bytes::<IndexedFile>(&bytes) {
                        stamps.insert(rel_path, stamp);
                        files.push(indexed);
                    }
                }
                None => {
                    // Negative cache entry for files that had fatal parse errors.
                    stamps.insert(rel_path, stamp);
                }
            }
        }

        Ok(Some(LoadedRepo {
            stamps,
            files,
            complete: complete_flag != 0,
        }))
    }

    /// Loads a cached enriched `SystemDelta` for `(repo_key, base_sha, head_sha)`.
    /// `head_sha == None` denotes the working-tree (`git diff {base_sha}`) delta.
    pub fn load_delta(
        &mut self,
        repo_key: &str,
        base_sha: &str,
        head_sha: Option<&str>,
    ) -> Result<Option<SystemDelta>> {
        let row = self
            .conn
            .query_row(
                "SELECT schema_version, delta FROM delta_cache
                 WHERE repo_key = ?1 AND base_sha = ?2 AND head_sha IS ?3",
                params![repo_key, base_sha, head_sha],
                |r| Ok((r.get::<_, u32>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )
            .optional()?;
        let Some((version, bytes)) = row else {
            return Ok(None);
        };
        if version != DELTA_CACHE_SCHEMA_VERSION {
            return Ok(None);
        }
        serde_json::from_slice(&bytes).map(Some).map_err(Into::into)
    }

    /// Persists an enriched `SystemDelta` under `(repo_key, base_sha, head_sha)`.
    /// `head_sha == None` denotes the working-tree delta.
    pub fn upsert_delta(
        &mut self,
        repo_key: &str,
        base_sha: &str,
        head_sha: Option<&str>,
        base_ref: &str,
        head_ref: Option<&str>,
        delta: &SystemDelta,
    ) -> Result<()> {
        let bytes = serde_json::to_vec(delta)?;
        self.conn.execute(
            "INSERT INTO delta_cache (repo_key, base_sha, head_sha, schema_version,
                                      base_ref, head_ref, stored_at, delta)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(repo_key, base_sha, head_sha) DO UPDATE SET
                schema_version = excluded.schema_version,
                base_ref = excluded.base_ref,
                head_ref = excluded.head_ref,
                stored_at = excluded.stored_at,
                delta = excluded.delta",
            params![
                repo_key,
                base_sha,
                head_sha,
                DELTA_CACHE_SCHEMA_VERSION,
                base_ref,
                head_ref,
                now_unix_secs(),
                bytes
            ],
        )?;
        Ok(())
    }

    /// Drops all working-tree deltas (`head_sha IS NULL`) for `repo_key`. Called when the
    /// file scan detects any working-tree change, since those deltas depend on current files.
    pub fn invalidate_worktree_deltas(&mut self, repo_key: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM delta_cache WHERE repo_key = ?1 AND head_sha IS NULL",
            params![repo_key],
        )?;
        Ok(())
    }

    pub fn upsert_files(
        &mut self,
        repo_key: &str,
        items: &[(String, FileStamp, Option<IndexedFile>)],
        complete: bool,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO cached_repos (repo_key, schema_version, complete, last_accessed_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(repo_key) DO UPDATE SET
                schema_version = excluded.schema_version,
                complete = excluded.complete,
                last_accessed_at = excluded.last_accessed_at",
            params![
                repo_key,
                INDEX_SCHEMA_VERSION,
                i64::from(complete),
                now_unix_secs()
            ],
        )?;

        if !items.is_empty() {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO indexed_files
                 (repo_key, rel_path, mtime_secs, mtime_nanos, file_len, payload)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;

            for (rel_path, stamp, indexed) in items {
                let (mtime_secs, mtime_nanos) = encode_system_time(stamp.modified);
                let payload = match indexed {
                    Some(file) => Some(postcard::to_allocvec(file)?),
                    None => None,
                };
                stmt.execute(params![
                    repo_key,
                    rel_path,
                    mtime_secs,
                    mtime_nanos,
                    stamp.len as i64,
                    payload,
                ])?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    pub fn set_complete(&mut self, repo_key: &str, complete: bool) -> Result<()> {
        self.conn.execute(
            "INSERT INTO cached_repos (repo_key, schema_version, complete, last_accessed_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(repo_key) DO UPDATE SET
                schema_version = excluded.schema_version,
                complete = excluded.complete,
                last_accessed_at = excluded.last_accessed_at",
            params![
                repo_key,
                INDEX_SCHEMA_VERSION,
                i64::from(complete),
                now_unix_secs()
            ],
        )?;
        Ok(())
    }

    pub fn delete_files(&mut self, repo_key: &str, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "DELETE FROM indexed_files WHERE repo_key = ?1 AND rel_path = ?2",
            )?;
            for rel_path in paths {
                stmt.execute(params![repo_key, rel_path])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_repos(&self) -> Result<Vec<CachedRepoInfo>> {
        let mut stmt = self.conn.prepare(
            "SELECT r.repo_key, r.complete, r.last_accessed_at,
                    (SELECT COUNT(*) FROM indexed_files f WHERE f.repo_key = r.repo_key) AS file_count
             FROM cached_repos r
             WHERE r.schema_version = ?1
             ORDER BY r.last_accessed_at DESC, r.repo_key ASC",
        )?;
        let rows = stmt.query_map(params![INDEX_SCHEMA_VERSION], |row| {
            let repo_key: String = row.get(0)?;
            let complete: i64 = row.get(1)?;
            let last_accessed_at: i64 = row.get(2)?;
            let file_count: i64 = row.get(3)?;
            Ok(CachedRepoInfo {
                repo_key,
                file_count: file_count.max(0) as usize,
                complete: complete != 0,
                last_accessed_at,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_repo(&mut self, repo_key: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM indexed_files WHERE repo_key = ?1",
            params![repo_key],
        )?;
        tx.execute(
            "DELETE FROM cached_repos WHERE repo_key = ?1",
            params![repo_key],
        )?;
        tx.execute(
            "DELETE FROM delta_cache WHERE repo_key = ?1",
            params![repo_key],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn clear(&mut self) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM indexed_files", [])?;
        tx.execute("DELETE FROM cached_repos", [])?;
        tx.execute("DELETE FROM delta_cache", [])?;
        tx.commit()?;
        Ok(())
    }
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn encode_system_time(st: Option<SystemTime>) -> (i64, u32) {
    let Some(st) = st else {
        return (0, 0);
    };
    match st.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            (-(d.as_secs() as i64), d.subsec_nanos())
        }
    }
}

fn decode_system_time(secs: i64, nanos: u32) -> Option<SystemTime> {
    if secs == 0 && nanos == 0 {
        return None;
    }
    if secs >= 0 {
        UNIX_EPOCH.checked_add(Duration::new(secs as u64, nanos))
    } else {
        UNIX_EPOCH.checked_sub(Duration::new((-secs) as u64, nanos))
    }
}
