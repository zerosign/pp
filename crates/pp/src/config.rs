//! Configuration loading and XDG / home-relative path resolution.

use crate::error::{Error, Result};
use directories::{ProjectDirs, UserDirs};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Locator configuration, read from `$XDG_CONFIG_HOME/pp/config.toml`.
#[derive(Serialize, Deserialize, Debug)]
pub struct Config {
    /// Parent paths scanned for repositories.
    #[serde(default = "default_roots")]
    pub roots: Vec<String>,
    /// Directory names skipped while scanning.
    #[serde(default = "default_ignored_dirs")]
    pub ignored_dirs: Vec<String>,
    /// File/dir names that mark a directory as a repository.
    #[serde(default = "default_project_markers")]
    pub project_markers: Vec<String>,
    /// Maximum recursion depth when scanning.
    #[serde(default = "default_max_depth")]
    pub max_depth: usize,
    /// Rebuild the cache when it is older than this many days.
    #[serde(default = "default_index_ttl_days")]
    pub index_ttl_days: u64,
    /// Follow symlinked directories while scanning. Off by default: an
    /// outbound link can pull arbitrary trees into the scan, so indexing
    /// repositories reached through symlinks is an explicit opt-in.
    #[serde(default)]
    pub follow_symlinks: bool,
    /// Subtrees where a repository is not treated as a leaf: the scan keeps
    /// descending past a project marker, so nested repositories are
    /// indexed too. Empty by default: a detected repository always
    /// terminates the walk.
    #[serde(default)]
    pub nested_projects: Vec<String>,
}

fn default_max_depth() -> usize {
    6
}

fn default_index_ttl_days() -> u64 {
    7
}

fn default_roots() -> Vec<String> {
    vec!["~/Repositories".to_string()]
}

fn default_ignored_dirs() -> Vec<String> {
    vec![
        "node_modules".to_string(),
        ".cargo".to_string(),
        "target".to_string(),
        ".git".to_string(),
        "Library".to_string(),
        "Applications".to_string(),
        "System".to_string(),
        "Pictures".to_string(),
        "Music".to_string(),
        "Downloads".to_string(),
        "Desktop".to_string(),
        "Documents".to_string(),
        "Public".to_string(),
        "Templates".to_string(),
        "Videos".to_string(),
        "Cache".to_string(),
        ".cache".to_string(),
    ]
}

fn default_project_markers() -> Vec<String> {
    vec![
        ".git".to_string(),
        "go.mod".to_string(),
        "Cargo.toml".to_string(),
        "package.json".to_string(),
    ]
}

impl Default for Config {
    fn default() -> Self {
        Self {
            roots: default_roots(),
            ignored_dirs: default_ignored_dirs(),
            project_markers: default_project_markers(),
            max_depth: default_max_depth(),
            index_ttl_days: default_index_ttl_days(),
            follow_symlinks: false,
            nested_projects: Vec::new(),
        }
    }
}

/// Load the config from the XDG config dir, falling back to defaults.
///
/// Missing or unparsable config files fall back to [`Config::default`].
#[must_use]
pub fn load_config() -> Config {
    let Some(config_file) = get_config_path().map(|dir| dir.join("config.toml")) else {
        return Config::default();
    };

    match fs::read_to_string(&config_file) {
        Ok(content) => toml::from_str(&content).unwrap_or_else(|err| {
            eprintln!("Warning: invalid config {}: {err}", config_file.display());
            Config::default()
        }),
        Err(_) => Config::default(),
    }
}

fn xdg_dir(proj_dir: fn(&ProjectDirs) -> &Path, fallback_leaf: &str) -> Option<PathBuf> {
    ProjectDirs::from("com", "pp", "pp")
        .map(|proj| proj_dir(&proj).to_path_buf())
        .or_else(|| UserDirs::new().map(|dirs| dirs.home_dir().join(fallback_leaf).join("pp")))
}

/// XDG config directory for pp.
#[must_use]
pub fn get_config_path() -> Option<PathBuf> {
    xdg_dir(ProjectDirs::config_dir, ".config")
}

/// XDG cache directory for pp.
#[must_use]
pub fn get_cache_path() -> Option<PathBuf> {
    xdg_dir(ProjectDirs::cache_dir, ".cache")
}

/// Resolve the cache directory and the cache file path.
///
/// # Errors
///
/// Returns [`Error::CacheDirUnavailable`] when the cache directory cannot be
/// determined from the environment.
pub fn cache_paths() -> Result<(PathBuf, PathBuf)> {
    let cache_dir = get_cache_path().ok_or(Error::CacheDirUnavailable)?;
    Ok((cache_dir.clone(), cache_dir.join("pp.cache")))
}

/// Resolve the default cache file path (`$XDG_CACHE_HOME/pp/pp.cache`).
///
/// # Errors
///
/// Returns [`Error::CacheDirUnavailable`] when the cache directory cannot be
/// determined from the environment.
pub fn cache_db_path() -> Result<PathBuf> {
    let (_, db_path) = cache_paths()?;
    Ok(db_path)
}

/// Expand `~` and anchor relative paths to `home`.
///
/// Relative roots must not silently depend on the working directory of
/// whichever process happens to index (`pp index` in a shell vs `:PpIndex`
/// inside nvim would otherwise build different indexes from one config), so
/// they resolve against the home directory.
fn expand_path_with(path: &str, home: &Path) -> PathBuf {
    if let Some(rest) = path
        .strip_prefix("~/")
        .or_else(|| (path == "~").then_some(""))
    {
        return home.join(rest);
    }
    let candidate = Path::new(path);
    if candidate.is_relative() {
        return home.join(candidate);
    }
    candidate.to_path_buf()
}

pub(crate) fn expand_path(path: &str) -> PathBuf {
    match UserDirs::new() {
        Some(dirs) => expand_path_with(path, dirs.home_dir()),
        None => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_path_anchors_relative_roots_to_home() {
        let home = Path::new("/home/u");
        assert_eq!(
            expand_path_with("~/Repos", home),
            PathBuf::from("/home/u/Repos")
        );
        assert_eq!(expand_path_with("~", home), PathBuf::from("/home/u"));
        // A relative root must not depend on the indexing process's cwd.
        assert_eq!(
            expand_path_with("code", home),
            PathBuf::from("/home/u/code")
        );
        assert_eq!(
            expand_path_with("/abs/path", home),
            PathBuf::from("/abs/path")
        );
    }
}
