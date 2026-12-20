//! `pp` — interactive repository picker (console + fuzzy-matcher) and CLI
//! subcommands.
//!
//! UI and IO live here; all cache/search logic is delegated to the `pp` lib
//! crate. Argument parsing uses `usage-rs` derives: the parser, help pages,
//! shell-completion scripts, and the emitted usage spec all come from the
//! same declaration.

use console::{Key, Term, style};
use fuzzy_matcher::{FuzzyMatcher, skim::SkimMatcherV2};
use std::fmt::Write as _;
use std::io::{self, Write};
use usage::{Args, Cli, Subcommands, ValueEnum};

/// Begin/end synchronized update (DEC private mode 2026) and ANSI line clears.
const SYNC_BEGIN: &str = "\x1b[?2026h";
const SYNC_END: &str = "\x1b[?2026l";
const CLEAR_TO_EOL: &str = "\x1b[K";
const CLEAR_BELOW: &str = "\x1b[J";

/// Fast repository locator
#[derive(Cli)]
#[usage(bin = "pp", version, about = "Fast repository locator", completion)]
struct Pp {
    /// Force a fresh scan, bypassing the cache
    #[usage(short, long, global)]
    no_cache: bool,

    #[usage(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommands)]
enum Command {
    /// Rebuild the repository cache
    Index,
    /// Print the plain list of repositories to stdout
    List,
    /// Search the repository cache
    Search(Search),
    /// Clear the repository cache
    Clear,
    /// Generate autocomplete script for specified shell
    Generate(Generate),
}

#[derive(Args)]
struct Search {
    /// Search mode
    #[usage(long, value_enum, default = "substring")]
    mode: SearchModeArg,
    /// Maximum edit distance for fuzzy search (fuzzy mode only)
    #[usage(long, default = "2")]
    distance: u32,
    /// Maximum number of results to print
    #[usage(long)]
    limit: Option<usize>,
    /// Search query
    query: String,
}

/// CLI spelling of [`pp::SearchMode`] (value enums cannot live in the lib).
#[derive(ValueEnum, Clone, Copy, Debug)]
enum SearchModeArg {
    Substring,
    Prefix,
    Fuzzy,
    Subseq,
}

impl From<SearchModeArg> for pp::SearchMode {
    fn from(mode: SearchModeArg) -> Self {
        match mode {
            SearchModeArg::Substring => Self::Substring,
            SearchModeArg::Prefix => Self::Prefix,
            SearchModeArg::Fuzzy => Self::Fuzzy,
            SearchModeArg::Subseq => Self::Subseq,
        }
    }
}

#[derive(Args)]
struct Generate {
    /// Shell to generate completions for
    #[usage(value_enum)]
    shell: Shell,
}

/// Shells with installable completion scripts.
#[derive(ValueEnum, Clone, Copy, Debug)]
enum Shell {
    Bash,
    Elvish,
    Fish,
    /// PowerShell — word stays "powershell" despite the variant name.
    #[usage(name = "powershell")]
    Pwsh,
    Zsh,
}

impl From<Shell> for usage::complete::Shell {
    fn from(shell: Shell) -> Self {
        match shell {
            Shell::Bash => Self::Bash,
            Shell::Elvish => Self::Elvish,
            Shell::Fish => Self::Fish,
            Shell::Pwsh => Self::PowerShell,
            Shell::Zsh => Self::Zsh,
        }
    }
}

/// The ranking key for `query` against `path`, or `None` when nothing matches.
///
/// Every component of `path` is matched independently, so `something` finds
/// `.../something/test/test` while no query can match *across* a separator —
/// which is what keeps a shared parent such as `.../Repositories` from flooding
/// the list. A query that itself contains `/` is matched against the whole
/// path, because there the separator is part of what the user typed.
///
/// The key orders matches: best component score first, then the component
/// closest to the basename (so a repo named `test` outranks a repo whose parent
/// directory is named `test` when both score equally).
fn score_path(matcher: &SkimMatcherV2, path: &str, query: &str) -> Option<(i64, usize)> {
    if query.contains('/') {
        return matcher.fuzzy_match(path, query).map(|score| (score, 0));
    }

    path.rsplit('/')
        .filter(|part| !part.is_empty())
        .enumerate()
        .filter_map(|(depth, part)| matcher.fuzzy_match(part, query).map(|score| (score, depth)))
        .max_by_key(|&(score, depth)| (score, std::cmp::Reverse(depth)))
}

/// RAII guard restoring terminal cursor visibility even on early error return.
struct CursorGuard<'a>(&'a Term);

impl<'a> CursorGuard<'a> {
    fn hide(term: &'a Term) -> io::Result<Self> {
        term.hide_cursor()?;
        Ok(Self(term))
    }
}

impl Drop for CursorGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.show_cursor();
    }
}

enum KeyOutcome {
    Continue,
    Cancel,
    Pick(usize),
}

struct PickerState<'a> {
    items: &'a [&'a str],
    matcher: SkimMatcherV2,
    query: String,
    // Only re-run the matcher when the query changed; arrow keys just redraw.
    last_query: Option<String>,
    filtered: Vec<(usize, (i64, usize))>,
    selected: usize,
}

