use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

const MAX_CHUNK_BYTES: usize = 4_096;
const RRF_K: f64 = 60.0;

pub struct IndexedSource {
    pub source_id: String,
    pub label: String,
    pub raw_bytes: usize,
    pub total_lines: usize,
    pub chunk_count: usize,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub source_id: String,
    pub label: String,
    pub chunk_index: usize,
    pub start_line: usize,
    pub content: String,
    pub score: f64,
}

pub struct OutputStore {
    conn: Arc<Mutex<Connection>>,
    session_id: String,
}

impl OutputStore {
    pub fn new_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("failed to open in-memory output store")?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            session_id: "default".to_string(),
        })
    }

    pub(crate) fn from_shared_conn(
        conn: Arc<Mutex<Connection>>,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            conn,
            session_id: session_id.into(),
        }
    }

    pub fn open(path: &Path, session_id: impl Into<String>) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create db dir {}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open output store db {}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON;",
        )?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            session_id: session_id.into(),
        })
    }

    pub(crate) fn init_schema(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS output_sources (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                source_id TEXT NOT NULL,
                label TEXT NOT NULL,
                raw_bytes INTEGER NOT NULL,
                total_lines INTEGER NOT NULL,
                chunk_count INTEGER NOT NULL,
                UNIQUE(session_id, source_id)
            );

            CREATE TABLE IF NOT EXISTS output_chunks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                source_id TEXT NOT NULL,
                chunk_index INTEGER NOT NULL,
                start_line INTEGER NOT NULL,
                line_count INTEGER NOT NULL,
                content TEXT NOT NULL,
                FOREIGN KEY (session_id, source_id)
                    REFERENCES output_sources(session_id, source_id)
                    ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_output_chunks_sess_src
                ON output_chunks (session_id, source_id, chunk_index);

            CREATE VIRTUAL TABLE IF NOT EXISTS output_chunks_porter USING fts5(
                session_id UNINDEXED,
                source_id UNINDEXED,
                chunk_index UNINDEXED,
                content,
                tokenize='porter unicode61'
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS output_chunks_trigram USING fts5(
                session_id UNINDEXED,
                source_id UNINDEXED,
                chunk_index UNINDEXED,
                content,
                tokenize='trigram'
            );
            ",
        )
        .context("failed to initialize output store FTS5 schema")?;
        Ok(())
    }

    pub fn index_output(&self, label: &str, content: &str) -> Result<IndexedSource> {
        let raw_bytes = content.len();
        let total_lines = content.lines().count();
        let chunks = chunk_text(content, MAX_CHUNK_BYTES);
        let chunk_count = chunks.len();

        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("output store mutex poisoned"))?;

        let tx = conn.transaction()?;
        let next_num: i64 = tx
            .query_row(
                "SELECT COALESCE(COUNT(*), 0) + 1 FROM output_sources WHERE session_id = ?1",
                params![self.session_id],
                |r| r.get(0),
            )
            .unwrap_or(1);
        let source_id = format!("s{next_num}");

        tx.execute(
            "INSERT INTO output_sources (session_id, source_id, label, raw_bytes, total_lines, chunk_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                self.session_id,
                source_id,
                label,
                raw_bytes as i64,
                total_lines as i64,
                chunk_count as i64
            ],
        )?;

        {
            let mut stmt_raw = tx.prepare(
                "INSERT INTO output_chunks (session_id, source_id, chunk_index, start_line, line_count, content)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            let mut stmt_porter = tx.prepare(
                "INSERT INTO output_chunks_porter (session_id, source_id, chunk_index, content) VALUES (?1, ?2, ?3, ?4)",
            )?;
            let mut stmt_trigram = tx.prepare(
                "INSERT INTO output_chunks_trigram (session_id, source_id, chunk_index, content) VALUES (?1, ?2, ?3, ?4)",
            )?;

            for (idx, chunk) in chunks.iter().enumerate() {
                let idx_i64 = idx as i64;
                stmt_raw.execute(params![
                    self.session_id,
                    source_id,
                    idx_i64,
                    chunk.start_line as i64,
                    chunk.line_count as i64,
                    chunk.content
                ])?;
                stmt_porter.execute(params![self.session_id, source_id, idx_i64, chunk.content])?;
                stmt_trigram.execute(params![
                    self.session_id,
                    source_id,
                    idx_i64,
                    chunk.content
                ])?;
            }
        }

        tx.commit()?;

        Ok(IndexedSource {
            source_id,
            label: label.to_string(),
            raw_bytes,
            total_lines,
            chunk_count,
        })
    }

    pub fn search(
        &self,
        query: &str,
        source_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let query = query.trim();
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("output store mutex poisoned"))?;

        let mut scores: ScoreMap = HashMap::new();
        let candidate_limit = (limit * 4).max(20) as i64;

        // 1. Porter-stemmed FTS5 search
        if let Some(fts_query) = sanitize_fts_query(query) {
            Self::accumulate_fts(
                &conn,
                &self.session_id,
                "output_chunks_porter",
                &fts_query,
                source_filter,
                candidate_limit,
                &mut scores,
            );
        }

        // 2. Trigram FTS5 search (requires >= 3 chars to be effective)
        if query.chars().count() >= 3 {
            let trigram_query = format!("\"{}\"", query.replace('"', "\"\""));
            Self::accumulate_fts(
                &conn,
                &self.session_id,
                "output_chunks_trigram",
                &trigram_query,
                source_filter,
                candidate_limit,
                &mut scores,
            );
        }

        // 3. Fallback substring LIKE search if FTS5 yielded nothing
        if scores.is_empty() {
            let like_pattern = format!("%{}%", escape_like(query));
            let sql = if source_filter.is_some() {
                "SELECT c.source_id, s.label, c.chunk_index, c.start_line, c.content
                 FROM output_chunks c
                 JOIN output_sources s ON s.session_id = c.session_id AND s.source_id = c.source_id
                 WHERE c.session_id = ?1 AND c.source_id = ?2 AND c.content LIKE ?3 ESCAPE '\\'
                 ORDER BY c.chunk_index ASC
                 LIMIT ?4"
            } else {
                "SELECT c.source_id, s.label, c.chunk_index, c.start_line, c.content
                 FROM output_chunks c
                 JOIN output_sources s ON s.session_id = c.session_id AND s.source_id = c.source_id
                 WHERE c.session_id = ?1 AND c.content LIKE ?2 ESCAPE '\\'
                 ORDER BY c.id ASC
                 LIMIT ?3"
            };
            if let Ok(mut stmt) = conn.prepare(sql) {
                let rows = if let Some(src) = source_filter {
                    stmt.query_map(
                        params![self.session_id, src, like_pattern, limit as i64],
                        map_chunk_row,
                    )
                } else {
                    stmt.query_map(
                        params![self.session_id, like_pattern, limit as i64],
                        map_chunk_row,
                    )
                };
                if let Ok(rows) = rows {
                    for (rank, row) in rows.flatten().enumerate() {
                        let (source_id, label, chunk_index, start_line, content) = row;
                        let rrf = 1.0 / (RRF_K + rank as f64 + 1.0);
                        scores.insert((source_id, chunk_index), (rrf, label, start_line, content));
                    }
                }
            }
        }

        let mut hits: Vec<SearchHit> = scores
            .into_iter()
            .map(
                |((source_id, chunk_index), (score, label, start_line, content))| SearchHit {
                    source_id,
                    label,
                    chunk_index,
                    start_line,
                    content,
                    score,
                },
            )
            .collect();

        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.source_id.cmp(&b.source_id))
                .then_with(|| a.chunk_index.cmp(&b.chunk_index))
        });
        hits.truncate(limit);
        Ok(hits)
    }

    pub fn read_lines(
        &self,
        source_id: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Option<(String, usize, usize)>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("output store mutex poisoned"))?;

        let source_meta: Option<(String, usize)> = conn
            .query_row(
                "SELECT label, total_lines FROM output_sources WHERE session_id = ?1 AND source_id = ?2",
                params![self.session_id, source_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize)),
            )
            .ok();

        let Some((label, total_lines)) = source_meta else {
            return Ok(None);
        };

        let start = offset.max(1);
        let end_exclusive = start.saturating_add(limit);

        let mut stmt = conn.prepare(
            "SELECT start_line, content FROM output_chunks
             WHERE session_id = ?1
               AND source_id = ?2
               AND (start_line + line_count) > ?3
               AND start_line < ?4
             ORDER BY chunk_index ASC",
        )?;

        let rows = stmt.query_map(
            params![
                self.session_id,
                source_id,
                start as i64,
                end_exclusive as i64
            ],
            |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, String>(1)?)),
        )?;

        let mut out = format!("--- {source_id} ({label}, {total_lines} lines) ---\n");
        let mut last_line = start.saturating_sub(1);
        for (chunk_start, content) in rows.flatten() {
            for (idx, line) in content.lines().enumerate() {
                let line_no = chunk_start + idx;
                if line_no < start {
                    continue;
                }
                if line_no >= end_exclusive {
                    break;
                }
                use std::fmt::Write;
                let _ = writeln!(out, "L{line_no}: {line}");
                last_line = line_no;
            }
        }

        Ok(Some((out, total_lines, last_line)))
    }

    fn accumulate_fts(
        conn: &Connection,
        session_id: &str,
        table: &str,
        fts_query: &str,
        source_filter: Option<&str>,
        candidate_limit: i64,
        scores: &mut ScoreMap,
    ) {
        let sql = if source_filter.is_some() {
            format!(
                "SELECT f.source_id, s.label, f.chunk_index, c.start_line, f.content
                 FROM {table} f
                 JOIN output_sources s ON s.session_id = f.session_id AND s.source_id = f.source_id
                 JOIN output_chunks c ON c.session_id = f.session_id AND c.source_id = f.source_id AND c.chunk_index = f.chunk_index
                 WHERE {table} MATCH ?1 AND f.session_id = ?2 AND f.source_id = ?3
                 ORDER BY bm25({table})
                 LIMIT ?4"
            )
        } else {
            format!(
                "SELECT f.source_id, s.label, f.chunk_index, c.start_line, f.content
                 FROM {table} f
                 JOIN output_sources s ON s.session_id = f.session_id AND s.source_id = f.source_id
                 JOIN output_chunks c ON c.session_id = f.session_id AND c.source_id = f.source_id AND c.chunk_index = f.chunk_index
                 WHERE {table} MATCH ?1 AND f.session_id = ?2
                 ORDER BY bm25({table})
                 LIMIT ?3"
            )
        };

        let Ok(mut stmt) = conn.prepare(&sql) else {
            return;
        };

        let mapped = if let Some(src) = source_filter {
            stmt.query_map(
                params![fts_query, session_id, src, candidate_limit],
                map_chunk_row,
            )
        } else {
            stmt.query_map(
                params![fts_query, session_id, candidate_limit],
                map_chunk_row,
            )
        };

        let Ok(rows) = mapped else {
            return;
        };

        for (rank, row) in rows.flatten().enumerate() {
            let (source_id, label, chunk_index, start_line, content) = row;
            let rrf = 1.0 / (RRF_K + rank as f64 + 1.0);
            scores
                .entry((source_id, chunk_index))
                .and_modify(|(s, _, _, _)| *s += rrf)
                .or_insert((rrf, label, start_line, content));
        }
    }
}

