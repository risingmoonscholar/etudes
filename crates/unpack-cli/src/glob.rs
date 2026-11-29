//! A small glob matcher for archive member paths. No regex, no crate.
//!
//! Paths and patterns are `/`-separated. Within one path segment:
//!
//! - `*` matches any run of characters, including none, but never `/`
//! - `?` matches exactly one character, never `/`
//! - `[abc]`, `[a-z]` match one listed character; `[!a-z]` (or `[^a-z]`)
//!   matches one character not listed. A `]` first in the class is literal.
//! - `\x` matches `x` literally
//!
//! A segment that is exactly `**` matches zero or more whole segments, so
//! `**/*.md` matches `a.md` and `docs/guide/a.md`. A `**` inside a longer
//! segment behaves as `*`.
//!
//! Matching is linear in practice: segments are matched by the usual
//! star-backtracking walk, and `**` runs over a table of (pattern segment,
//! path segment) pairs, so no pattern can make it exponential.

/// The longest pattern accepted, in bytes.
pub const MAX_PATTERN_BYTES: usize = 1024;

/// Check a pattern before it is used: bounded, non-empty, and every `[`
/// closed.
pub fn validate(pattern: &str) -> Result<(), String> {
    if pattern.is_empty() {
        return Err("a pattern is empty".into());
    }
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err(format!(
            "a pattern is longer than {MAX_PATTERN_BYTES} bytes"
        ));
    }
    if pattern.contains('\0') {
        return Err("a pattern contains NUL".into());
    }
    for segment in pattern.split('/') {
        let chars: Vec<char> = segment.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            match chars[i] {
                '\\' => i += 2,
                '[' => match class_end(&chars, i) {
                    Some(end) => i = end + 1,
                    None => {
                        return Err(format!(
                            "the pattern {pattern:?} has a `[` that is never closed"
                        ));
                    }
                },
                _ => i += 1,
            }
        }
    }
    Ok(())
}

/// Whether `path` matches `pattern` as a whole. Leading `./` and trailing `/`
/// on either side are ignored, as are empty segments.
pub fn matches(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = segments(pattern);
    let path: Vec<&str> = segments(path);
    // reach[p][s]: pattern[p..] can match path[s..].
    let (np, ns) = (pattern.len(), path.len());
    let mut reach = vec![vec![false; ns + 1]; np + 1];
    reach[np][ns] = true;
    for p in (0..np).rev() {
        for s in (0..=ns).rev() {
            reach[p][s] = if pattern[p] == "**" {
                // Zero segments, or one more and stay on `**`.
                reach[p + 1][s] || (s < ns && reach[p][s + 1])
            } else {
                s < ns && segment_matches(pattern[p], path[s]) && reach[p + 1][s + 1]
            };
        }
    }
    reach[0][0]
}

/// Split into non-empty segments, without `.` ones.
fn segments(text: &str) -> Vec<&str> {
    text.split('/')
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .collect()
}

