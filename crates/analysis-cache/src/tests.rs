use super::*;
use change_analysis::{
    compute_delta, compute_delta_from_files, compute_delta_unified_with_cache,
    compute_delta_with_index, enrich_cached_delta, enrich_delta,
};
use change_model::SymbolRole;
use code_analysis::lang::{LanguageId, ParseOptions, parse_file_with_options};
use code_analysis::ParsedStateCache;
use repo_git::{ChangedFile, FileStatus};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(1);

    fn init_temp_repo(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "topo_code_cache_test_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();

        assert!(
            Command::new("git")
                .current_dir(&dir)
                .args(["init"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&dir)
                .args(["config", "user.email", "test@topo-code.dev"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&dir)
                .args(["config", "user.name", "Topo Code Test"])
                .status()
                .unwrap()
                .success()
        );
        dir
    }

    fn write_and_bump_mtime(path: &Path, content: &str, bump_secs: u64) {
        std::fs::write(path, content).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        let meta = file.metadata().unwrap();
        let next_mtime = meta
            .modified()
            .unwrap_or_else(|_| SystemTime::now())
            + Duration::from_secs(bump_secs);
        file.set_modified(next_mtime).unwrap();
    }

    #[test]
    fn cache_reuses_unchanged_files_across_repeated_refreshes() {
        let repo = init_temp_repo("reuse");
        std::fs::write(repo.join("src/lib.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
        std::fs::write(repo.join("src/util.rs"), "pub fn beta() -> i32 { 2 }\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        let mut cache = RepoIndexCache::new();
        let (idx1, stats1) = cache.get_or_refresh_with_stats(&repo).unwrap();
        assert_eq!(
            stats1,
            IndexRefreshStats {
                reused_files: 0,
                parsed_files: 2,
                removed_files: 0,
            }
        );
        let outline1 = idx1.repo_outline(Some(10));
        assert!(outline1.contains("pub fn alpha"));
        assert!(outline1.contains("pub fn beta"));

        let (idx2, stats2) = cache.get_or_refresh_with_stats(&repo).unwrap();
        assert_eq!(
            stats2,
            IndexRefreshStats {
                reused_files: 2,
                parsed_files: 0,
                removed_files: 0,
            }
        );
        assert_eq!(idx2.repo_outline(Some(10)), outline1);

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn cache_refreshes_only_modified_files_on_mtime_change() {
        let repo = init_temp_repo("modify");
        std::fs::write(
            repo.join("src/main.rs"),
            "use crate::util::helper;\npub fn entry() { helper(); }\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("src/util.rs"),
            "pub fn helper() {}\n",
        )
        .unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        let mut cache = RepoIndexCache::new();
        let (_, stats1) = cache.get_or_refresh_with_stats(&repo).unwrap();
        assert_eq!(stats1.parsed_files, 2);

        // Modify only src/main.rs (with bumped mtime); src/util.rs stays untouched.
        write_and_bump_mtime(
            &repo.join("src/main.rs"),
            "use crate::util::helper;\npub fn entry_v2() { helper(); }\n",
            5,
        );

        let (idx2, stats2) = cache.get_or_refresh_with_stats(&repo).unwrap();
        assert_eq!(
            stats2,
            IndexRefreshStats {
                reused_files: 1,
                parsed_files: 1,
                removed_files: 0,
            }
        );

        let outline = idx2.repo_outline(Some(10));
        assert!(!outline.contains("pub fn entry "));
        assert!(outline.contains("pub fn entry_v2"));
        assert!(outline.contains("pub fn helper"));

        let hood = idx2
            .symbol_neighborhood_with_file("helper", "callers", None)
            .unwrap();
        assert!(hood.contains("entry_v2"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn cache_evicts_deleted_files_and_indexes_added_files() {
        let repo = init_temp_repo("delete_add");
        std::fs::write(repo.join("src/keep.rs"), "pub fn keep_fn() {}\n").unwrap();
        std::fs::write(repo.join("src/tracked_drop.rs"), "pub fn dropped_fn() {}\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        let mut cache = RepoIndexCache::new();
        let (_, stats1) = cache.get_or_refresh_with_stats(&repo).unwrap();
        assert_eq!(stats1.parsed_files, 2);

        // Delete tracked file from working tree (without git rm) and add a new untracked file.
        std::fs::remove_file(repo.join("src/tracked_drop.rs")).unwrap();
        std::fs::write(repo.join("src/added.rs"), "pub fn added_fn() {}\n").unwrap();

        let (idx2, stats2) = cache.get_or_refresh_with_stats(&repo).unwrap();
        assert_eq!(
            stats2,
            IndexRefreshStats {
                reused_files: 1,
                parsed_files: 1,
                removed_files: 1,
            }
        );

        let outline = idx2.repo_outline(Some(10));
        assert!(outline.contains("pub fn keep_fn"));
        assert!(outline.contains("pub fn added_fn"));
        assert!(!outline.contains("dropped_fn"));
        assert!(idx2.files.iter().all(|f| f.path != "src/tracked_drop.rs"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn indexes_rust_2024_let_chains_without_parse_errors() {
        let src = r#"
pub fn check(opt: Option<i32>, flag: bool) -> bool {
    if let Some(v) = opt
        && v > 0
        && flag
    {
        return true;
    }
    false
}
"#;
        let parsed = parse_file_with_options(
            "src/let_chain.rs",
            LanguageId::Rust,
            src,
            ParseOptions::default(),
        )
        .unwrap();
        assert!(!parsed.has_errors);
        assert!(parsed.symbols.iter().any(|s| s.name == "check"));
    }

    #[test]
    fn refresh_batch_warms_incrementally_and_enrich_cached_delta_matches_full() {
        let repo = init_temp_repo("batch_enrich");
        std::fs::write(repo.join("src/api.rs"), "pub fn compute(x: i32) -> i32 { x + 1 }\n")
            .unwrap();
        std::fs::write(
            repo.join("src/caller.rs"),
            "use crate::api::compute;\npub fn run() -> i32 { compute(1) }\n",
        )
        .unwrap();
        std::fs::write(repo.join("src/other.rs"), "pub fn noop() {}\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        // Modify src/api.rs in working tree
        std::fs::write(
            repo.join("src/api.rs"),
            "pub fn compute(x: i32, y: i32) -> i32 { x + y }\n",
        )
        .unwrap();

        let mut parsed_cache = ParsedStateCache::default();
        let mut unriched = compute_delta_unified_with_cache(
            &repo,
            "HEAD",
            None,
            &mut parsed_cache,
        )
        .unwrap();
        assert!(!unriched.symbols.iter().any(|n| n.role == SymbolRole::Context));

        // Warm index in 1-file batches
        let mut cache = RepoIndexCache::new();
        let mut batches = 0;
        loop {
            let status = cache.refresh_batch(&repo, 1).unwrap();
            batches += 1;
            if !status.has_more {
                break;
            }
        }
        assert_eq!(batches, 3);
        assert!(cache.is_warm(&repo));

        let index = cache.get_or_refresh(&repo).unwrap();
        enrich_cached_delta(index, &mut unriched);

        let full = compute_delta_with_index(&repo, "HEAD", None, index).unwrap();
        assert_eq!(unriched.symbols.len(), full.symbols.len());
        assert!(
            unriched
                .symbols
                .iter()
                .any(|n| n.role == SymbolRole::Context && n.name == "run")
        );
        assert_eq!(
            unriched.groups[0].stats.impacted_unchanged_callers,
            full.groups[0].stats.impacted_unchanged_callers
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn disk_cache_persists_across_restarts_and_incrementally_updates() {
        let repo = init_temp_repo("disk_persist");
        let db_path = repo.join(".test_index_cache.db");
        std::fs::write(repo.join("src/a.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
        std::fs::write(repo.join("src/b.rs"), "pub fn beta() -> i32 { 2 }\n").unwrap();
        std::fs::write(repo.join("src/broken.rs"), "pub fn broken( { \n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        // Session 1: cold parse populates SQLite + postcard cache.
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let (idx, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(stats.parsed_files, 3);
            assert_eq!(stats.reused_files, 0);
            assert!(idx.repo_outline(Some(10)).contains("pub fn alpha"));
        }

        // Session 2: cold process immediately hydrates warm cache with 0 re-parses (including broken file).
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            assert!(cache.hydrate_from_disk(&repo));
            assert!(cache.is_warm(&repo));
            let (idx, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(
                stats,
                IndexRefreshStats {
                    reused_files: 3,
                    parsed_files: 0,
                    removed_files: 0,
                }
            );
            assert!(idx.repo_outline(Some(10)).contains("pub fn alpha"));
            assert!(idx.repo_outline(Some(10)).contains("pub fn beta"));
        }

        // Modify src/a.rs and remove src/b.rs between restarts.
        write_and_bump_mtime(
            &repo.join("src/a.rs"),
            "pub fn alpha_v2() -> i32 { 10 }\n",
            5,
        );
        std::fs::remove_file(repo.join("src/b.rs")).unwrap();

        // Session 3: only the modified file is re-parsed and deleted file is evicted from disk.
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let (idx, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(
                stats,
                IndexRefreshStats {
                    reused_files: 1, // broken.rs negative-cache stamp reused
                    parsed_files: 1, // a.rs re-parsed
                    removed_files: 1, // b.rs evicted
                }
            );
            let outline = idx.repo_outline(Some(10));
            assert!(outline.contains("pub fn alpha_v2"));
            assert!(!outline.contains("pub fn beta"));
        }

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn disk_cache_resumes_partial_warmup_across_restarts() {
        let repo = init_temp_repo("disk_partial");
        let db_path = repo.join(".test_partial_cache.db");
        std::fs::write(repo.join("src/one.rs"), "pub fn one() {}\n").unwrap();
        std::fs::write(repo.join("src/two.rs"), "pub fn two() {}\n").unwrap();
        std::fs::write(repo.join("src/three.rs"), "pub fn three() {}\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        // Session 1: parse only 1 of 3 files, then exit mid-warmup.
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let step = cache.refresh_batch(&repo, 1).unwrap();
            assert!(step.has_more);
            assert_eq!(step.stats.parsed_files, 1);
            assert!(!cache.is_warm(&repo));
        }

        // Session 2: hydrate partial cache (not yet warm), resume and only parse remaining 2 files.
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            assert!(!cache.hydrate_from_disk(&repo));
            let step = cache.refresh_batch(&repo, 10).unwrap();
            assert!(!step.has_more);
            assert_eq!(step.stats.reused_files, 1);
            assert_eq!(step.stats.parsed_files, 2);
            assert!(cache.is_warm(&repo));
        }

        // Session 3: now fully warm on disk.
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            assert!(cache.hydrate_from_disk(&repo));
            let (_, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(stats.reused_files, 3);
            assert_eq!(stats.parsed_files, 0);
        }

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn disk_cache_lists_and_deletes_repos_by_key() {
        let repo = init_temp_repo("disk_list_delete");
        let db_path = repo.join(".test_list_cache.db");
        std::fs::write(repo.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(repo.join("src/b.rs"), "pub fn b() {}\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        let mut cache = RepoIndexCache::open(&db_path).unwrap();
        cache.get_or_refresh(&repo).unwrap();
        let listed = cache.list_disk_repos().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].file_count, 2);
        assert!(listed[0].complete);

        let key = listed[0].repo_key.clone();
        cache.delete_repo_by_key(&key).unwrap();
        assert!(cache.list_disk_repos().unwrap().is_empty());
        assert!(!cache.is_warm(&repo));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn restart_verifies_all_hashes_and_reuses_unchanged_extraction() {
        let repo = init_temp_repo("hash_verify");
        let db_path = repo.join(".test_manifest_hash.db");
        std::fs::write(repo.join("src/a.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
        std::fs::write(repo.join("src/b.rs"), "pub fn beta() -> i32 { 2 }\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let gen1;
        let hash_a_v1;
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let (_, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(stats.parsed_files, 2);
            let manifest = cache.working_manifest(&repo).unwrap();
            assert!(manifest.complete);
            assert_eq!(manifest.entries.len(), 2);
            gen1 = manifest.generation;
            hash_a_v1 = manifest.entries["src/a.rs"];
            assert!(gen1 > 0);
        }

        // Restart with unchanged files: every supported file is re-hashed, but persisted
        // extraction is reused with zero re-parses.
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let status = cache.verify_manifest(&repo).unwrap();
            assert!(!status.has_more);
            assert_eq!(status.stats.reused_files, 2);
            assert_eq!(status.stats.parsed_files, 0);
            let (_, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(stats.reused_files, 2);
            assert_eq!(stats.parsed_files, 0);
            let manifest = cache.working_manifest(&repo).unwrap();
            assert_eq!(manifest.generation, gen1);
            assert_eq!(manifest.entries["src/a.rs"], hash_a_v1);
        }

        // Same-size edit that preserves the old mtime must still be caught by restart hashing.
        let full_a = repo.join("src/a.rs");
        let old_mtime = std::fs::metadata(&full_a).unwrap().modified().unwrap();
        std::fs::write(&full_a, "pub fn alpha() -> i32 { 2 }\n").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&full_a)
            .unwrap()
            .set_modified(old_mtime)
            .unwrap();

        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let status = cache.verify_manifest(&repo).unwrap();
            assert!(status.has_more);
            assert_eq!(status.stats.reused_files, 1); // b.rs hash matched
            assert_eq!(status.stats.parsed_files, 0);
            loop {
                let step = cache.refresh_batch(&repo, 10).unwrap();
                if !step.has_more {
                    break;
                }
            }
            let manifest = cache.working_manifest(&repo).unwrap();
            assert_ne!(manifest.entries["src/a.rs"], hash_a_v1);
            assert!(manifest.generation > gen1);
            let outline = cache.get_or_refresh(&repo).unwrap().repo_outline(Some(10));
            assert!(outline.contains("alpha"));
        }

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn invalid_utf8_is_supported_but_degrades_and_reuses_hash_outcome() {
        let repo = init_temp_repo("invalid_utf8");
        let db_path = repo.join(".test_invalid_utf8.db");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/ok.rs"), "pub fn ok() {}\n").unwrap();
        std::fs::write(repo.join("src/bad.rs"), [0xff, 0xfe, 0x00, 0x01]).unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let (idx, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(stats.parsed_files, 2);
            assert!(idx.files.iter().any(|f| f.path == "src/ok.rs"));
            assert!(!idx.files.iter().any(|f| f.path == "src/bad.rs"));
            assert!(cache.working_manifest(&repo).unwrap().entries.contains_key("src/bad.rs"));
        }
        {
            let mut cache = RepoIndexCache::open(&db_path).unwrap();
            let (_, stats) = cache.get_or_refresh_with_stats(&repo).unwrap();
            assert_eq!(stats.reused_files, 2);
            assert_eq!(stats.parsed_files, 0);
        }

        // Working-tree delta degrades invalid UTF-8 to a file-level decode_error entry.
        std::fs::write(repo.join("src/new_bad.ts"), [0xff, 0xfe, 0x00]).unwrap();
        let delta = compute_delta(&repo, "HEAD", None).unwrap();
        assert!(delta.symbols.is_empty());
        assert!(delta
            .files
            .iter()
            .any(|u| u.file == "src/new_bad.ts" && u.reason == "decode_error"));
        assert!(delta.files.iter().all(|u| u.unified_diff.is_empty()));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn manifest_completes_while_partial_context_warms() {
        let repo = init_temp_repo("partial_manifest");
        std::fs::write(repo.join("src/one.rs"), "pub fn one() {}\n").unwrap();
        std::fs::write(repo.join("src/two.rs"), "pub fn two() {}\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        let status = cache.verify_manifest(&repo).unwrap();
        assert!(status.has_more);
        assert!(cache.working_manifest(&repo).unwrap().complete);
        assert!(!cache.is_warm(&repo));
        assert!(cache.get_cached_index(&repo).is_none());

        let step = cache.refresh_batch(&repo, 1).unwrap();
        assert!(step.has_more);
        assert!(!cache.is_warm(&repo));
        let step = cache.refresh_batch(&repo, 1).unwrap();
        assert!(!step.has_more);
        assert!(cache.is_warm(&repo));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn snapshot_refresh_shares_after_parse_with_delta_and_reuses_before_parse() {
        let repo = init_temp_repo("shared_parse");
        std::fs::write(
            repo.join("src/a.ts"),
            "export function alpha(x: number) { return x + 1; }\n",
        )
        .unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        let parses_after_warm = cache.parsed_parse_count(&repo).unwrap();
        assert_eq!(parses_after_warm, 1);

        // Watcher/refresh path: after-side parsed once and shared with context + delta folding.
        std::fs::write(
            repo.join("src/a.ts"),
            "export function alpha(x: number) { return x + 2; }\nexport function beta() { return 3; }\n",
        )
        .unwrap();
        let stats = cache.sync_paths(&repo, &["src/a.ts".to_string()]).unwrap();
        assert_eq!(stats.parsed_files, 1);
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_after_warm + 1);
        assert!(cache
            .get_cached_index(&repo)
            .unwrap()
            .files
            .iter()
            .any(|f| f.symbols.iter().any(|s| s.name == "beta")));

        let delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(delta.symbols.iter().any(|n| n.name == "alpha"));
        assert!(delta.symbols.iter().any(|n| n.name == "beta"));
        // After-side hit the refresh cache; before-side hit the warm cache for HEAD's content.
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_after_warm + 1);

        // A second edit still reuses HEAD's before-side content plus the new after-side parse.
        std::fs::write(
            repo.join("src/a.ts"),
            "export function alpha(x: number) { return x + 3; }\n",
        )
        .unwrap();
        cache.sync_paths(&repo, &["src/a.ts".to_string()]).unwrap();
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_after_warm + 2);
        let delta2 = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(delta2.symbols.iter().any(|n| n.name == "alpha"));
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_after_warm + 2);

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn parsed_cache_prunes_historical_versions_and_deleted_paths() {
        let repo = init_temp_repo("parsed_cache_prune");
        let alpha_base = "export function alpha() { return 0; }\n";
        let beta_base = "export function beta() { return 0; }\n";
        std::fs::write(repo.join("src/a.ts"), alpha_base).unwrap();
        std::fs::write(repo.join("src/b.ts"), beta_base).unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        assert_eq!(cache.parsed_cache_len(&repo), Some(2));

        for i in 1..=5 {
            let next = format!("export function alpha() {{ return {i}; }}\n");
            std::fs::write(repo.join("src/a.ts"), next).unwrap();
            cache
                .sync_paths(&repo, &["src/a.ts".to_string()])
                .unwrap();
            assert!(cache.parsed_cache_len(&repo).unwrap() <= 4);

            let mut delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
            cache.materialize_delta_projections(&repo, &mut delta).unwrap();
            let alpha = delta
                .symbols
                .iter()
                .find(|n| n.name == "alpha")
                .expect("changed alpha symbol");
            assert!(alpha.text_diff.is_some());
            // HEAD baseline + current working content for a.ts + unchanged b.ts.
            assert_eq!(cache.parsed_cache_len(&repo), Some(3));
        }

        // Edit then delete b.ts: the old working version is pruned once the delta references
        // only HEAD's before-side for the deleted file.
        std::fs::write(
            repo.join("src/b.ts"),
            "export function beta() { return 9; }\n",
        )
        .unwrap();
        cache.sync_paths(&repo, &["src/b.ts".to_string()]).unwrap();
        cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert_eq!(cache.parsed_cache_len(&repo), Some(4));

        std::fs::remove_file(repo.join("src/b.ts")).unwrap();
        cache.sync_paths(&repo, &["src/b.ts".to_string()]).unwrap();
        let mut deleted_delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        cache
            .materialize_delta_projections(&repo, &mut deleted_delta)
            .unwrap();
        let deleted_beta = deleted_delta
            .symbols
            .iter()
            .find(|n| n.name == "beta")
            .expect("deleted beta symbol");
        assert!(deleted_beta.text_diff.is_some());
        assert_eq!(cache.parsed_cache_len(&repo), Some(3));

        // After the deletion is committed, b.ts is no longer referenced by the snapshot or delta.
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(["add", "src/b.ts"])
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(["commit", "-m", "remove b"])
            .status()
            .unwrap()
            .success());
        let delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(delta.symbols.iter().all(|n| n.name != "beta"));
        assert_eq!(cache.parsed_cache_len(&repo), Some(2));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn parsed_cache_stays_bounded_between_delta_computations() {
        let repo = init_temp_repo("parsed_cache_sync_only");
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 0; }\n").unwrap();
        std::fs::write(repo.join("src/b.ts"), "export function beta() { return 0; }\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        assert_eq!(cache.parsed_cache_len(&repo), Some(2));

        for i in 1..=10 {
            let next = format!("export function alpha() {{ return {i}; }}\n");
            std::fs::write(repo.join("src/a.ts"), next).unwrap();
            cache
                .sync_paths(&repo, &["src/a.ts".to_string()])
                .unwrap();
            // Only the previous snapshot version and current version remain for a.ts.
            assert_eq!(cache.parsed_cache_len(&repo), Some(3));
        }

        assert_snapshot_delta_matches_full(&mut cache, &repo, "after sync-only edit sequence");
        assert_eq!(cache.parsed_cache_len(&repo), Some(3));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn snapshot_delta_handles_mixed_supported_unsupported_decode_and_parse_errors() {
        let repo = init_temp_repo("mixed_delta");
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 1; }\n").unwrap();
        std::fs::write(repo.join(".topoindexignore"), "src/ignored.ts\n").unwrap();
        std::fs::write(repo.join(".topoagentignore"), "src/hidden.ts\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 2; }\n").unwrap();
        std::fs::write(repo.join("package.json"), "{\"changed\": true}\n").unwrap();
        std::fs::write(repo.join("src/bad.ts"), [0xff, 0xfe, 0x00]).unwrap();
        std::fs::write(repo.join("src/broken.ts"), "export function broken( { {\n").unwrap();
        std::fs::write(repo.join("src/ignored.ts"), "export const ignored = 1;\n").unwrap();
        std::fs::write(repo.join("src/hidden.ts"), "export const hidden = 1;\n").unwrap();

        cache
            .sync_paths(
                &repo,
                &[
                    "src/a.ts".to_string(),
                    "package.json".to_string(),
                    "src/bad.ts".to_string(),
                    "src/broken.ts".to_string(),
                    "src/ignored.ts".to_string(),
                    "src/hidden.ts".to_string(),
                ],
            )
            .unwrap();

        let manifest = cache.working_manifest(&repo).unwrap();
        assert!(manifest.entries.contains_key("src/a.ts"));
        assert!(manifest.entries.contains_key("src/bad.ts"));
        assert!(manifest.entries.contains_key("src/broken.ts"));
        assert!(!manifest.entries.contains_key("package.json"));
        assert!(!manifest.entries.contains_key("src/ignored.ts"));
        assert!(!manifest.entries.contains_key("src/hidden.ts"));

        let delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(delta.symbols.iter().any(|n| n.name == "alpha"));
        assert!(delta
            .files
            .iter()
            .any(|u| u.file == "src/bad.ts" && u.reason == "decode_error"));
        assert!(delta
            .files
            .iter()
            .any(|u| u.file == "src/broken.ts" && u.reason == "parse_error"));
        assert!(delta.files.iter().any(|u| {
            u.file == "package.json" && u.reason == "unsupported_language"
        }));
        assert!(delta.files.iter().all(|u| {
            u.file != "src/ignored.ts" && u.file != "src/hidden.ts"
        }));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn snapshot_delta_tracks_css_only_changes_via_sync_paths() {
        let repo = init_temp_repo("css_only_delta");
        std::fs::write(repo.join("src/styles.css"), ".btn { color: red; }\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        let initial = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(initial.symbols.is_empty());
        assert!(initial.files.is_empty());

        std::fs::write(repo.join("src/styles.css"), ".btn { color: blue; }\n").unwrap();
        cache.sync_paths(&repo, &["src/styles.css".to_string()]).unwrap();
        let updated = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(updated.symbols.is_empty());
        assert_eq!(updated.files.len(), 1);
        assert_eq!(updated.files[0].file, "src/styles.css");
        assert_eq!(updated.files[0].reason, "unsupported_language");
        assert!(updated.files[0].unified_diff.contains("color: blue"));

        // Reverting removes the raw file diff again.
        std::fs::write(repo.join("src/styles.css"), ".btn { color: red; }\n").unwrap();
        cache.sync_paths(&repo, &["src/styles.css".to_string()]).unwrap();
        let reverted = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(reverted.files.is_empty());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn safety_net_rehashes_missed_same_size_same_mtime_edit() {
        let repo = init_temp_repo("safety_net");
        let file = repo.join("src/a.rs");
        std::fs::write(&file, "pub fn old_fn() {}\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        let old_hash = cache.working_manifest(&repo).unwrap().entries["src/a.rs"];
        let old_mtime = std::fs::metadata(&file).unwrap().modified().unwrap();

        // Simulate a missed watcher event with a same-size edit whose mtime stays unchanged.
        std::fs::write(&file, "pub fn new_fn() {}\n").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(old_mtime)
            .unwrap();

        let stats = cache.safety_net_reconcile(&repo).unwrap();
        assert_eq!(stats.parsed_files, 1);
        assert_ne!(cache.working_manifest(&repo).unwrap().entries["src/a.rs"], old_hash);
        let outline = cache.get_cached_index(&repo).unwrap().repo_outline(Some(10));
        assert!(outline.contains("new_fn"));
        assert!(!outline.contains("old_fn"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn snapshot_delta_covers_modify_add_delete_untracked_and_rename() {
        let repo = init_temp_repo("worktree_cases");
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 1; }\n").unwrap();
        std::fs::write(
            repo.join("src/del.ts"),
            "export function gone(input: string): string {\n  const first = input.trim();\n  const second = first.toUpperCase();\n  return `${second}!`;\n}\n",
        )
        .unwrap();
        std::fs::write(repo.join("src/old.ts"), "export function moved() { return 1; }\n").unwrap();
        std::fs::write(repo.join(".topoindexignore"), "src/ignored.ts\n").unwrap();
        std::fs::write(repo.join(".topoagentignore"), "src/hidden.ts\n").unwrap();
        std::fs::write(repo.join("package.json"), "{\"v\":1}\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        std::fs::write(
            repo.join("src/a.ts"),
            "export function alpha() { return 2; }\nexport function beta() { return 1; }\n",
        )
        .unwrap();
        std::fs::remove_file(repo.join("src/del.ts")).unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["mv", "src/old.ts", "src/new.ts"]).status().unwrap().success());
        std::fs::write(repo.join("src/untracked.ts"), "export function fresh() { return 1; }\n").unwrap();
        std::fs::write(repo.join("src/ignored.ts"), "export const ignored = 1;\n").unwrap();
        std::fs::write(repo.join("src/hidden.ts"), "export const hidden = 1;\n").unwrap();
        std::fs::write(repo.join("package.json"), "{\"v\":2}\n").unwrap();

        cache
            .sync_paths(
                &repo,
                &[
                    "src/a.ts".to_string(),
                    "src/del.ts".to_string(),
                    "src/old.ts".to_string(),
                    "src/new.ts".to_string(),
                    "src/untracked.ts".to_string(),
                    "src/ignored.ts".to_string(),
                    "src/hidden.ts".to_string(),
                    "package.json".to_string(),
                ],
            )
            .unwrap();

        let delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(delta.symbols.iter().any(|n| {
            n.name == "alpha"
                && (n.ops.contains(&change_model::EditOp::BodyEdited)
                    || n.ops.contains(&change_model::EditOp::BodyRewritten))
        }));
        assert!(delta.symbols.iter().any(|n| n.name == "beta" && n.ops.contains(&change_model::EditOp::Created)));
        assert!(delta.symbols.iter().any(|n| n.name == "gone" && n.ops.contains(&change_model::EditOp::Deleted)));
        assert!(delta.symbols.iter().any(|n| n.name == "fresh"));
        assert!(delta.symbols.iter().any(|n| n.name == "moved"));
        assert!(delta.files.iter().any(|u| {
            u.file == "package.json" && u.reason == "unsupported_language"
        }));
        assert!(delta.files.iter().all(|u| {
            u.file != "src/ignored.ts" && u.file != "src/hidden.ts"
        }));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn batch_sync_applies_multi_file_watcher_batch_atomically() {
        let repo = init_temp_repo("batch_atomic");
        std::fs::write(repo.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(repo.join("src/b.rs"), "pub fn b() {}\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        let gen_before = cache.working_manifest(&repo).unwrap().generation;

        std::fs::write(repo.join("src/a.rs"), "pub fn a_v2() {}\n").unwrap();
        std::fs::write(repo.join("src/c.rs"), "pub fn c() {}\n").unwrap();
        std::fs::remove_file(repo.join("src/b.rs")).unwrap();

        let stats = cache
            .sync_paths(
                &repo,
                &["src/a.rs".to_string(), "src/b.rs".to_string(), "src/c.rs".to_string()],
            )
            .unwrap();
        assert_eq!(stats.parsed_files, 2);
        assert_eq!(stats.removed_files, 1);
        let manifest = cache.working_manifest(&repo).unwrap();
        assert_eq!(manifest.generation, gen_before + 1);
        assert!(manifest.entries.contains_key("src/a.rs"));
        assert!(manifest.entries.contains_key("src/c.rs"));
        assert!(!manifest.entries.contains_key("src/b.rs"));
        let index = cache.get_cached_index(&repo).unwrap();
        assert!(index.files.iter().any(|f| f.symbols.iter().any(|s| s.name == "a_v2")));
        assert!(index.files.iter().any(|f| f.symbols.iter().any(|s| s.name == "c")));
        assert!(!index.files.iter().any(|f| f.path == "src/b.rs"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn lazy_projections_materialize_by_content_hash_and_reuse_cache() {
        let repo = init_temp_repo("lazy_projection");
        std::fs::write(
            repo.join("src/a.ts"),
            "export function syncOrders(orders: Order[]) {\n  const valid = orders.filter((o) => o.total > 0);\n  const payload = valid.map((o) => ({ id: o.id, amount: o.total }));\n  const result = sendBatch(payload);\n  return result.count;\n}\n",
        )
        .unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        std::fs::write(
            repo.join("src/a.ts"),
            "export function syncOrders(orders: Order[]) {\n  try {\n    const valid = orders.filter((o) => o.total > 0);\n    const payload = valid.map((o) => ({ id: o.id, amount: o.total }));\n    const result = sendBatch(payload);\n    return result.count;\n  } catch (err) {\n    logError(err);\n    return 0;\n  }\n}\n",
        )
        .unwrap();
        cache.sync_paths(&repo, &["src/a.ts".to_string()]).unwrap();

        let mut delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        let symbol = &delta.symbols[0];
        assert!(symbol.structural_hunks.is_none());
        assert!(symbol.text_diff.is_none());
        let parse_count = cache.parsed_parse_count(&repo).unwrap();

        cache.materialize_delta_projections(&repo, &mut delta).unwrap();
        let symbol = &delta.symbols[0];
        assert!(symbol
            .structural_hunks
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|h| matches!(h, change_model::StructuralHunk::Wrapper { .. })));
        assert!(symbol
            .text_diff
            .as_deref()
            .is_some_and(|d| d.contains("try {")));
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parse_count);

        // A new fold over the same content hashes is lazy again and reuses projection cache.
        let mut delta_again = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(delta_again.symbols[0].text_diff.is_none());
        cache
            .materialize_delta_projections(&repo, &mut delta_again)
            .unwrap();
        assert!(delta_again.symbols[0].text_diff.is_some());
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parse_count);

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn projection_cache_prunes_previous_delta_keys() {
        let repo = init_temp_repo("projection_prune");
        std::fs::write(
            repo.join("src/a.ts"),
            "export function syncOrders(orders: Order[]) {\n  return orders.length;\n}\n",
        )
        .unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        std::fs::write(
            repo.join("src/a.ts"),
            "export function syncOrders(orders: Order[]) {\n  const valid = orders.filter((o) => o.total > 0);\n  return valid.length;\n}\n",
        )
        .unwrap();
        cache.sync_paths(&repo, &["src/a.ts".to_string()]).unwrap();
        let mut first = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        let first_changed = first
            .symbols
            .iter()
            .filter(|n| n.role == SymbolRole::Changed)
            .count();
        assert!(first_changed > 0);
        cache.materialize_delta_projections(&repo, &mut first).unwrap();
        assert_eq!(cache.projection_cache_len(&repo), Some(first_changed));

        std::fs::write(
            repo.join("src/a.ts"),
            "export function syncOrders(orders: Order[]) {\n  const valid = orders.filter((o) => o.total > 0);\n  const payload = valid.map((o) => o.id);\n  return payload.length;\n}\n",
        )
        .unwrap();
        cache.sync_paths(&repo, &["src/a.ts".to_string()]).unwrap();
        let mut second = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        // Computing a new delta drops projections keyed by the previous content hashes.
        assert_eq!(cache.projection_cache_len(&repo), Some(0));
        cache.materialize_delta_projections(&repo, &mut second).unwrap();
        let second_changed = second
            .symbols
            .iter()
            .filter(|n| n.role == SymbolRole::Changed)
            .count();
        assert!(second_changed > 0);
        assert_eq!(cache.projection_cache_len(&repo), Some(second_changed));
        assert!(second
            .symbols
            .iter()
            .filter(|n| n.role == SymbolRole::Changed)
            .all(|n| n.text_diff.is_some()));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn sync_paths_updates_target_and_incremental_lookup_matches_full_refresh() {
        let repo = init_temp_repo("sync_lookup");
        std::fs::write(
            repo.join("src/api.rs"),
            "pub fn compute(x: i32) -> i32 { x + 1 }\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("src/caller.rs"),
            "use crate::api::compute;\npub fn run() -> i32 { compute(1) }\n",
        )
        .unwrap();
        std::fs::write(repo.join("src/other.rs"), "pub fn other() {}\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        let changed = |path: &str, before: &str, after: &str| {
            compute_delta_from_files(
                "main",
                "working-tree",
                &[ChangedFile {
                    path: path.to_string(),
                    before_path: None,
                    status: FileStatus::Modified,
                    before_content: Some(before.to_string()),
                    after_content: Some(after.to_string()),
                }],
            )
            .unwrap()
        };
        let api_before = "pub fn compute(x: i32) -> i32 { x + 1 }\n";
        let api_after = "pub fn compute(x: i32) -> i32 { x + 2 }\n";
        let other_before = "pub fn other() {}\n";
        let other_after = "pub fn other(x: i32) {}\n";

        // Initialize the inverted lookup against the original index.
        let mut old_compute_delta = changed("src/api.rs", api_before, api_after);
        enrich_delta(
            cache.get_cached_index(&repo).unwrap(),
            &mut old_compute_delta,
        );
        assert!(
            old_compute_delta
                .symbols
                .iter()
                .any(|n| n.role == SymbolRole::Context && n.name == "run"),
            "expected initial lookup to find caller::run"
        );

        // Change caller.rs to call `other` instead of `compute`.
        std::fs::write(
            repo.join("src/caller.rs"),
            "use crate::other::other;\nuse crate::api::compute;\npub fn run() -> i32 { let _ = compute; other(); 0 }\n",
        )
        .unwrap();
        let stats = cache.sync_paths(&repo, &["src/caller.rs".to_string()]).unwrap();
        assert_eq!(
            stats,
            IndexRefreshStats {
                reused_files: 0,
                parsed_files: 1,
                removed_files: 0,
            }
        );

        // Lookup postings were updated incrementally: `compute` lost caller::run, `other` gained it.
        let mut compute_delta = changed("src/api.rs", api_before, api_after);
        enrich_cached_delta(
            cache.get_cached_index(&repo).unwrap(),
            &mut compute_delta,
        );
        assert!(
            !compute_delta
                .symbols
                .iter()
                .any(|n| n.role == SymbolRole::Context && n.name == "run")
        );

        let mut other_delta = changed("src/other.rs", other_before, other_after);
        enrich_cached_delta(
            cache.get_cached_index(&repo).unwrap(),
            &mut other_delta,
        );
        assert!(
            other_delta
                .symbols
                .iter()
                .any(|n| n.role == SymbolRole::Context && n.name == "run")
        );

        // Incremental result matches a fresh from-scratch index build.
        let mut fresh = RepoIndexCache::new();
        fresh.get_or_refresh(&repo).unwrap();
        let mut fresh_other = changed("src/other.rs", other_before, other_after);
        enrich_cached_delta(
            fresh.get_cached_index(&repo).unwrap(),
            &mut fresh_other,
        );
        assert_eq!(
            serde_json::to_value(&other_delta).unwrap(),
            serde_json::to_value(&fresh_other).unwrap()
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn sync_paths_handles_add_delete_and_structural_refresh() {
        let repo = init_temp_repo("sync_add_delete");
        std::fs::write(repo.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(repo.join("src/b.rs"), "pub fn b() {}\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        std::fs::write(repo.join("src/new.rs"), "pub fn new_fn() {}\n").unwrap();
        let stats = cache.sync_paths(&repo, &["src/new.rs".to_string()]).unwrap();
        assert_eq!(stats.parsed_files, 1);
        assert!(cache.get_cached_index(&repo).unwrap().files.iter().any(|f| f.path == "src/new.rs"));

        std::fs::remove_file(repo.join("src/a.rs")).unwrap();
        let stats = cache.sync_paths(&repo, &["src/a.rs".to_string()]).unwrap();
        assert_eq!(stats.removed_files, 1);
        assert!(!cache.get_cached_index(&repo).unwrap().files.iter().any(|f| f.path == "src/a.rs"));

        // Editing .topoindexignore is structural and falls back to a full reconcile.
        std::fs::write(repo.join(".topoindexignore"), "src/new.rs\n").unwrap();
        let stats = cache
            .sync_paths(&repo, &[".topoindexignore".to_string()])
            .unwrap();
        assert_eq!(stats.removed_files, 1);
        assert!(!cache.get_cached_index(&repo).unwrap().files.iter().any(|f| f.path == "src/new.rs"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn topoindexignore_and_size_guard_filter_indexed_files() {
        let repo = init_temp_repo("topoindexignore_and_size");
        std::fs::create_dir_all(repo.join("vendor/keep")).unwrap();
        std::fs::write(repo.join(".topoindexignore"), "vendor/\n!vendor/keep/\n").unwrap();
        std::fs::write(repo.join("src/main.rs"), "pub fn main() {}\n").unwrap();
        std::fs::write(repo.join("vendor/skip.rs"), "pub fn skipped() {}\n").unwrap();
        std::fs::write(repo.join("vendor/keep/ok.rs"), "pub fn kept() {}\n").unwrap();

        let big_body = format!("pub fn huge() {{ /* {} */ }}\n", "x".repeat(1024 * 1024 + 64));
        std::fs::write(repo.join("src/huge.rs"), big_body).unwrap();

        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["add", "-A"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .current_dir(&repo)
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        let mut cache = RepoIndexCache::new();
        let index = cache.get_or_refresh(&repo).unwrap();
        let paths: Vec<&str> = index.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"src/main.rs"));
        assert!(paths.contains(&"vendor/keep/ok.rs"));
        assert!(!paths.contains(&"vendor/skip.rs"));
        assert!(!paths.contains(&"src/huge.rs"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    fn assert_snapshot_delta_matches_full(cache: &mut RepoIndexCache, repo: &Path, label: &str) {
        let mut delta = cache.compute_snapshot_delta(repo, "HEAD", None).unwrap();
        cache.materialize_delta_projections(repo, &mut delta).unwrap();
        let files = change_analysis::read_changed_files(repo, "HEAD", None).unwrap();
        let mut expected =
            change_analysis::compute_delta_from_files("HEAD", "working-tree", &files).unwrap();
        change_analysis::enrich_cached_delta(
            cache.get_cached_index(repo).unwrap(),
            &mut expected,
        );
        assert_eq!(
            serde_json::to_value(&delta).unwrap(),
            serde_json::to_value(&expected).unwrap(),
            "{label}"
        );
    }

    #[test]
    fn snapshot_delta_recomputes_incrementally_for_single_edited_path() {
        let repo = init_temp_repo("incremental_single");
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 1; }\n").unwrap();
        std::fs::write(repo.join("src/b.ts"), "export function beta() { return 2; }\n").unwrap();
        std::fs::write(repo.join("src/c.ts"), "export function gamma() { return 3; }\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        // Two dirty files establish an initialized incremental session.
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 10; }\n").unwrap();
        std::fs::write(repo.join("src/b.ts"), "export function beta() { return 20; }\n").unwrap();
        cache
            .sync_paths(
                &repo,
                &["src/a.ts".to_string(), "src/b.ts".to_string()],
            )
            .unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "initial two-file edit");

        // Edit only a.ts: b.ts must not be re-analyzed and the delta must match a fresh fold.
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 11; }\n").unwrap();
        let sync_stats = cache
            .sync_paths(&repo, &["src/a.ts".to_string()])
            .unwrap();
        assert_eq!(sync_stats.parsed_files, 1);
        let parses_before = cache.parsed_parse_count(&repo).unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "single-path incremental edit");
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_before);
        let stats = cache.last_delta_stats(&repo).unwrap();
        assert_eq!(stats.files_reanalyzed_local, 1);
        assert_eq!(stats.edge_files_recomputed, 1);
        assert!(!stats.cross_plan_recomputed);
        assert!(!stats.cross_nodes_rebuilt);

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn snapshot_delta_falls_back_to_full_for_staged_rename() {
        let repo = init_temp_repo("incremental_rename");
        std::fs::write(repo.join("src/old.ts"), "export function moved() { return 1; }\n").unwrap();
        std::fs::write(repo.join("src/keep.ts"), "export function keep() { return 1; }\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());
        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        // Initialize a session with a normal edit.
        std::fs::write(repo.join("src/keep.ts"), "export function keep() { return 2; }\n").unwrap();
        cache.sync_paths(&repo, &["src/keep.ts".to_string()]).unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "pre-rename edit");

        // Stage a rename and edit the new path; path-scoped delta update must detect the
        // added+deleted signature and rebuild from the authoritative full changed-file list.
        assert!(Command::new("git")
            .current_dir(&repo)
            .args(["mv", "src/old.ts", "src/new.ts"])
            .status()
            .unwrap()
            .success());
        std::fs::write(repo.join("src/new.ts"), "export function moved() { return 2; }\n").unwrap();
        cache
            .sync_paths(
                &repo,
                &["src/old.ts".to_string(), "src/new.ts".to_string()],
            )
            .unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "staged rename fallback");

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn snapshot_delta_rebuilds_after_head_change() {
        let repo = init_temp_repo("incremental_head");
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 1; }\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());
        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 2; }\n").unwrap();
        cache.sync_paths(&repo, &["src/a.ts".to_string()]).unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "dirty before commit");

        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "second"]).status().unwrap().success());
        assert_snapshot_delta_matches_full(&mut cache, &repo, "clean after commit");

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn snapshot_delta_matches_full_across_common_edit_workflow() {
        let repo = init_temp_repo("incremental_workflow");
        let api_base = "export function compute(x: number) { return x + 1; }\n";
        let caller_a_base = "import { compute } from './api';\nexport function runA() { return compute(1); }\n";
        let caller_b_base = "import { compute } from './api';\nexport function runB() { return compute(2); }\n";
        let obsolete = "export function obsolete() { return 0; }\n";
        std::fs::write(repo.join("src/api.ts"), api_base).unwrap();
        std::fs::write(repo.join("src/caller_a.ts"), caller_a_base).unwrap();
        std::fs::write(repo.join("src/caller_b.ts"), caller_b_base).unwrap();
        std::fs::write(repo.join("src/obsolete.ts"), obsolete).unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();

        // 1) Edit a changed target: both clean callers appear as context.
        std::fs::write(
            repo.join("src/api.ts"),
            "export function compute(x: number) { return x + 2; }\n",
        )
        .unwrap();
        cache.sync_paths(&repo, &["src/api.ts".to_string()]).unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "workflow target edit");
        {
            let delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
            let context_names: Vec<&str> = delta
                .symbols
                .iter()
                .filter(|n| n.role == change_model::SymbolRole::Context)
                .map(|n| n.name.as_str())
                .collect();
            assert!(context_names.contains(&"runA"));
            assert!(context_names.contains(&"runB"));
        }

        // 2) A caller becomes dirty: it leaves comparison context, the other remains.
        std::fs::write(
            repo.join("src/caller_a.ts"),
            "import { compute } from './api';\nexport function runA() { return compute(3) + 1; }\n",
        )
        .unwrap();
        cache
            .sync_paths(&repo, &["src/caller_a.ts".to_string()])
            .unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "workflow caller dirty");
        {
            let delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
            assert!(!delta
                .symbols
                .iter()
                .any(|n| n.role == change_model::SymbolRole::Context && n.name == "runA"));
            assert!(delta
                .symbols
                .iter()
                .any(|n| n.role == change_model::SymbolRole::Context && n.name == "runB"));
        }

        // 3) Reverting the caller to HEAD restores its unchanged-context contribution.
        std::fs::write(repo.join("src/caller_a.ts"), caller_a_base).unwrap();
        cache
            .sync_paths(&repo, &["src/caller_a.ts".to_string()])
            .unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "workflow caller reverted");
        {
            let delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
            assert!(delta
                .symbols
                .iter()
                .any(|n| n.role == change_model::SymbolRole::Context && n.name == "runA"));
        }

        // 4) Add, edit, and delete dirty files in sequence.
        std::fs::write(repo.join("src/new.ts"), "export function fresh() { return 1; }\n").unwrap();
        cache.sync_paths(&repo, &["src/new.ts".to_string()]).unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "workflow add file");

        std::fs::write(repo.join("src/new.ts"), "export function fresh() { return 2; }\n").unwrap();
        cache.sync_paths(&repo, &["src/new.ts".to_string()]).unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "workflow edit added file");

        std::fs::remove_file(repo.join("src/obsolete.ts")).unwrap();
        cache
            .sync_paths(&repo, &["src/obsolete.ts".to_string()])
            .unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "workflow delete file");

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn snapshot_delta_structural_ignore_change_rebuilds_and_matches_full() {
        let repo = init_temp_repo("incremental_structural");
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 1; }\n").unwrap();
        std::fs::write(repo.join("src/b.ts"), "export function beta() { return 1; }\n").unwrap();
        std::fs::write(repo.join(".topoindexignore"), "# none\n").unwrap();
        assert!(Command::new("git").current_dir(&repo).args(["add", "-A"]).status().unwrap().success());
        assert!(Command::new("git").current_dir(&repo).args(["commit", "-m", "init"]).status().unwrap().success());

        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 2; }\n").unwrap();
        std::fs::write(repo.join("src/b.ts"), "export function beta() { return 2; }\n").unwrap();
        cache
            .sync_paths(
                &repo,
                &["src/a.ts".to_string(), "src/b.ts".to_string()],
            )
            .unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "before structural ignore change");

        // Ignoring b.ts invalidates the session via the structural path handle.
        std::fs::write(repo.join(".topoindexignore"), "src/b.ts\n").unwrap();
        cache
            .sync_paths(&repo, &[".topoindexignore".to_string()])
            .unwrap();
        assert_snapshot_delta_matches_full(&mut cache, &repo, "after structural ignore change");
        let delta = cache.compute_snapshot_delta(&repo, "HEAD", None).unwrap();
        assert!(!delta
            .symbols
            .iter()
            .any(|n| n.after_span.as_ref().is_some_and(|s| s.file == "src/b.ts")));
        assert!(delta.symbols.iter().any(|n| n.name == "alpha"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    fn search_hits_for_line(path: &str, source: &str, needle: &str) -> Vec<code_analysis::search::SearchHit> {
        let mut hits = Vec::new();
        let mut offset = 0usize;
        for (idx, chunk) in source.split_inclusive('\n').enumerate() {
            let start = offset;
            offset += chunk.len();
            let line = chunk.strip_suffix('\n').unwrap_or(chunk);
            let line = line.strip_suffix('\r').unwrap_or(line);
            if let Some(pos) = line.find(needle) {
                hits.push(code_analysis::search::SearchHit {
                    path: path.to_string(),
                    line: idx + 1,
                    line_byte_start: start,
                    line_byte_end: offset,
                    line_text: line.to_string(),
                    match_ranges: vec![(start + pos, start + pos + needle.len())],
                });
            }
        }
        hits
    }

    fn hit_hashes(repo: &Path, paths: &[&str]) -> Vec<(String, code_analysis::ContentHash)> {
        paths
            .iter()
            .map(|path| {
                let bytes = std::fs::read(repo.join(path)).unwrap();
                ((*path).to_string(), code_analysis::ContentHash::hash_bytes(&bytes))
            })
            .collect()
    }

    #[test]
    fn sync_stale_hit_paths_unchanged_has_zero_parses_and_no_disk_write() {
        let repo = init_temp_repo("hit_sync_unchanged");
        let db_path = repo.join(".test_hit_sync.db");
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 1; }\n").unwrap();

        let mut cache = RepoIndexCache::open(&db_path).unwrap();
        cache.get_or_refresh(&repo).unwrap();
        let parses_before = cache.parsed_parse_count(&repo).unwrap();
        let generation_before = cache.working_manifest(&repo).unwrap().generation;

        let observer = rusqlite::Connection::open(&db_path).unwrap();
        let data_version_before: i64 = observer
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .unwrap();

        let hits = hit_hashes(&repo, &["src/a.ts"]);
        let outcome = cache.sync_stale_hit_paths(&repo, &hits, 8).unwrap();
        assert_eq!(
            outcome,
            HitSyncOutcome::Ready {
                stale_paths: Vec::new()
            }
        );
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_before);
        assert_eq!(
            cache.working_manifest(&repo).unwrap().generation,
            generation_before
        );
        let data_version_after: i64 = observer
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(data_version_before, data_version_after);

        let source = std::fs::read_to_string(repo.join("src/a.ts")).unwrap();
        let hits = search_hits_for_line("src/a.ts", &source, "alpha");
        let report = cache
            .get_cached_index(&repo)
            .unwrap()
            .annotate_search_hits(&hits);
        assert!(matches!(
            report.hits[0].enrichment,
            Some(code_analysis::search::SearchEnrichment::Def { .. })
        ));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn sync_stale_hit_paths_reparses_changed_hit_and_annotations_are_fresh() {
        let repo = init_temp_repo("hit_sync_changed");
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 1; }\n").unwrap();
        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        let parses_before = cache.parsed_parse_count(&repo).unwrap();

        let new_source = "export function beta() { return 2; }\n";
        std::fs::write(repo.join("src/a.ts"), new_source).unwrap();
        let hits = hit_hashes(&repo, &["src/a.ts"]);
        let outcome = cache.sync_stale_hit_paths(&repo, &hits, 8).unwrap();
        assert_eq!(
            outcome,
            HitSyncOutcome::Ready {
                stale_paths: Vec::new()
            }
        );
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_before + 1);

        let hits = search_hits_for_line("src/a.ts", new_source, "beta");
        let report = cache
            .get_cached_index(&repo)
            .unwrap()
            .annotate_search_hits(&hits);
        match &report.hits[0].enrichment {
            Some(code_analysis::search::SearchEnrichment::Def { symbol }) => {
                assert_eq!(symbol.qualified_name, "beta");
            }
            other => panic!("expected fresh def annotation, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn sync_stale_hit_paths_drops_structural_hits_without_refresh() {
        let repo = init_temp_repo("hit_sync_structural");
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 1; }\n").unwrap();
        std::fs::write(repo.join(".topoindexignore"), "# none\n").unwrap();
        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        let parses_before = cache.parsed_parse_count(&repo).unwrap();
        let generation_before = cache.working_manifest(&repo).unwrap().generation;

        // Rewriting the ignore file would normally trigger a full structural refresh.
        std::fs::write(repo.join(".topoindexignore"), "src/a.ts\n").unwrap();
        let hits = hit_hashes(&repo, &[".topoindexignore"]);
        let outcome = cache.sync_stale_hit_paths(&repo, &hits, 8).unwrap();
        assert_eq!(
            outcome,
            HitSyncOutcome::Ready {
                stale_paths: Vec::new()
            }
        );
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_before);
        let manifest = cache.working_manifest(&repo).unwrap();
        assert_eq!(manifest.generation, generation_before);
        assert!(manifest.entries.contains_key("src/a.ts"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn sync_stale_hit_paths_cold_cache_returns_not_ready_and_stays_cold() {
        let repo = init_temp_repo("hit_sync_cold");
        std::fs::write(repo.join("src/a.ts"), "export function alpha() { return 1; }\n").unwrap();
        let mut cache = RepoIndexCache::new();
        let hits = hit_hashes(&repo, &["src/a.ts"]);
        let outcome = cache.sync_stale_hit_paths(&repo, &hits, 8).unwrap();
        assert_eq!(outcome, HitSyncOutcome::NotReady);
        assert!(!cache.is_warm(&repo));
        assert!(cache.get_cached_index(&repo).is_none());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn sync_stale_hit_paths_over_cap_leaves_only_stale_files_unenriched() {
        let repo = init_temp_repo("hit_sync_over_cap");
        for (name, body) in [
            ("a.ts", "export function alpha() { return 1; }\n"),
            ("b.ts", "export function beta() { return 1; }\n"),
            ("c.ts", "export function gamma() { return 1; }\n"),
            ("d.ts", "export function delta() { return 1; }\n"),
        ] {
            std::fs::write(repo.join("src").join(name), body).unwrap();
        }
        let mut cache = RepoIndexCache::new();
        cache.get_or_refresh(&repo).unwrap();
        let parses_before = cache.parsed_parse_count(&repo).unwrap();

        for name in ["a.ts", "b.ts", "c.ts"] {
            std::fs::write(
                repo.join("src").join(name),
                format!("export function fresh_{}() {{ return 2; }}\n", name.replace('.', "_")),
            )
            .unwrap();
        }
        let hits = hit_hashes(&repo, &["src/a.ts", "src/b.ts", "src/c.ts", "src/d.ts"]);
        let outcome = cache.sync_stale_hit_paths(&repo, &hits, 2).unwrap();
        assert_eq!(
            outcome,
            HitSyncOutcome::Ready {
                stale_paths: vec![
                    "src/a.ts".to_string(),
                    "src/b.ts".to_string(),
                    "src/c.ts".to_string(),
                ]
            }
        );
        assert_eq!(cache.parsed_parse_count(&repo).unwrap(), parses_before);

        let mut search_hits = Vec::new();
        for name in ["a.ts", "b.ts", "c.ts", "d.ts"] {
            let source = std::fs::read_to_string(repo.join("src").join(name)).unwrap();
            let needle = if name == "d.ts" { "delta" } else { "fresh_" };
            search_hits.extend(search_hits_for_line(
                &format!("src/{name}"),
                &source,
                needle,
            ));
        }
        let stale_paths: std::collections::HashSet<String> = match &outcome {
            HitSyncOutcome::Ready { stale_paths } => stale_paths.iter().cloned().collect(),
            HitSyncOutcome::NotReady => unreachable!(),
        };
        let report = cache
            .get_cached_index(&repo)
            .unwrap()
            .annotate_search_hits_with_stale(&search_hits, &stale_paths);
        for annotated in &report.hits {
            if annotated.hit.path == "src/d.ts" {
                assert!(matches!(
                    annotated.enrichment,
                    Some(code_analysis::search::SearchEnrichment::Def { .. })
                ));
            } else {
                assert!(annotated.enrichment.is_none());
            }
        }

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn language_packs_ship_empty_and_track_install_state() {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let data_dir = std::env::temp_dir().join(format!(
            "topo_code_packs_{}_{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&data_dir);
        let mut registry = crate::LanguagePackRegistry::open(data_dir.clone()).unwrap();
        let initial = registry.list(None);
        assert!(initial.needs_setup);
        assert!(
            initial.packs.iter().all(|pack| !pack.installed
                && pack.status == crate::LanguagePackStatus::NotInstalled)
        );
        let empty = registry.configure(&[]).unwrap();
        assert!(!empty.needs_setup);
        assert!(empty.packs.iter().all(|pack| !pack.installed));

        // Enabling Rust does not download anything; status reflects local toolchain health.
        let info = registry.install("rust").unwrap();
        assert!(info.installed);
        assert_ne!(info.status, crate::LanguagePackStatus::NotInstalled);
        let removed = registry.remove("rust").unwrap();
        assert!(!removed.installed);
        assert_eq!(removed.status, crate::LanguagePackStatus::NotInstalled);
        // Reloading from disk preserves configuration.
        let reloaded = crate::LanguagePackRegistry::open(data_dir.clone()).unwrap();
        assert!(reloaded.is_initialized());
        assert!(reloaded.list(None).packs.iter().all(|pack| !pack.installed));
        let _ = std::fs::remove_dir_all(&data_dir);
    }
