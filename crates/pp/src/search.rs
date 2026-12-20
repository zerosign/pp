//! In-memory case-insensitive search and ranking over repository paths.

use std::fmt;
use std::path::Path;
use std::str::FromStr;

/// Search modes supported by [`search_matches`]. All modes are case-insensitive.
///
/// Matching is done in memory over the borrowed repository list; the cache is
/// used purely as storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    /// Case-insensitive substring match over the full path.
    Substring,
    /// Case-insensitive prefix match over the basename.
    Prefix,
    /// Levenshtein (edit distance) match over the basename.
    Fuzzy,
    /// Subsequence match over the basename (e.g. `cfg` matches `config`).
    Subseq,
}

impl FromStr for SearchMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "substring" => Ok(Self::Substring),
            "prefix" => Ok(Self::Prefix),
            "fuzzy" => Ok(Self::Fuzzy),
            "subseq" | "subsequence" => Ok(Self::Subseq),
            other => Err(format!("unknown search mode: {other}")),
        }
    }
}

impl fmt::Display for SearchMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Substring => "substring",
            Self::Prefix => "prefix",
            Self::Fuzzy => "fuzzy",
            Self::Subseq => "subseq",
        };
        f.write_str(name)
    }
}

/// How closely a basename matches the query; used to rank results in the
/// non-fuzzy search modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BasenameRank {
    /// The basename equals the query.
    Exact,
    /// The basename starts with the query.
    Prefix,
    /// Any other match.
    Other,
}

impl BasenameRank {
    fn of(base_lower: &str, query_lower: &str) -> Self {
        if base_lower == query_lower {
            Self::Exact
        } else if base_lower.starts_with(query_lower) {
            Self::Prefix
        } else {
            Self::Other
        }
    }
}

impl From<BasenameRank> for u8 {
    fn from(rank: BasenameRank) -> Self {
        match rank {
            BasenameRank::Exact => 0,
            BasenameRank::Prefix => 1,
            BasenameRank::Other => 2,
        }
    }
}

impl SearchMode {
    /// The default number of edits allowed for [`SearchMode::Fuzzy`].
    pub const DEFAULT_FUZZY_DISTANCE: u32 = 2;

    /// Map an integer FFI mode code (`0..=3`) into a [`SearchMode`],
    /// defaulting unknown codes to [`SearchMode::Substring`].
    #[must_use]
    pub const fn from_code(code: i32) -> Self {
        match code {
            1 => Self::Prefix,
            2 => Self::Fuzzy,
            3 => Self::Subseq,
            _ => Self::Substring,
        }
    }

    /// Whether/how well `repo` matches `query_lower` (already lowercased)
    /// under this mode. Returns `None` for a non-match, or a rank used to
    /// order results.
    fn score(self, repo: &str, query_lower: &str, distance: u32) -> Option<u8> {
        let base_lower = basename(repo).to_lowercase();
        let matched = match self {
            Self::Fuzzy => {
                let dist = edit_distance(&base_lower, query_lower);
                return (dist <= distance as usize).then(|| u8::try_from(dist).unwrap_or(u8::MAX));
            }
            Self::Substring => repo.to_lowercase().contains(query_lower),
            Self::Prefix => base_lower.starts_with(query_lower),
            Self::Subseq => is_subsequence(query_lower, &base_lower),
        };

        matched.then(|| u8::from(BasenameRank::of(&base_lower, query_lower)))
    }
}

/// The last path component of `path`, or the whole string when there is none.
#[must_use]
pub fn basename(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
}

/// Edit distance between `a` and `b` (Levenshtein over Unicode scalar values).
/// Reuses two row buffers via `std::mem::swap` instead of allocating per character.
fn edit_distance(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let m = b_chars.len();

    let mut prev: Vec<usize> = (0..=m).collect();
    let mut curr: Vec<usize> = vec![0usize; m + 1];
    for (i, ac) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &bc) in b_chars.iter().enumerate() {
            let substitution = prev[j] + usize::from(ac != bc);
            curr[j + 1] = substitution.min(prev[j + 1] + 1).min(curr[j] + 1);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[m]
}

