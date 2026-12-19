use code_analysis::boundary::{ContentHash, WorkingManifest};
use code_analysis::index::IndexedFile;
use code_analysis::scip::{
    ScipDocument, ScipMetadata, ScipSnapshot, ScipSourceMetadata, ScipStoredDocument,
    ScipSymbolInformation,
};
use code_analysis::snapshot::FileStamp;
use repo_git::HeadIdentity;
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Bump whenever `IndexedFile`, tree-sitter grammars, extraction queries, or persisted
/// snapshot metadata shapes change.
pub(crate) const INDEX_SCHEMA_VERSION: u32 = 5;
const SCIP_SCHEMA_VERSION: u32 = 2;

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredScipHeader {
    metadata: Option<ScipMetadata>,
    sources: Vec<ScipSourceMetadata>,
    external_symbols: Vec<ScipSymbolInformation>,
}

pub fn default_index_cache_path() -> PathBuf {
    if let Ok(p) = std::env::var("TOPO_CODE_INDEX_CACHE_PATH")
        && !p.trim().is_empty()
    {
        return PathBuf::from(p.trim());
    }
    if let Some(base) = dirs::cache_dir() {
        return base.join("topo-code").join("index.db");
    }
    if let Some(base) = dirs::data_local_dir() {
        return base.join("topo-code").join("index.db");
    }
    if let Some(home) = dirs::home_dir() {
        return home.join(".topo-code").join("index.db");
    }
    PathBuf::from(".topo-code").join("index.db")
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
    pub hashes: HashMap<String, ContentHash>,
    pub manifest: WorkingManifest,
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
                content_hash BLOB,
                payload BLOB,
                PRIMARY KEY (repo_key, rel_path)
            );
            CREATE TABLE IF NOT EXISTS working_manifests (
                repo_key TEXT PRIMARY KEY,
                schema_version INTEGER NOT NULL,
                complete INTEGER NOT NULL,
                generation INTEGER NOT NULL,
                payload BLOB NOT NULL
            );
            CREATE TABLE IF NOT EXISTS repo_head_state (
                repo_key TEXT PRIMARY KEY,
                schema_version INTEGER NOT NULL,
                head_oid TEXT,
                symbolic_ref TEXT,
                fingerprint TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS scip_snapshots (
                repo_key TEXT NOT NULL,
                snapshot_key TEXT NOT NULL,
                schema_version INTEGER NOT NULL,
                payload BLOB NOT NULL,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (repo_key, snapshot_key)
            );
            CREATE TABLE IF NOT EXISTS scip_documents (
                repo_key TEXT NOT NULL,
                snapshot_key TEXT NOT NULL,
                rel_path TEXT NOT NULL,
                content_hash BLOB NOT NULL,
                payload BLOB NOT NULL,
                PRIMARY KEY (repo_key, snapshot_key, rel_path)
            );
            ",
        )
        .context("failed to initialize index cache schema")?;

        // Migrate pre-manifest databases in place; schema-version checks invalidate stale rows.
        let _ = conn.execute("ALTER TABLE indexed_files ADD COLUMN content_hash BLOB", []);
        // Remove the retired legacy delta table if it exists.
        let legacy_table = format!("{}_{}", "delta", "cache");
        let _ = conn.execute(&format!("DROP TABLE IF EXISTS {legacy_table}"), []);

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
            "SELECT rel_path, mtime_secs, mtime_nanos, file_len, content_hash, payload
             FROM indexed_files
             WHERE repo_key = ?1",
        )?;

        let mut stamps = HashMap::new();
        let mut hashes = HashMap::new();
        let mut files = Vec::new();

        let rows = stmt.query_map(params![repo_key], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, u32>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<Vec<u8>>>(4)?,
                row.get::<_, Option<Vec<u8>>>(5)?,
            ))
        })?;

        for row in rows {
            let (rel_path, mtime_secs, mtime_nanos, file_len, hash_bytes, payload) = row?;
            let stamp = FileStamp {
                modified: decode_system_time(mtime_secs, mtime_nanos),
                len: file_len.max(0) as u64,
            };
            let content_hash = hash_bytes.and_then(|bytes| {
                if bytes.len() == 32 {
                    let mut arr = [0u8; 32];
                    arr.copy_from_slice(&bytes);
                    Some(ContentHash(arr))
                } else {
                    None
                }
            });
            match payload {
                Some(bytes) => {
                    if let Ok(indexed) = postcard::from_bytes::<IndexedFile>(&bytes) {
                        stamps.insert(rel_path.clone(), stamp);
                        if let Some(hash) = content_hash {
                            hashes.insert(rel_path, hash);
                        }
                        files.push(indexed);
                    }
                }
                None => {
                    // Analyzed negative cache entry (parse/decode error or no symbols).
                    stamps.insert(rel_path.clone(), stamp);
                    if let Some(hash) = content_hash {
                        hashes.insert(rel_path, hash);
                    }
                }
            }
        }

        let manifest = self.load_manifest(repo_key)?.unwrap_or_default();

        Ok(Some(LoadedRepo {
            stamps,
            hashes,
            manifest,
            files,
            complete: complete_flag != 0,
        }))
    }

    pub fn load_head_identity(&self, repo_key: &str) -> Result<Option<HeadIdentity>> {
        let row: Option<(u32, Option<String>, Option<String>, String)> = self
            .conn
            .query_row(
                "SELECT schema_version, head_oid, symbolic_ref, fingerprint
                 FROM repo_head_state WHERE repo_key = ?1",
                params![repo_key],
                |r| Ok((r.get::<_, u32>(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((version, head_oid, symbolic_ref, fingerprint)) = row else {
            return Ok(None);
        };
        if version != INDEX_SCHEMA_VERSION {
            return Ok(None);
        }
        Ok(Some(HeadIdentity {
            head_oid,
            symbolic_ref,
            fingerprint,
        }))
    }

    pub fn save_head_identity(&mut self, repo_key: &str, identity: &HeadIdentity) -> Result<()> {
        self.conn.execute(
            "INSERT INTO repo_head_state
                (repo_key, schema_version, head_oid, symbolic_ref, fingerprint, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(repo_key) DO UPDATE SET
                schema_version = excluded.schema_version,
                head_oid = excluded.head_oid,
                symbolic_ref = excluded.symbolic_ref,
                fingerprint = excluded.fingerprint,
                updated_at = excluded.updated_at",
            params![
                repo_key,
                INDEX_SCHEMA_VERSION,
                identity.head_oid,
                identity.symbolic_ref,
                identity.fingerprint,
                now_unix_secs()
            ],
        )?;
        Ok(())
    }

    fn load_manifest(&self, repo_key: &str) -> Result<Option<WorkingManifest>> {
        let row: Option<(u32, Vec<u8>)> = self
            .conn
            .query_row(
                "SELECT schema_version, payload FROM working_manifests WHERE repo_key = ?1",
                params![repo_key],
                |r| Ok((r.get::<_, u32>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )
            .optional()?;
        let Some((version, payload)) = row else {
            return Ok(None);
        };
        if version != INDEX_SCHEMA_VERSION {
            return Ok(None);
        }
        match postcard::from_bytes::<WorkingManifest>(&payload) {
            Ok(manifest) => Ok(Some(manifest)),
            Err(_) => Ok(None),
        }
    }

    /// Atomically persists the working manifest (path -> content hash, completeness, generation),
    /// indexed-file extraction rows (including content hashes), deletions, and index completeness.
    pub fn apply_state(
        &mut self,
        repo_key: &str,
        manifest: &WorkingManifest,
        upsert_items: &[(String, FileStamp, ContentHash, Option<IndexedFile>)],
        delete_paths: &[String],
        index_complete: bool,
    ) -> Result<()> {
        let manifest_payload = postcard::to_allocvec(manifest)?;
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
                i64::from(index_complete),
                now_unix_secs()
            ],
        )?;
        tx.execute(
            "INSERT INTO working_manifests (repo_key, schema_version, complete, generation, payload)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(repo_key) DO UPDATE SET
                schema_version = excluded.schema_version,
                complete = excluded.complete,
                generation = excluded.generation,
                payload = excluded.payload",
            params![
                repo_key,
                INDEX_SCHEMA_VERSION,
                i64::from(manifest.complete),
                manifest.generation as i64,
                manifest_payload
            ],
        )?;

        if !delete_paths.is_empty() {
            let mut stmt = tx.prepare(
                "DELETE FROM indexed_files WHERE repo_key = ?1 AND rel_path = ?2",
            )?;
            for rel_path in delete_paths {
                stmt.execute(params![repo_key, rel_path])?;
            }
        }

        if !upsert_items.is_empty() {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO indexed_files
                 (repo_key, rel_path, mtime_secs, mtime_nanos, file_len, content_hash, payload)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (rel_path, stamp, content_hash, indexed) in upsert_items {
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
                    content_hash.0.as_slice(),
                    payload,
                ])?;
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
            "DELETE FROM working_manifests WHERE repo_key = ?1",
            params![repo_key],
        )?;
        tx.execute(
            "DELETE FROM repo_head_state WHERE repo_key = ?1",
            params![repo_key],
        )?;
        tx.execute(
            "DELETE FROM scip_snapshots WHERE repo_key = ?1",
            params![repo_key],
        )?;
        tx.execute(
            "DELETE FROM scip_documents WHERE repo_key = ?1",
            params![repo_key],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn clear(&mut self) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM indexed_files", [])?;
        tx.execute("DELETE FROM cached_repos", [])?;
        tx.execute("DELETE FROM working_manifests", [])?;
        tx.execute("DELETE FROM repo_head_state", [])?;
        tx.execute("DELETE FROM scip_snapshots", [])?;
        tx.execute("DELETE FROM scip_documents", [])?;
        tx.commit()?;
        Ok(())
    }

    /// Persists a SCIP snapshot keyed by repo and snapshot/commit key, storing per-document
    /// content hashes for staleness checks.
    pub fn save_scip_snapshot(
        &mut self,
        repo_key: &str,
        snapshot_key: &str,
        snapshot: &ScipSnapshot,
    ) -> Result<()> {
        let header = StoredScipHeader {
            metadata: snapshot.metadata.clone(),
            sources: snapshot.sources.clone(),
            external_symbols: snapshot.external_symbols.clone(),
        };
        let header_payload = postcard::to_allocvec(&header)?;
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO scip_snapshots
                (repo_key, snapshot_key, schema_version, payload, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(repo_key, snapshot_key) DO UPDATE SET
                schema_version = excluded.schema_version,
                payload = excluded.payload,
                created_at = excluded.created_at",
            params![
                repo_key,
                snapshot_key,
                SCIP_SCHEMA_VERSION,
                header_payload,
                now_unix_secs()
            ],
        )?;
        tx.execute(
            "DELETE FROM scip_documents WHERE repo_key = ?1 AND snapshot_key = ?2",
            params![repo_key, snapshot_key],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO scip_documents
                    (repo_key, snapshot_key, rel_path, content_hash, payload)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for stored in &snapshot.documents {
                let payload = postcard::to_allocvec(&stored.document)?;
                stmt.execute(params![
                    repo_key,
                    snapshot_key,
                    stored.document.relative_path,
                    stored.content_hash.as_slice(),
                    payload
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_scip_snapshot(
        &self,
        repo_key: &str,
        snapshot_key: &str,
    ) -> Result<Option<ScipSnapshot>> {
        let row: Option<(u32, Vec<u8>)> = self
            .conn
            .query_row(
                "SELECT schema_version, payload FROM scip_snapshots
                 WHERE repo_key = ?1 AND snapshot_key = ?2",
                params![repo_key, snapshot_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((version, payload)) = row else {
            return Ok(None);
        };
        if version != SCIP_SCHEMA_VERSION {
            return Ok(None);
        }
        let Ok(header) = postcard::from_bytes::<StoredScipHeader>(&payload) else {
            return Ok(None);
        };
        let mut stmt = self.conn.prepare(
            "SELECT rel_path, content_hash, payload FROM scip_documents
             WHERE repo_key = ?1 AND snapshot_key = ?2
             ORDER BY rel_path ASC",
        )?;
        let rows = stmt.query_map(params![repo_key, snapshot_key], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        let mut documents = Vec::new();
        for row in rows {
            let (_rel_path, hash, payload) = row?;
            if hash.len() != 32 {
                continue;
            }
            let Ok(document) = postcard::from_bytes::<ScipDocument>(&payload) else {
                continue;
            };
            let mut content_hash = [0u8; 32];
            content_hash.copy_from_slice(&hash);
            documents.push(ScipStoredDocument {
                document,
                content_hash,
            });
        }
        Ok(Some(ScipSnapshot {
            metadata: header.metadata,
            sources: header.sources,
            documents,
            external_symbols: header.external_symbols,
        }))
    }

    pub fn list_scip_snapshot_keys(&self, repo_key: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT snapshot_key FROM scip_snapshots
             WHERE repo_key = ?1 AND schema_version = ?2
             ORDER BY created_at DESC, snapshot_key ASC",
        )?;
        let rows = stmt.query_map(params![repo_key, SCIP_SCHEMA_VERSION], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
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