struct TextChunk {
    start_line: usize,
    line_count: usize,
    content: String,
}

type ScoreMap = HashMap<(String, usize), (f64, String, usize, String)>;

fn map_chunk_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, usize, usize, String)> {
    Ok((
        r.get::<_, String>(0)?,
        r.get::<_, String>(1)?,
        r.get::<_, i64>(2)? as usize,
        r.get::<_, i64>(3)? as usize,
        r.get::<_, String>(4)?,
    ))
}

fn sanitize_fts_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter_map(|tok| {
            let cleaned: String = tok
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if cleaned.is_empty() {
                None
            } else {
                Some(format!("\"{}\"", cleaned.replace('"', "")))
            }
        })
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn chunk_text(text: &str, max_bytes: usize) -> Vec<TextChunk> {
    if text.is_empty() {
        return vec![TextChunk {
            start_line: 1,
            line_count: 0,
            content: String::new(),
        }];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_start_line = 1usize;
    let mut current_lines = 0usize;
    let mut line_no = 1usize;

    for line in text.split_inclusive('\n') {
        if line.len() > max_bytes {
            if !current.is_empty() {
                chunks.push(TextChunk {
                    start_line: current_start_line,
                    line_count: current_lines,
                    content: std::mem::take(&mut current),
                });
                current_lines = 0;
            }
            let mut start = 0;
            while start < line.len() {
                let mut end = (start + max_bytes).min(line.len());
                while end > start && !line.is_char_boundary(end) {
                    end -= 1;
                }
                if end == start {
                    end = line.len();
                }
                chunks.push(TextChunk {
                    start_line: line_no,
                    line_count: 1,
                    content: line[start..end].to_string(),
                });
                start = end;
            }
            line_no += 1;
            current_start_line = line_no;
            continue;
        }

        if !current.is_empty() && current.len() + line.len() > max_bytes {
            chunks.push(TextChunk {
                start_line: current_start_line,
                line_count: current_lines,
                content: std::mem::take(&mut current),
            });
            current_start_line = line_no;
            current_lines = 0;
        }
        if current.is_empty() {
            current_start_line = line_no;
        }
        current.push_str(line);
        current_lines += 1;
        line_no += 1;
    }

    if !current.is_empty() {
        chunks.push(TextChunk {
            start_line: current_start_line,
            line_count: current_lines,
            content: current,
        });
    }
    chunks
}
