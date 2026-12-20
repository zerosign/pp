//! `pp` — shared core for the pp repository locator.
//!
//! This crate holds only the *cache & search* logic: config loading, root
//! scanning, and the on-disk cache. The interactive UI (fuzzy picker) lives in
//! `pp-cli`, and nvim-facing wrappers live in `pp-nvim`.
//!
//! # Cache format
//!
//! The cache is an [`rkyv`]-serialized `RepoCache` — a magic tag, a format
//! version, and a `Vec<String>` of repository paths — written atomically via a
//! temp file + rename. It is **memmapped** on read and accessed zero-copy:
//! [`Cache`] hands out borrowed `&str`s straight out of the mapping, so no
//! per-path allocation or UTF-8 validation happens on the hot path. Because
//! the archive is immutable and swapped by rename, any number of readers
//! (CLI + nvim simultaneously) share it, and a rebuild never disturbs an
//! in-flight read.
//!
//! # Access modes
//!
//! - [`reindex`] — write path: scan roots and persist the cache.
//! - [`Cache::open`] — read path: mmap and validate the cached archive.
//! - [`get_repos`] / [`open_repos`] — convenience accessors that auto-rebuild
//!   a missing, stale, or unreadable cache.

mod cache;
mod config;
mod error;
mod scan;
mod search;
#[cfg(test)]
mod test_support;

pub use cache::{
    Cache, IndexStats, RebuildReason, get_repos, get_repos_with, open_repos, reindex, write_cache,
};
pub use config::{
    Config, cache_db_path, cache_paths, get_cache_path, get_config_path, load_config,
};
pub use error::{Error, Result};
pub use scan::scan_repos;
pub use search::{SearchMode, basename, search_matches};