impl<'a> PickerState<'a> {
    fn new(items: &'a [&'a str]) -> Self {
        Self {
            items,
            matcher: SkimMatcherV2::default(),
            query: String::new(),
            last_query: None,
            filtered: Vec::with_capacity(items.len()),
            selected: 0,
        }
    }

    fn refresh_filter(&mut self) {
        if self.last_query.as_deref() != Some(self.query.as_str()) {
            self.filtered.clear();
            if self.query.is_empty() {
                self.filtered
                    .extend((0..self.items.len()).map(|index| (index, (0, 0))));
            } else {
                self.filtered
                    .extend(self.items.iter().enumerate().filter_map(|(index, item)| {
                        score_path(&self.matcher, item, &self.query).map(|key| (index, key))
                    }));
                self.filtered
                    .sort_unstable_by_key(|&(index, (score, depth))| {
                        (std::cmp::Reverse(score), depth, index)
                    });
            }
            self.last_query = Some(self.query.clone());
        }

        if self.filtered.is_empty() {
            self.selected = 0;
        } else if self.selected >= self.filtered.len() {
            self.selected = self.filtered.len() - 1;
        }
    }

    fn handle_key(&mut self, key: &Key, page_rows: usize) -> KeyOutcome {
        let has_results = !self.filtered.is_empty();
        match *key {
            Key::Enter if has_results => return KeyOutcome::Pick(self.filtered[self.selected].0),
            Key::Escape => return KeyOutcome::Cancel,
            Key::ArrowUp if has_results => self.selected = self.selected.saturating_sub(1),
            Key::ArrowDown if has_results => {
                self.selected = (self.selected + 1).min(self.filtered.len() - 1);
            }
            Key::PageUp if has_results => self.selected = self.selected.saturating_sub(page_rows),
            Key::PageDown if has_results => {
                self.selected = (self.selected + page_rows).min(self.filtered.len() - 1);
            }
            Key::Home if has_results => self.selected = 0,
            Key::End if has_results => self.selected = self.filtered.len() - 1,
            Key::Backspace => {
                self.query.pop();
                self.selected = 0;
            }
            Key::Char(ch) if !ch.is_control() => {
                self.query.push(ch);
                self.selected = 0;
            }
            _ => {}
        }
        KeyOutcome::Continue
    }

    fn render(
        &self,
        term: &Term,
        frame: &mut String,
        drawn: &mut usize,
        rows: usize,
        width: usize,
    ) -> io::Result<()> {
        let start = self.selected.saturating_sub(rows - 1);
        let end = (start + rows).min(self.filtered.len());

        // Compose the whole frame in memory and emit it with a single write.
        // Rows are overwritten in place (`CLEAR_TO_EOL` trims leftovers) rather
        // than blanked first, and wrapped in synchronized-output markers
        // (DEC 2026) so no half-drawn state is shown.
        frame.clear();
        frame.push_str(SYNC_BEGIN);
        if *drawn > 0 {
            let _ = write!(frame, "\x1b[{drawn}A");
        }
        let _ = writeln!(
            frame,
            "\r{} repo {}{CLEAR_TO_EOL}",
            style("?").green(),
            style(console::truncate_str(
                &self.query,
                width.saturating_sub(5),
                "…"
            ))
            .cyan()
        );
        *drawn = 1;
        for (offset, &(index, _)) in self.filtered[start..end].iter().enumerate() {
            let marker = if start + offset == self.selected {
                style("❯").cyan()
            } else {
                style(" ")
            };
            let _ = writeln!(
                frame,
                "{marker} {}{CLEAR_TO_EOL}",
                console::truncate_str(self.items[index], width, "…")
            );
            *drawn += 1;
        }
        frame.push_str(CLEAR_BELOW);
        frame.push_str(SYNC_END);
        term.write_str(frame)?;
        term.flush()
    }
}

/// Interactive fuzzy repository selector over borrowed paths.
///
/// Hand-rolled on `console` + `fuzzy-matcher` (rather than `dialoguer`) so the
/// candidate strings are borrowed straight out of the [`pp::Cache`] mapping:
/// nothing is cloned and the returned index maps exactly back into `items`.
fn pick_repo(items: &[&str]) -> io::Result<Option<usize>> {
    let term = Term::stderr();
    let _cursor = CursorGuard::hide(&term)?;
    let mut state = PickerState::new(items);
    let mut frame = String::new();
    let mut drawn = 0usize;

    let result = loop {
        state.refresh_filter();

        let (term_rows, term_cols) = term.size();
        // One row is the prompt, one is kept free for the final newline.
        let rows = (term_rows as usize).saturating_sub(2).max(1);
        // Rows must never wrap, or `drawn` desyncs from the screen; reserve two
        // columns for the selection marker.
        let width = (term_cols as usize).saturating_sub(2).max(1);

        state.render(&term, &mut frame, &mut drawn, rows, width)?;

        match state.handle_key(&term.read_key()?, rows) {
            KeyOutcome::Continue => {}
            KeyOutcome::Cancel => break None,
            KeyOutcome::Pick(index) => break Some(index),
        }
    };

    if drawn > 0 {
        term.write_str(&format!(
            "{SYNC_BEGIN}\x1b[{drawn}A\r{CLEAR_BELOW}{SYNC_END}"
        ))?;
    }
    Ok(result)
}

