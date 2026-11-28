//! `.gitignore` rules and `--exclude` globs, matched by pack itself.
//!
//! The subset of gitignore(5) that decides what a tree holds:
//!
//! - blank lines and lines starting with `#` are skipped; `\#` and `\!` start
//!   a pattern with a literal `#` or `!`; unescaped trailing spaces are dropped
//! - `!` negates: a later match re-includes what an earlier one excluded
//! - a trailing `/` matches directories only
//! - a pattern with a `/` at its start or middle is anchored to the folder of
//!   its `.gitignore`; one without matches a name at any depth below it
//! - `*` and `?` never cross `/`; `[abc]`, `[a-z]`, `[!a-z]` match one
//!   character; a whole `**` segment spans zero or more folders, and a
//!   trailing `/**` everything inside
//!
//! As in git, the last matching rule wins, deeper `.gitignore` files come
//! after shallower ones, and nothing inside an excluded folder can be
//! re-included, because pack never walks into it.

#[derive(Debug, Clone)]
pub struct Rule {
    /// The folder of the `.gitignore` this came from, relative to the source,
    /// `/`-separated, empty for the root.
    base: String,
    segments: Vec<Vec<char>>,
    negated: bool,
    directory_only: bool,
}

impl Rule {
    /// One line of a `.gitignore` in folder `base`, or None for a blank line
    /// or a comment.
    pub fn parse(line: &str, base: &str) -> Option<Rule> {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let line = trim_unescaped_trailing_spaces(line);
        let (negated, mut pattern) = match line.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, line),
        };
        if pattern.starts_with("\\#") || pattern.starts_with("\\!") {
            pattern = &pattern[1..];
        }
        let directory_only = pattern.ends_with('/');
        let pattern = pattern.trim_end_matches('/');
        if pattern.is_empty() {
            return None;
        }
        let anchored = pattern.contains('/');
        let pattern = pattern.strip_prefix('/').unwrap_or(pattern);
        if pattern.is_empty() {
            return None;
        }
        let mut segments: Vec<Vec<char>> = Vec::new();
        if !anchored {
            segments.push("**".chars().collect());
        }
        segments.extend(
            pattern
                .split('/')
                .filter(|segment| !segment.is_empty())
                .map(|segment| segment.chars().collect()),
        );
        Some(Rule {
            base: base.to_owned(),
            segments,
            negated,
            directory_only,
        })
    }

    /// An `--exclude` glob: matched against the whole relative path, or, with
    /// no `/` in it, against a name at any depth. It excludes the folder it
    /// names and everything inside.
    pub fn exclude(glob: &str) -> Option<Rule> {
        let glob = glob.strip_prefix("./").unwrap_or(glob);
        let mut rule = Rule::parse(glob, "")?;
        rule.negated = false;
        Some(rule)
    }

    fn matches(&self, path: &str, is_dir: bool) -> bool {
        if self.directory_only && !is_dir {
            return false;
        }
        let relative = if self.base.is_empty() {
            path
        } else {
            match path
                .strip_prefix(self.base.as_str())
                .and_then(|rest| rest.strip_prefix('/'))
            {
                Some(rest) => rest,
                None => return false,
            }
        };
        let segments: Vec<Vec<char>> = relative.split('/').map(|s| s.chars().collect()).collect();
        path_match(&self.segments, &segments)
    }
}

/// Whether `path` (relative, `/`-separated) is excluded by `rules`, read in
/// order with the last match winning.
pub fn ignored(rules: &[Rule], path: &str, is_dir: bool) -> bool {
    let mut verdict = false;
    for rule in rules {
        if rule.matches(path, is_dir) {
            verdict = !rule.negated;
        }
    }
    verdict
}

/// Whether any of `rules` matches, ignoring negation: for `--exclude`.
pub fn any_match(rules: &[Rule], path: &str, is_dir: bool) -> bool {
    rules.iter().any(|rule| rule.matches(path, is_dir))
}

/// Every rule in the text of one `.gitignore` in folder `base`.
pub fn parse_file(text: &str, base: &str) -> Vec<Rule> {
    text.lines()
        .filter_map(|line| Rule::parse(line, base))
        .collect()
}

