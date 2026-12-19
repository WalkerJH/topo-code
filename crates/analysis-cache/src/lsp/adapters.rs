//! Thin per-pack adapters normalizing language-server quirks.
//!
//! Each adapter owns the pack-specific pieces that would otherwise leak into the session
//! supervisor or semantic layer: supported paths, document language IDs, startup/indexing
//! behavior, fallback readiness, and open-file-only diagnostics behavior.

use code_analysis::lang::LanguageId;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

pub(crate) trait LspPackAdapter: Send + Sync {
    fn pack_id(&self) -> &'static str;
    /// Topo Code tree-sitter language key (`ts`, `rust`, `go`).
    fn language_key(&self) -> &'static str;
    fn supports_path(&self, path: &str) -> bool;
    /// LSP `languageId` for `textDocument/didOpen`.
    fn language_id_for_path(&self, path: &str) -> Option<&'static str>;
    /// Servers that index asynchronously after `initialized` report `Indexing` until progress
    /// completes; others are usable immediately after `initialized`.
    fn indexes_on_start(&self) -> bool {
        false
    }
    /// Safety valve for servers that index but never emit `$/progress` (e.g. rust-analyzer
    /// with progress disabled). `None` means no fallback timer is used.
    fn fallback_ready_delay(&self) -> Option<Duration> {
        None
    }
    /// Servers that only publish diagnostics for open documents require candidates to be
    /// temporarily opened and then closed.
    fn temporary_open_candidate_callers(&self) -> bool {
        false
    }
    /// Optional `initializationOptions` merged into the `initialize` request.
    fn initialization_options(&self, _repo: &Path, _target: &Path) -> Option<Value> {
        None
    }
}

struct RustPackAdapter;

impl LspPackAdapter for RustPackAdapter {
    fn pack_id(&self) -> &'static str {
        "rust"
    }

    fn language_key(&self) -> &'static str {
        "rust"
    }

    fn supports_path(&self, path: &str) -> bool {
        matches!(LanguageId::from_path(path), Some(LanguageId::Rust))
    }

    fn language_id_for_path(&self, path: &str) -> Option<&'static str> {
        self.supports_path(path).then_some("rust")
    }

    fn indexes_on_start(&self) -> bool {
        true
    }

    fn fallback_ready_delay(&self) -> Option<Duration> {
        Some(Duration::from_secs(2))
    }
}

struct TypeScriptPackAdapter;

impl LspPackAdapter for TypeScriptPackAdapter {
    fn pack_id(&self) -> &'static str {
        "typescript"
    }

    fn language_key(&self) -> &'static str {
        "ts"
    }

    fn supports_path(&self, path: &str) -> bool {
        matches!(
            LanguageId::from_path(path),
            Some(LanguageId::TypeScript | LanguageId::Tsx)
        )
    }

    fn language_id_for_path(&self, path: &str) -> Option<&'static str> {
        match LanguageId::from_path(path) {
            Some(LanguageId::TypeScript) => Some("typescript"),
            Some(LanguageId::Tsx) => Some("typescriptreact"),
            _ => None,
        }
    }

    fn temporary_open_candidate_callers(&self) -> bool {
        true
    }
}

struct GoPackAdapter;

impl LspPackAdapter for GoPackAdapter {
    fn pack_id(&self) -> &'static str {
        "go"
    }

    fn language_key(&self) -> &'static str {
        "go"
    }

    fn supports_path(&self, path: &str) -> bool {
        Path::new(path)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext == "go")
    }

    fn language_id_for_path(&self, path: &str) -> Option<&'static str> {
        self.supports_path(path).then_some("go")
    }

    fn indexes_on_start(&self) -> bool {
        true
    }

    fn fallback_ready_delay(&self) -> Option<Duration> {
        Some(Duration::from_secs(2))
    }
}

static ADAPTERS: [&'static dyn LspPackAdapter; 3] = [
    &TypeScriptPackAdapter,
    &RustPackAdapter,
    &GoPackAdapter,
];

pub(crate) fn adapter_for_pack(pack_id: &str) -> Option<&'static dyn LspPackAdapter> {
    ADAPTERS
        .iter()
        .copied()
        .find(|adapter| adapter.pack_id() == pack_id)
}

pub(crate) fn adapter_for_path(path: &str) -> Option<&'static dyn LspPackAdapter> {
    ADAPTERS
        .iter()
        .copied()
        .find(|adapter| adapter.supports_path(path))
}

pub(crate) fn known_pack_id(pack_id: &str) -> Option<&'static str> {
    adapter_for_pack(pack_id).map(|adapter| adapter.pack_id())
}