fn print_lines<'a>(lines: impl Iterator<Item = &'a str>) -> io::Result<()> {
    let stdout = io::stdout();
    let mut handle = io::BufWriter::new(stdout.lock());

    for line in lines {
        writeln!(handle, "{line}")?;
    }

    handle.flush()
}

fn open_repos_cli(no_cache: bool) -> pp::Result<pp::Cache> {
    let config = pp::load_config();
    let db_path = pp::cache_db_path()?;
    pp::get_repos_with(&config, &db_path, no_cache, |reason| match reason {
        pp::RebuildReason::Missing => eprintln!("Scanning repositories to build cache..."),
        pp::RebuildReason::Stale => eprintln!("Cache is stale, rebuilding..."),
        pp::RebuildReason::Unreadable => eprintln!("Cache is unreadable, rebuilding..."),
    })
}

fn run() -> pp::Result<()> {
    // `parse()` renders help/version and clap-shaped diagnostics itself,
    // exiting the way clap does (2 on a parse failure).
    let pp = Pp::parse();

    match pp.command {
        Some(Command::Generate(generate)) => {
            let script = Pp::completion_script(generate.shell.into());
            io::stdout().write_all(script.as_bytes())?;
        }
        Some(Command::Clear) => {
            let db_path = pp::cache_db_path()?;
            if db_path.exists() {
                std::fs::remove_file(&db_path)?;
                eprintln!("Cache cleared.");
            }
        }
        Some(Command::Index) => {
            let config = pp::load_config();
            let db_path = pp::cache_db_path()?;
            eprintln!("Scanning repositories to build cache...");
            let stats = pp::reindex(&config, &db_path)?;
            eprintln!(
                "Cached {} repositories in {:.2?}.",
                stats.count, stats.elapsed
            );
        }
        Some(Command::List) => {
            let cache = open_repos_cli(pp.no_cache)?;
            print_lines(cache.paths().into_iter())?;
        }
        Some(Command::Search(search)) => {
            let cache = open_repos_cli(pp.no_cache)?;
            let paths = cache.paths();
            let results = pp::search_matches(
                &paths,
                &search.query,
                search.mode.into(),
                search.distance,
                search.limit,
            );
            print_lines(results.into_iter())?;
        }
        None => {
            let cache = open_repos_cli(pp.no_cache)?;
            if cache.is_empty() {
                eprintln!("No repositories found. Run `pp index` to build the cache.");
                return Ok(());
            }

            let items = cache.paths();
            if let Some(index) = pick_repo(&items)? {
                println!("{}", items[index]);
            }
        }
    }

    Ok(())
}

fn main() {
    if let Err(err) = run() {
        // Piping to `head`/`tail` closes stdout early; that is not an error.
        if err.is_broken_pipe() {
            return;
        }

        eprintln!("Error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Score `query` against `path` with the picker's matcher.
    fn score(path: &str, query: &str) -> Option<(i64, usize)> {
        score_path(&SkimMatcherV2::default(), path, query)
    }

    #[test]
    fn matches_a_middle_path_component() {
        // The repo sits at /*/something/*/* — "something" is neither the root
        // nor the basename, and must still be reachable.
        let path = "/home/user/something/test/test";
        assert!(score(path, "some").is_some());
        assert!(score(path, "something").is_some());
        assert!(score(path, "test").is_some());
        assert!(score(path, "nope").is_none());
    }

    #[test]
    fn matches_incrementally() {
        let path = "/home/user/something/test/test";
        for query in [
            "s",
            "so",
            "som",
            "some",
            "somet",
            "someth",
            "somethi",
            "somethin",
            "something",
        ] {
            assert!(
                score(path, query).is_some(),
                "{query:?} should keep matching {path}"
            );
        }
        assert!(score(path, "somethingelse").is_none());
    }

    #[test]
    fn a_shared_prefix_cannot_match_across_separators() {
        let path = "/home/user/Repositories/alpha-store";
        let matcher = SkimMatcherV2::default();
        // A single string would happily match `ster` by hopping across `/` —
        // that is the flood the component split prevents.
        assert!(matcher.fuzzy_match(path, "ster").is_some());
        assert!(score(path, "ster").is_none());
    }

    #[test]
    fn basename_wins_a_score_tie() {
        let repo = score("/home/user/test", "test").unwrap();
        let parent = score("/home/user/test/api", "test").unwrap();
        assert_eq!(repo.0, parent.0);
        assert!(
            (std::cmp::Reverse(repo.0), repo.1) < (std::cmp::Reverse(parent.0), parent.1),
            "the repo named `test` ranks ahead of the repo *under* `test`"
        );
    }

    #[test]
    fn a_query_with_a_slash_matches_the_whole_path() {
        let path = "/home/user/something/test/test";
        assert!(score(path, "something/test").is_some());
        assert!(score(path, "user/something").is_some());
        assert!(score(path, "nope/test").is_none());
    }
}
