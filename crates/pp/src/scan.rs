//! Filesystem traversal for discovering repositories under configured roots.

use crate::config::{Config, expand_path};
use std::fs;
use std::path::{Path, PathBuf};

/// Depth-first repository scanner reusing a single worklist across roots.
struct Scanner<'a> {
    config: &'a Config,
    nested_projects: Vec<PathBuf>,
    out: Vec<PathBuf>,
    /// DFS worklist of `(directory, root_relative_depth)`.
    pending: Vec<(PathBuf, usize)>,
}

impl<'a> Scanner<'a> {
    fn new(config: &'a Config) -> Self {
        let nested_projects = config
            .nested_projects
            .iter()
            .map(|path| expand_path(path))
            .collect();
        Self {
            config,
            nested_projects,
            out: Vec::new(),
            pending: Vec::new(),
        }
    }

    fn is_ignored(&self, name: &str) -> bool {
        self.config
            .ignored_dirs
            .iter()
            .any(|ignored| ignored == name)
    }

    fn is_marker(&self, name: &str) -> bool {
        self.config
            .project_markers
            .iter()
            .any(|marker| marker == name)
    }

    fn is_dir_entry(&self, entry: &fs::DirEntry) -> bool {
        // entry.file_type() does not follow symlinks; fs::metadata does.
        // Following is opt-in (Config::follow_symlinks) because an outbound
        // link can pull arbitrary trees into the scan.
        if self.config.follow_symlinks {
            fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir())
        } else {
            entry.file_type().is_ok_and(|ft| ft.is_dir())
        }
    }

    /// Repos are normally leaves; only inside a `nested_projects` subtree
    /// (at or below a listed prefix) does descent continue past a project
    /// marker. An ancestor of a listed prefix is also covered so pruning it
    /// does not make the prefix unreachable.
    fn is_nested_covered(&self, dir: &Path) -> bool {
        self.nested_projects
            .iter()
            .any(|nested| dir.starts_with(nested) || nested.starts_with(dir))
    }

    fn scan_root(&mut self, root: &Path) {
        self.pending.push((root.to_path_buf(), 0));

        while let Some((dir, depth)) = self.pending.pop() {
            if depth >= self.config.max_depth {
                continue;
            }

            // The root itself (depth == 0) must not be skipped even if its
            // basename matches an entry in ignored_dirs (e.g. roots = ["~/Documents"]).
            // Descendant directories are already filtered at queue time below.
            if depth > 0
                && dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| self.is_ignored(name))
            {
                continue;
            }

            let Ok(read_dir) = fs::read_dir(&dir) else {
                continue;
            };

            let mark = self.pending.len();
            let covered = self.is_nested_covered(&dir);
            let mut has_marker = false;

            for entry in read_dir.filter_map(Result::ok) {
                let file_name = entry.file_name();
                let name = file_name.to_string_lossy();
                if self.is_marker(&name) {
                    has_marker = true;
                    if !covered {
                        break;
                    }
                    continue;
                }

                if self.is_dir_entry(&entry) && !self.is_ignored(&name) {
                    self.pending.push((entry.path(), depth + 1));
                }
            }

            if has_marker {
                if !covered {
                    self.pending.truncate(mark);
                }
                self.out.push(dir);
            }
        }
    }
}

/// Live-scan all configured roots for repositories (no cache involved).
#[must_use]
pub fn scan_repos(config: &Config) -> Vec<PathBuf> {
    let mut scanner = Scanner::new(config);
    for root in config
        .roots
        .iter()
        .map(|root| expand_path(root))
        .filter(|root| root.exists())
    {
        scanner.scan_root(&root);
    }
    scanner.out
}

