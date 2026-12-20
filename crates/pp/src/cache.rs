//! Zero-copy memory-mapped `rkyv` repository cache and index management.

use crate::config::{Config, cache_db_path, load_config};
use crate::error::{Error, Result};
use crate::scan::{scan_repos, to_sorted_strings};
use memmap2::Mmap;
use rkyv::string::ArchivedString;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

/// Magic tag at the start of every cache file.
const CACHE_MAGIC: [u8; 8] = *b"PPCACHE\0";

/// Cache format version; bump to invalidate caches written by older versions.
const CACHE_VERSION: u32 = 1;

/// The archived root of a cache file.
#[derive(rkyv::Archive, rkyv::Serialize)]
struct RepoCache {
    magic: [u8; 8],
    version: u32,
    repos: Vec<String>,
}

/// Summary returned after rebuilding the repository index.
#[derive(Debug, Clone, Copy)]
pub struct IndexStats {
    /// Number of indexed repositories written to the cache.
    pub count: usize,
    /// Time elapsed scanning and writing the cache.
    pub elapsed: Duration,
}

/// Why an on-disk cache could not be served directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebuildReason {
    /// No cache file exists yet.
    Missing,
    /// The cache is older than the configured TTL.
    Stale,
    /// The cache exists but is not a valid archive for this version.
    Unreadable,
}

/// A read-only view of the repository list.
///
/// Normally this is a memmapped cache file; after a `--no-cache` live scan it
/// owns the list in memory instead. Either way [`Cache::paths`] borrows the
/// underlying strings, so a picker or search can consume them without copying.
pub struct Cache {
    inner: CacheInner,
}

enum CacheInner {
    Mapped(Mmap),
    Owned(Vec<String>),
}

impl Cache {
    /// Open a cache file, memmapping it for zero-copy reads.
    ///
    /// Validates the archive once (magic + version); later reads use the
    /// unchecked accessor against the immutable mapping.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be opened or mapped, is not a
    /// valid `rkyv` archive, or carries an unexpected magic/version.
    pub fn open(db_path: &Path) -> Result<Self> {
        let file = fs::File::open(db_path)?;
        // SAFETY: a cache file is only ever replaced by an atomic rename; pp
        // never mutates one in place, so this mapping cannot be truncated
        // underneath a live read.
        let map = unsafe { Mmap::map(&file)? };

        let archived = rkyv::access::<ArchivedRepoCache, rkyv::rancor::Error>(&map)?;
        if archived.magic != CACHE_MAGIC || archived.version.to_native() != CACHE_VERSION {
            return Err(Error::InvalidCache("cache format mismatch".to_string()));
        }
        Ok(Self {
            inner: CacheInner::Mapped(map),
        })
    }

    /// A cache backed by an in-memory list (used by `--no-cache`).
    fn owned(repos: Vec<String>) -> Self {
        Self {
            inner: CacheInner::Owned(repos),
        }
    }

    /// The archived root, re-derived from the mapping.
    ///
    /// [`Cache::open`] already ran the checked accessor and the mapping is
    /// never mutated, so re-reading it here is sound.
    fn archived(&self) -> &ArchivedRepoCache {
        let CacheInner::Mapped(map) = &self.inner else {
            unreachable!("archived() is only valid for mapped caches");
        };
        // SAFETY: validated in `open`; the underlying bytes are immutable.
        unsafe { rkyv::access_unchecked::<ArchivedRepoCache>(map) }
    }

    /// Number of repositories in the cache.
    #[must_use]
    pub fn len(&self) -> usize {
        match &self.inner {
            CacheInner::Mapped(_) => self.archived().repos.len(),
            CacheInner::Owned(repos) => repos.len(),
        }
    }

    /// Whether the cache holds no repositories.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Borrow every repository path, in stored (sorted) order.
    ///
    /// For a mapped cache the returned `&str`s point straight into the mmap;
    /// the `Vec` is a scratch buffer of pointers, not string copies.
    #[must_use]
    pub fn paths(&self) -> Vec<&str> {
        match &self.inner {
            CacheInner::Mapped(_) => self
                .archived()
                .repos
                .iter()
                .map(ArchivedString::as_str)
                .collect(),
            CacheInner::Owned(repos) => repos.iter().map(String::as_str).collect(),
        }
    }
}

fn is_stale(db_path: &Path, config: &Config) -> bool {
    fs::metadata(db_path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age > Duration::from_secs(config.index_ttl_days * 86_400))
}

