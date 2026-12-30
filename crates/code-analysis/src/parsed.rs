use crate::boundary::ContentHash;
use crate::lang::{LanguageId, ParseOptions, ParsedFile, parse_file_with_options};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Outcome of analyzing one path/content-hash pair. Distinguishes "never parsed" (missing
/// cache entry) from analyzed-but-unusable files.
#[derive(Clone)]
pub enum ParsedOutcome {
    Parsed(Arc<ParsedFile>),
    DecodeError,
    ParseError,
}

impl std::fmt::Debug for ParsedOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parsed(pf) => f
                .debug_struct("Parsed")
                .field("path", &pf.path)
                .field("lang", &pf.lang)
                .field("has_errors", &pf.has_errors)
                .finish(),
            Self::DecodeError => f.write_str("DecodeError"),
            Self::ParseError => f.write_str("ParseError"),
        }
    }
}

/// Throwaway in-memory parsed state keyed by `(repo-relative path, content hash)`.
///
/// Holds the raw source plus tree-sitter tree (via `ParsedFile`) for current changed/dirty files.
/// Shared between the repo index refresh and worktree-delta folding so each after-side is
/// parsed once and before-side parses are reused by content hash.
#[derive(Debug, Default)]
pub struct ParsedStateCache {
    entries: HashMap<String, HashMap<ContentHash, ParsedOutcome>>,
    parse_count: usize,
}

impl ParsedStateCache {
    pub fn parse_count(&self) -> usize {
        self.parse_count
    }

    pub fn len(&self) -> usize {
        self.entries.values().map(HashMap::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.values().all(HashMap::is_empty)
    }

    pub fn get(&self, path: &str, hash: ContentHash) -> Option<&ParsedOutcome> {
        self.entries
            .get(path)
            .and_then(|versions| versions.get(&hash))
    }

    pub fn insert(&mut self, path: String, hash: ContentHash, outcome: ParsedOutcome) {
        self.entries.entry(path).or_default().insert(hash, outcome);
    }

    /// Drops cached versions for `path` outside `live_hashes`.
    pub fn retain_path_hashes(&mut self, path: &str, live_hashes: &HashSet<ContentHash>) {
        let Some(versions) = self.entries.get_mut(path) else {
            return;
        };
        versions.retain(|hash, _| live_hashes.contains(hash));
        if versions.is_empty() {
            self.entries.remove(path);
        }
    }

    /// Drops every cached entry not present in `live`.
    pub fn retain_live(&mut self, live: &HashMap<String, HashSet<ContentHash>>) {
        self.entries.retain(|path, versions| {
            let Some(live_hashes) = live.get(path) else {
                return false;
            };
            versions.retain(|hash, _| live_hashes.contains(hash));
            !versions.is_empty()
        });
    }

    /// Inserts an outcome computed outside the cache (e.g. in a parallel batch) while counting
    /// it as a fresh parse.
    pub fn insert_counted(&mut self, path: String, hash: ContentHash, outcome: ParsedOutcome) {
        self.parse_count += 1;
        self.insert(path, hash, outcome);
    }

    /// Decodes and parses raw bytes, reusing a cached outcome for the same path/content hash.
    pub fn parse_raw(
        &mut self,
        path: &str,
        lang: LanguageId,
        bytes: &[u8],
        options: ParseOptions,
    ) -> ParsedOutcome {
        let hash = ContentHash::hash_bytes(bytes);
        if let Some(cached) = self.get(path, hash) {
            return cached.clone();
        }
        let outcome = parse_outcome_uncached(path, lang, bytes, options);
        self.parse_count += 1;
        self.insert(path.to_string(), hash, outcome.clone());
        outcome
    }
}

pub fn parse_outcome_uncached(
    path: &str,
    lang: LanguageId,
    bytes: &[u8],
    options: ParseOptions,
) -> ParsedOutcome {
    match std::str::from_utf8(bytes) {
        Ok(source) => parse_source_outcome_uncached(path, lang, source, options),
        Err(_) => ParsedOutcome::DecodeError,
    }
}

pub fn parse_source_outcome_uncached(
    path: &str,
    lang: LanguageId,
    source: &str,
    options: ParseOptions,
) -> ParsedOutcome {
    match parse_file_with_options(path, lang, source, options) {
        Ok(pf) if !pf.has_errors => ParsedOutcome::Parsed(Arc::new(pf)),
        _ => ParsedOutcome::ParseError,
    }
}