pub(crate) fn to_sorted_strings(repos: Vec<PathBuf>) -> Vec<String> {
    let mut strings: Vec<String> = repos
        .into_iter()
        .filter_map(|repo| repo.to_str().map(str::to_string))
        .collect();

    strings.sort();
    strings.dedup();
    strings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    /// Symlink fixture: `real-repo` (has .git) plus `link-repo` pointing at it.
    fn symlink_fixture(tag: &str) -> (TempDir, Config) {
        let tmp = TempDir::new(&format!("scan-symlink-{tag}"));
        let real = tmp.join("real-repo");
        fs::create_dir_all(&real).unwrap();
        fs::write(real.join(".git"), "").unwrap();
        std::os::unix::fs::symlink(&real, tmp.join("link-repo")).unwrap();
        (tmp, Config::default())
    }

    #[test]
    #[cfg(unix)]
    fn scan_skips_symlinks_by_default() {
        let (tmp, config) = symlink_fixture("skip");
        let mut scanner = Scanner::new(&config);
        scanner.scan_root(tmp.path());
        scanner.out.sort();

        let names: Vec<&str> = scanner
            .out
            .iter()
            .filter_map(|p| p.file_name()?.to_str())
            .collect();
        assert_eq!(names, vec!["real-repo"]);
    }

    #[test]
    #[cfg(unix)]
    fn scan_follows_symlinked_directories_when_enabled() {
        let (tmp, mut config) = symlink_fixture("follow");
        config.follow_symlinks = true;
        let mut scanner = Scanner::new(&config);
        scanner.scan_root(tmp.path());
        scanner.out.sort();

        let names: Vec<&str> = scanner
            .out
            .iter()
            .filter_map(|p| p.file_name()?.to_str())
            .collect();
        assert_eq!(names, vec!["link-repo", "real-repo"]);
    }

    /// A directory that is itself a repository must be returned as a whole,
    /// and none of its children may appear in the results regardless of
    /// readdir order.
    #[test]
    #[cfg(unix)]
    fn scan_marker_prunes_children_pushed_before_it() {
        let tmp = TempDir::new("scan-prune");
        let parent = tmp.join("parent");
        fs::create_dir_all(parent.join("child-a/deeper")).unwrap();
        fs::create_dir_all(parent.join("child-b")).unwrap();
        fs::write(parent.join(".git"), "").unwrap();

        let sibling = tmp.join("sibling");
        fs::create_dir_all(&sibling).unwrap();
        fs::write(sibling.join("Cargo.toml"), "").unwrap();

        let config = Config {
            roots: vec![tmp.to_string_lossy().into_owned()],
            ..Config::default()
        };
        let mut scanner = Scanner::new(&config);
        scanner.scan_root(Path::new(&config.roots[0]));
        scanner.out.sort();

        let names: Vec<&str> = scanner
            .out
            .iter()
            .filter_map(|p| p.file_name()?.to_str())
            .collect();
        assert_eq!(names, vec!["parent", "sibling"]);
        assert!(
            scanner
                .out
                .iter()
                .all(|p| p == &parent || !p.starts_with(&parent))
        );
    }

    /// Inside a `nested_projects` subtree, a project-marker hit emits the
    /// directory but does NOT prune it, so nested repositories are found at
    /// any depth. Outside the subtree, repos stay leaves as before.
    #[test]
    #[cfg(unix)]
    fn scan_nested_projects_descends_inside_subtree() {
        let tmp = TempDir::new("scan-nested");
        let repo = tmp.join("repo");
        fs::create_dir_all(repo.join("inner")).unwrap();
        fs::create_dir_all(repo.join("plain/leaf")).unwrap();
        fs::write(repo.join(".git"), "").unwrap();
        fs::write(repo.join("inner/Cargo.toml"), "").unwrap();
        fs::write(repo.join("plain/leaf/package.json"), "").unwrap();

        let sibling = tmp.join("sibling");
        fs::create_dir_all(sibling.join("child")).unwrap();
        fs::write(sibling.join(".git"), "").unwrap();
        fs::write(sibling.join("child/go.mod"), "").unwrap();

        let config = Config {
            roots: vec![tmp.to_string_lossy().into_owned()],
            nested_projects: vec![repo.to_string_lossy().into_owned()],
            ..Config::default()
        };
        let mut found = scan_repos(&config);
        found.sort();

        assert_eq!(
            found,
            vec![
                repo.clone(),
                repo.join("inner"),
                repo.join("plain/leaf"),
                sibling,
            ]
        );
    }

    /// A prefix deeper than an enclosing repo still works: the repo is an
    /// ancestor of the listed subtree, so the walk descends past its marker.
    #[test]
    #[cfg(unix)]
    fn scan_nested_projects_reaches_through_repo_ancestor() {
        let tmp = TempDir::new("scan-nested-anc");
        let repo = tmp.join("repo");
        let target = repo.join("deep/nested-target");
        fs::create_dir_all(repo.join("deep/nested-other/child")).unwrap();
        fs::create_dir_all(target.join("sub")).unwrap();
        fs::create_dir_all(repo.join("side/x")).unwrap();
        fs::write(repo.join(".git"), "").unwrap();
        fs::write(target.join("Cargo.toml"), "").unwrap();
        fs::write(target.join("sub/.git"), "").unwrap();
        fs::write(repo.join("deep/nested-other/package.json"), "").unwrap();
        fs::write(repo.join("deep/nested-other/child/.git"), "").unwrap();
        fs::write(repo.join("side/go.mod"), "").unwrap();
        fs::write(repo.join("side/x/Cargo.toml"), "").unwrap();

        let config = Config {
            roots: vec![tmp.to_string_lossy().into_owned()],
            nested_projects: vec![target.to_string_lossy().into_owned()],
            ..Config::default()
        };
        let mut found = scan_repos(&config);
        found.sort();

        assert_eq!(
            found,
            vec![
                repo.clone(),
                repo.join("deep/nested-other"),
                repo.join("deep/nested-target"),
                target.join("sub"),
                repo.join("side"),
            ]
        );
    }

    /// When a user explicitly lists a root whose basename matches `ignored_dirs`,
    /// the root itself must still be scanned; only children are pruned.
    #[test]
    #[cfg(unix)]
    fn root_named_like_ignored_dir_is_not_skipped() {
        let tmp = TempDir::new("scan-ignored-root");
        let docs = tmp.join("Documents");
        let repo = docs.join("Jobs");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join(".git"), "").unwrap();

        let config = Config {
            roots: vec![docs.to_string_lossy().into_owned()],
            ignored_dirs: vec!["Documents".to_string(), "node_modules".to_string()],
            ..Config::default()
        };
        let mut scanner = Scanner::new(&config);
        scanner.scan_root(Path::new(&config.roots[0]));

        assert_eq!(scanner.out, vec![repo]);
    }
}