fn trim_unescaped_trailing_spaces(line: &str) -> &str {
    let mut end = line.len();
    while end > 0 && line.as_bytes()[end - 1] == b' ' {
        if end >= 2 && line.as_bytes()[end - 2] == b'\\' {
            break;
        }
        end -= 1;
    }
    &line[..end]
}

/// Pattern segments against path segments, where a `**` segment spans zero
/// or more path segments. A trailing `**` needs at least one: `dir/**` is what
/// is inside `dir`, not `dir` itself. Dynamic programming, so no pattern can
/// make it exponential.
fn path_match(pattern: &[Vec<char>], path: &[Vec<char>]) -> bool {
    let star = |segment: &Vec<char>| segment.len() == 2 && segment[0] == '*' && segment[1] == '*';
    let trailing = pattern.len() > 1 && pattern.last().is_some_and(star);
    let (n, m) = (pattern.len(), path.len());
    // reach[i][j]: pattern[..i] matches path[..j].
    let mut reach = vec![vec![false; m + 1]; n + 1];
    reach[0][0] = true;
    for i in 1..=n {
        let segment = &pattern[i - 1];
        if star(segment) {
            let at_least_one = trailing && i == n;
            for j in 0..=m {
                reach[i][j] = (!at_least_one && reach[i - 1][j])
                    || (j > 0 && reach[i][j - 1])
                    || (at_least_one && j > 0 && reach[i - 1][j - 1]);
            }
        } else {
            for j in 1..=m {
                reach[i][j] = reach[i - 1][j - 1] && segment_match(segment, &path[j - 1]);
            }
        }
    }
    reach[n][m]
}