/// The index of the `]` closing the class opened at `start`, if any.
fn class_end(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start + 1;
    if matches!(chars.get(i), Some('!' | '^')) {
        i += 1;
    }
    // A `]` straight after the opening (or its negation) is a member.
    if chars.get(i) == Some(&']') {
        i += 1;
    }
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            ']' => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Whether `c` is in the class `chars[start..=end]`.
fn class_contains(chars: &[char], start: usize, end: usize, c: char) -> bool {
    let mut i = start + 1;
    let negated = matches!(chars.get(i), Some('!' | '^'));
    if negated {
        i += 1;
    }
    let mut found = false;
    let mut first = true;
    while i < end {
        let mut low = chars[i];
        if low == '\\' && i + 1 < end {
            i += 1;
            low = chars[i];
        } else if low == ']' && !first {
            break;
        }
        first = false;
        // A range: `a-z`, where `-` is not the last member.
        if i + 2 < end && chars[i + 1] == '-' {
            let mut high = chars[i + 2];
            let mut step = 3;
            if high == '\\' && i + 3 < end {
                high = chars[i + 3];
                step = 4;
            }
            if low <= c && c <= high {
                found = true;
            }
            i += step;
            continue;
        }
        if low == c {
            found = true;
        }
        i += 1;
    }
    found != negated
}

/// One pattern segment against one path segment.
fn segment_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    // Where the last `*` was, and how much of the text it has taken.
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        let step = match p.get(pi) {
            Some('*') => {
                // `**` inside a segment is one `*`.
                let mut next = pi;
                while p.get(next) == Some(&'*') {
                    next += 1;
                }
                star = Some((next, ti));
                pi = next;
                continue;
            }
            Some('?') => Some(pi + 1),
            Some('[') => match class_end(&p, pi) {
                Some(end) if class_contains(&p, pi, end, t[ti]) => Some(end + 1),
                Some(_) => None,
                // An unclosed `[` is literal.
                None => (t[ti] == '[').then_some(pi + 1),
            },
            Some('\\') if pi + 1 < p.len() => (p[pi + 1] == t[ti]).then_some(pi + 2),
            Some(&c) => (c == t[ti]).then_some(pi + 1),
            None => None,
        };
        match step {
            Some(next) => {
                pi = next;
                ti += 1;
            }
            None => match star {
                // Let the last `*` take one more character and try again.
                Some((after, taken)) => {
                    star = Some((after, taken + 1));
                    pi = after;
                    ti = taken + 1;
                }
                None => return false,
            },
        }
    }
    while p.get(pi) == Some(&'*') {
        pi += 1;
    }
    pi == p.len()
}