/// Serialize repository paths to `db_path`, creating its parent directory if needed.
///
/// The list is sorted and de-duplicated before writing. The archive goes to a
/// per-process temp file and is atomically renamed into place, so concurrent
/// readers keep seeing the previous cache until the swap.
///
/// # Errors
///
/// Returns an error when the cache directory cannot be created, the archive
/// cannot be serialized, or the temp file cannot be written or renamed.
pub fn write_cache(db_path: &Path, repos: &[String]) -> Result<()> {
    let mut sorted = repos.to_vec();
    sorted.sort();
    sorted.dedup();
    write_sorted_cache(db_path, sorted)
}

/// Scan roots and persist the cache at `db_path`.
///
/// Only this cache file is written; any legacy `index.fst`/`index.db` is left
/// in place so switching between versions stays reversible.
///
/// # Errors
///
/// Returns an error when the scan result cannot be written (see [`write_cache`]).
pub fn reindex(config: &Config, db_path: &Path) -> Result<IndexStats> {
    let start = Instant::now();
    let repo_strings = to_sorted_strings(scan_repos(config));
    let count = repo_strings.len();
    write_sorted_cache(db_path, repo_strings)?;

    Ok(IndexStats {
        count,
        elapsed: start.elapsed(),
    })
}

fn write_sorted_cache(db_path: &Path, sorted: Vec<String>) -> Result<()> {
    if let Some(parent) = db_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }

    let file_name = db_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("pp.cache");
    let tmp_path = db_path.with_file_name(format!("{file_name}.{}.tmp", std::process::id()));

    let cache = RepoCache {
        magic: CACHE_MAGIC,
        version: CACHE_VERSION,
        repos: sorted,
    };
    let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&cache)?;

    fs::write(&tmp_path, &bytes[..])?;
    fs::rename(&tmp_path, db_path)?;

    Ok(())
}

/// Inspect the on-disk cache and return either a ready [`Cache`] or why it
/// needs to be rebuilt.
fn check_cache(db_path: &Path, config: &Config) -> std::result::Result<Cache, RebuildReason> {
    if !db_path.exists() {
        return Err(RebuildReason::Missing);
    }
    if is_stale(db_path, config) {
        return Err(RebuildReason::Stale);
    }
    Cache::open(db_path).map_err(|_| RebuildReason::Unreadable)
}

/// Load the repository list as a [`Cache`], rebuilding `db_path` if missing,
/// stale, or unreadable.
///
/// Calls `on_rebuild(reason)` right before rebuilding so CLI callers can log a
/// status message while embedded callers (like `pp-nvim`) stay silent.
///
/// # Errors
///
/// Returns an error when a required rebuild or cache open fails.
pub fn get_repos_with(
    config: &Config,
    db_path: &Path,
    no_cache: bool,
    on_rebuild: impl FnOnce(RebuildReason),
) -> Result<Cache> {
    if no_cache {
        return Ok(Cache::owned(to_sorted_strings(scan_repos(config))));
    }
    match check_cache(db_path, config) {
        Ok(cache) => Ok(cache),
        Err(reason) => {
            on_rebuild(reason);
            reindex(config, db_path)?;
            Cache::open(db_path)
        }
    }
}

/// Load the repository list as a [`Cache`] using explicit `config` and `db_path`.
///
/// # Errors
///
/// Returns an error when a required rebuild or cache open fails.
pub fn get_repos(config: &Config, db_path: &Path, no_cache: bool) -> Result<Cache> {
    get_repos_with(config, db_path, no_cache, |_| {})
}

/// Convenience helper for callers using the default XDG config and cache paths.
///
/// # Errors
///
/// Returns an error when the cache path cannot be resolved or loading/rebuilding
/// the cache fails.
pub fn open_repos(no_cache: bool) -> Result<Cache> {
    let config = load_config();
    let db_path = cache_db_path()?;
    get_repos(&config, &db_path, no_cache)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    const REPOS: [&str; 3] = [
        "/home/u/Repos/config",
        "/home/u/Repos/dotfiles",
        "/home/u/Repos/pp",
    ];

    #[test]
    fn cache_round_trips_through_rkyv() {
        let dir = TempDir::new("cache-roundtrip");
        let db = dir.join("cache/pp.cache");
        let owned: Vec<String> = REPOS.iter().map(|s| (*s).to_string()).collect();

        write_cache(&db, &owned).unwrap();
        let cache = Cache::open(&db).unwrap();

        let mut expected = owned.clone();
        expected.sort();
        assert_eq!(
            cache.paths(),
            expected.iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert!(!cache.is_empty());

        // A current cache is served as-is by get_repos (no live scan needed),
        // even when the configured roots are empty.
        let config = Config {
            roots: Vec::new(),
            ..Config::default()
        };
        let served = get_repos(&config, &db, false).unwrap();
        assert_eq!(served.len(), REPOS.len());

        // Corrupt bytes are rejected instead of being read as garbage.
        fs::write(&db, b"not an rkyv archive").unwrap();
        assert!(Cache::open(&db).is_err());
    }
}