/// Whether `needle` appears as a subsequence of `haystack`.
fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut it = haystack.chars();
    needle.chars().all(|c| it.any(|h| h == c))
}

/// Search an already-loaded repository list.
///
/// Callers that hold their own cached [`crate::Cache`] (notably the picker and
/// the nvim FFI bridge) can search borrowed paths without re-reading or
/// re-allocating the list. Results are ranked (fuzzy by edit distance;
/// otherwise exact basename, basename prefix, then the rest) and returned in
/// sorted order.
#[must_use]
pub fn search_matches<'a>(
    repos: &[&'a str],
    query: &str,
    mode: SearchMode,
    distance: u32,
    limit: Option<usize>,
) -> Vec<&'a str> {
    let query_lower = query.to_lowercase();

    let mut matched: Vec<(u8, &'a str)> = repos
        .iter()
        .copied()
        .filter_map(|repo| {
            mode.score(repo, &query_lower, distance)
                .map(|score| (score, repo))
        })
        .collect();

    matched.sort_by_key(|item| item.0);
    matched
        .into_iter()
        .take(limit.unwrap_or(usize::MAX))
        .map(|(_, repo)| repo)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPOS: [&str; 6] = [
        "/home/u/Repos/config",
        "/home/u/Repos/config-manager",
        "/home/u/Repos/dotfiles",
        "/home/u/Repos/Dotfiles-Tools",
        "/home/u/Repos/pp",
        "/home/u/Repos/rust-pp",
    ];

    fn repos() -> Vec<&'static str> {
        REPOS.to_vec()
    }

    #[test]
    fn basename_returns_last_component() {
        assert_eq!(basename("/home/u/Repos/config"), "config");
        assert_eq!(basename("config"), "config");
    }

    #[test]
    fn substring_is_case_insensitive_over_full_path() {
        let results = search_matches(&repos(), "CONFIG", SearchMode::Substring, 0, None);
        assert_eq!(
            results,
            vec!["/home/u/Repos/config", "/home/u/Repos/config-manager"]
        );
    }

    #[test]
    fn prefix_matches_basename_case_insensitively() {
        let results = search_matches(&repos(), "dot", SearchMode::Prefix, 0, None);
        assert_eq!(
            results,
            vec!["/home/u/Repos/dotfiles", "/home/u/Repos/Dotfiles-Tools"]
        );
    }

    #[test]
    fn fuzzy_respects_distance() {
        let results = search_matches(&repos(), "pp", SearchMode::Fuzzy, 1, None);
        assert_eq!(results, vec!["/home/u/Repos/pp"]);
        assert_eq!(edit_distance("kitten", "sitten"), 1);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
    }

    #[test]
    fn fuzzy_ranks_by_edit_distance() {
        let results = search_matches(&repos(), "cfg", SearchMode::Fuzzy, 3, None);
        // "config" (3) and "pp" (3) tie on distance; stable sort keeps their
        // original relative order, so "config" comes first.
        assert_eq!(results, vec!["/home/u/Repos/config", "/home/u/Repos/pp"]);
    }

    #[test]
    fn subseq_matches_query_in_order() {
        let results = search_matches(&repos(), "cfg", SearchMode::Subseq, 0, None);
        assert_eq!(
            results,
            vec!["/home/u/Repos/config", "/home/u/Repos/config-manager"]
        );
    }

    #[test]
    fn exact_basename_ranks_first() {
        let results = search_matches(&repos(), "pp", SearchMode::Substring, 0, None);
        assert_eq!(results, vec!["/home/u/Repos/pp", "/home/u/Repos/rust-pp"]);
    }

    #[test]
    fn limit_caps_results() {
        let results = search_matches(&repos(), "config", SearchMode::Substring, 0, Some(1));
        assert_eq!(results, vec!["/home/u/Repos/config"]);
    }

    #[test]
    fn empty_query_matches_everything_for_prefix() {
        let results = search_matches(&repos(), "", SearchMode::Prefix, 0, None);
        assert_eq!(results.len(), REPOS.len());
    }
}