/// Whether a member is selected by any of `patterns`: the member itself, or a
/// folder it is inside, matches one. So `docs` selects everything under
/// `docs/`, and `docs/*.md` only the Markdown files directly in it.
pub fn selects(patterns: &[String], member: &str) -> bool {
    let parts = segments(member);
    (1..=parts.len()).any(|len| {
        let prefix = parts[..len].join("/");
        patterns.iter().any(|pattern| matches(pattern, &prefix))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn star_and_question_stay_inside_one_segment() {
        assert!(matches("*.txt", "notes.txt"));
        assert!(matches("*.txt", ".txt"));
        assert!(!matches("*.txt", "docs/notes.txt"));
        assert!(matches("docs/*.txt", "docs/notes.txt"));
        assert!(matches("note?.txt", "notes.txt"));
        assert!(!matches("note?.txt", "note.txt"));
        assert!(!matches("a?b", "a/b"));
        assert!(matches("a*b*c", "aXXbYYc"));
        assert!(!matches("a*b*c", "aXXbYY"));
        assert!(matches("*", "anything"));
        assert!(!matches("*", "two/segments"));
    }

    #[test]
    fn double_star_spans_whole_segments() {
        assert!(matches("**/*.md", "a.md"));
        assert!(matches("**/*.md", "docs/guide/a.md"));
        assert!(!matches("**/*.md", "docs/guide/a.txt"));
        assert!(matches("docs/**", "docs/a/b/c"));
        assert!(matches("docs/**", "docs"));
        assert!(matches("a/**/z", "a/z"));
        assert!(matches("a/**/z", "a/b/c/z"));
        assert!(!matches("a/**/z", "b/c/z"));
        assert!(matches("**", "x/y"));
        // Inside a longer segment it is a plain star.
        assert!(matches("a**.txt", "abc.txt"));
        assert!(!matches("a**.txt", "a/b.txt"));
    }

    #[test]
    fn classes_ranges_and_negation() {
        assert!(matches("[abc].txt", "b.txt"));
        assert!(!matches("[abc].txt", "d.txt"));
        assert!(matches("file[0-9]", "file7"));
        assert!(!matches("file[0-9]", "filex"));
        assert!(matches("[!a-z]*", "Readme"));
        assert!(!matches("[!a-z]*", "readme"));
        assert!(matches("[^a-z]*", "1st"));
        assert!(matches("[]x]", "]"));
        assert!(matches("[a-]", "-"));
        assert!(!matches("[ab]", "/"));
    }

    #[test]
    fn escapes_and_unclosed_brackets_are_literal() {
        assert!(matches(r"\*.txt", "*.txt"));
        assert!(!matches(r"\*.txt", "a.txt"));
        assert!(matches(r"a\?", "a?"));
        assert!(validate("[abc").is_err());
        assert!(validate("ok/[a-z]/*.rs").is_ok());
        assert!(validate("").is_err());
        assert!(validate(&"a".repeat(MAX_PATTERN_BYTES + 1)).is_err());
    }

    #[test]
    fn a_backslash_inside_a_class_escapes_one_member() {
        // `\]` is a member, not the end of the class.
        for c in ["a", "]", "b"] {
            assert!(matches(r"[a\]b]", c), "{c}");
        }
        for c in ["c", r"\", "["] {
            assert!(!matches(r"[a\]b]", c), "{c}");
        }
        assert!(matches(r"x[a\]b]y", "x]y"));
        // `\a` is `a`, and still opens a range.
        assert!(matches(r"[\a-z]", "a"));
        assert!(matches(r"[\a-z]", "m"));
        assert!(matches(r"[\a-z]", "z"));
        assert!(!matches(r"[\a-z]", r"\"));
        assert!(!matches(r"[\a-z]", "A"));
        assert!(!matches(r"[\a-z]", "-"));
        // An escaped range end.
        assert!(matches(r"[a-\z]", "q"));
        assert!(!matches(r"[a-\z]", r"\"));
        assert!(matches(r"[!\]]", "a"));
        assert!(!matches(r"[!\]]", "]"));
    }

    #[test]
    fn validate_reads_backslash_escapes() {
        // An escaped `[` opens nothing, so nothing needs closing.
        assert!(validate(r"\[").is_ok());
        assert!(validate(r"notes\[draft").is_ok());
        assert!(matches(r"notes\[draft", "notes[draft"));
        assert!(validate(r"a\[b/\[c").is_ok());
        // An escaped `]` does not close a class.
        assert!(validate(r"[a\]").is_err());
        assert!(validate(r"[a\]]").is_ok());
        assert!(validate(r"[\]]").is_ok());
        // And an unescaped `[` still has to close.
        assert!(validate(r"\[[").is_err());
    }

    #[test]
    fn a_pattern_of_exactly_the_limit_is_accepted() {
        let at_limit = "a".repeat(MAX_PATTERN_BYTES);
        assert_eq!(validate(&at_limit), Ok(()));
        let over = "a".repeat(MAX_PATTERN_BYTES + 1);
        assert_eq!(
            validate(&over),
            Err(format!(
                "a pattern is longer than {MAX_PATTERN_BYTES} bytes"
            ))
        );
        // Bytes, not characters: 512 two-byte characters are exactly the limit.
        assert_eq!(validate(&"é".repeat(MAX_PATTERN_BYTES / 2)), Ok(()));
        assert!(validate(&format!("{}a", "é".repeat(MAX_PATTERN_BYTES / 2))).is_err());
    }

    #[test]
    fn dot_slash_and_trailing_slash_do_not_matter() {
        assert!(matches("docs", "./docs/"));
        assert!(matches("./docs/*.md", "docs/a.md"));
    }

    #[test]
    fn a_folder_selects_what_is_inside_it() {
        let only = vec!["docs".to_string()];
        assert!(selects(&only, "docs/"));
        assert!(selects(&only, "docs/a/b.txt"));
        assert!(!selects(&only, "src/docs.txt"));
        let md = vec!["docs/*.md".to_string()];
        assert!(selects(&md, "docs/a.md"));
        assert!(!selects(&md, "docs/deep/a.md"));
        assert!(!selects(&md, "docs/"));
    }

    #[test]
    fn many_double_stars_stay_fast() {
        let pattern = "**/".repeat(40) + "*.never";
        let path = vec!["d"; 200].join("/");
        let started = std::time::Instant::now();
        assert!(!matches(&pattern, &path));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        let star = "*a".repeat(50);
        let text = "a".repeat(49);
        assert!(!segment_matches(&star, &text));
    }
}