/// One segment: `*`, `?`, `[...]` and `\x`, with star backtracking.
fn segment_match(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut resume: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() {
            match pattern[p] {
                '*' => {
                    while p < pattern.len() && pattern[p] == '*' {
                        p += 1;
                    }
                    resume = Some((p, n));
                    continue;
                }
                '?' => {
                    p += 1;
                    n += 1;
                    continue;
                }
                '[' => {
                    if let Some((matched, next)) = class(pattern, p, name[n]) {
                        if matched {
                            p = next;
                            n += 1;
                            continue;
                        }
                    } else if name[n] == '[' {
                        p += 1;
                        n += 1;
                        continue;
                    }
                }
                '\\' if p + 1 < pattern.len() => {
                    if pattern[p + 1] == name[n] {
                        p += 2;
                        n += 1;
                        continue;
                    }
                }
                literal => {
                    if literal == name[n] {
                        p += 1;
                        n += 1;
                        continue;
                    }
                }
            }
        }
        match resume {
            Some((star_p, star_n)) => {
                p = star_p;
                n = star_n + 1;
                resume = Some((star_p, star_n + 1));
            }
            None => return false,
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// A `[...]` class starting at `start`: whether `c` is in it, and the index
/// past it. None when the class is not closed, so `[` is literal.
fn class(pattern: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negated = matches!(pattern.get(i), Some('!' | '^'));
    if negated {
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    while i < pattern.len() {
        let mut low = pattern[i];
        if low == ']' && !first {
            return Some((matched != negated, i + 1));
        }
        first = false;
        if low == '\\' && i + 1 < pattern.len() {
            i += 1;
            low = pattern[i];
        }
        if i + 2 < pattern.len() && pattern[i + 1] == '-' && pattern[i + 2] != ']' {
            let high = pattern[i + 2];
            if low <= c && c <= high {
                matched = true;
            }
            i += 3;
        } else {
            if low == c {
                matched = true;
            }
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str) -> Vec<Rule> {
        parse_file(text, "")
    }

    #[test]
    fn comments_blank_lines_and_escapes() {
        assert!(rules("# a comment\n\n   \n").is_empty());
        assert!(Rule::parse("# x", "").is_none());
        assert!(Rule::parse("", "").is_none());
        let hash = rules("\\#notes");
        assert!(ignored(&hash, "#notes", false));
        let bang = rules("\\!important");
        assert!(ignored(&bang, "!important", false));
        assert!(ignored(&rules("trail   "), "trail", false));
        assert!(ignored(&rules("trail\\ "), "trail ", false));
    }

    #[test]
    fn an_unanchored_name_matches_at_any_depth() {
        let r = rules("*.log\nbuild");
        assert!(ignored(&r, "a.log", false));
        assert!(ignored(&r, "deep/er/a.log", false));
        assert!(ignored(&r, "build", true));
        assert!(ignored(&r, "src/build", true));
        assert!(!ignored(&r, "a.logs", false));
        assert!(!ignored(&r, "src/builder", true));
    }

    #[test]
    fn a_leading_or_middle_slash_anchors() {
        let r = rules("/target\ndocs/*.md");
        assert!(ignored(&r, "target", true));
        assert!(!ignored(&r, "crates/target", true));
        assert!(ignored(&r, "docs/a.md", false));
        assert!(!ignored(&r, "docs/sub/a.md", false));
        assert!(!ignored(&r, "other/docs/a.md", false));
    }

    #[test]
    fn a_trailing_slash_is_directories_only() {
        let r = rules("cache/");
        assert!(ignored(&r, "cache", true));
        assert!(ignored(&r, "x/cache", true));
        assert!(!ignored(&r, "cache", false));
    }

    #[test]
    fn negation_and_last_match_wins() {
        let r = rules("*.log\n!keep.log");
        assert!(ignored(&r, "a.log", false));
        assert!(!ignored(&r, "keep.log", false));
        assert!(!ignored(&r, "sub/keep.log", false));
        let r = rules("!keep.log\n*.log");
        assert!(ignored(&r, "keep.log", false));
    }

    #[test]
    fn double_star_spans_folders() {
        let r = rules("**/node_modules\na/**/z\nout/**");
        assert!(ignored(&r, "node_modules", true));
        assert!(ignored(&r, "x/y/node_modules", true));
        assert!(ignored(&r, "a/z", false));
        assert!(ignored(&r, "a/b/c/z", false));
        assert!(!ignored(&r, "b/a/z", false));
        assert!(ignored(&r, "out/file", false));
        assert!(ignored(&r, "out/deep/file", false));
        assert!(!ignored(&r, "out", true), "out/** is what is inside out");
    }

    #[test]
    fn question_marks_and_classes() {
        let r = rules("file?.txt\n[abc].md\n[!0-9]x\nliteral[");
        assert!(ignored(&r, "file1.txt", false));
        assert!(!ignored(&r, "file12.txt", false));
        assert!(!ignored(&r, "file/.txt", false));
        assert!(ignored(&r, "b.md", false));
        assert!(!ignored(&r, "d.md", false));
        assert!(ignored(&r, "ax", false));
        assert!(!ignored(&r, "1x", false));
        assert!(ignored(&r, "literal[", false));
    }

    #[test]
    fn stars_never_cross_a_slash() {
        let r = rules("/a*b");
        assert!(ignored(&r, "aXYb", false));
        assert!(!ignored(&r, "a/b", false));
        assert!(segment_match(
            &"*.*.*".chars().collect::<Vec<_>>(),
            &"a.b.c".chars().collect::<Vec<_>>()
        ));
        let long: Vec<char> = "a".repeat(200).chars().collect();
        let pathological: Vec<char> = "*a*a*a*a*a*a*a*b".chars().collect();
        assert!(!segment_match(&pathological, &long));
    }

    #[test]
    fn a_nested_gitignore_applies_below_its_own_folder() {
        let mut r = rules("*.tmp");
        r.extend(parse_file("/local\n!*.tmp\n", "sub"));
        assert!(ignored(&r, "a.tmp", false));
        assert!(!ignored(&r, "sub/a.tmp", false), "the deeper negation wins");
        assert!(ignored(&r, "sub/local", false));
        assert!(!ignored(&r, "local", false));
        assert!(!ignored(&r, "subway/local", false));
    }

    #[test]
    fn excludes_match_names_and_paths() {
        let e: Vec<Rule> = ["secret.txt", "./build/*", "!x"]
            .iter()
            .filter_map(|g| Rule::exclude(g))
            .collect();
        assert!(any_match(&e, "secret.txt", false));
        assert!(any_match(&e, "deep/secret.txt", false));
        assert!(any_match(&e, "build/a", false));
        assert!(!any_match(&e, "src/build/a", false));
        assert!(
            any_match(&e, "x", false),
            "a leading ! is not negation for --exclude"
        );
    }
}
