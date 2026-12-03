//! The command line, read once and in one place.
//!
//! `std::env::args()` panics on an argument that is not valid UTF-8. The tools
//! read `args_os()` here instead and refuse such an argument with exit 2 and
//! the `invalid_arguments` reason. A file name with those bytes cannot exist
//! on APFS, and no option takes a value that is not text, so there is nothing
//! to guess at: the person is told which argument it was.

use std::ffi::OsString;
use std::process::ExitCode;

/// The first argument that is not valid text.
#[derive(Debug, PartialEq, Eq)]
pub struct BadArgument {
    /// 1-based, not counting the program name.
    pub position: usize,
    /// The argument for a message: invalid bytes and control characters are
    /// shown as `?`, so no raw byte reaches the terminal.
    pub shown: String,
}

/// An argument for a message, with invalid bytes and control characters as `?`.
fn shown_os(arg: &OsString) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::new();
    for chunk in arg.as_os_str().as_bytes().utf8_chunks() {
        out.push_str(&crate::shown_text(chunk.valid()));
        if !chunk.invalid().is_empty() {
            out.push('?');
        }
    }
    out
}

/// Decode every word so the tool can parse its invocation even when a word
/// contains invalid bytes. The accompanying error must be reported before execution.
pub fn decode(args: impl IntoIterator<Item = OsString>) -> (Vec<String>, Option<BadArgument>) {
    let mut bad = None;
    let words = args
        .into_iter()
        .enumerate()
        .map(|(i, arg)| {
            arg.into_string().unwrap_or_else(|raw| {
                bad.get_or_insert_with(|| BadArgument {
                    position: i + 1,
                    shown: shown_os(&raw),
                });
                raw.to_string_lossy().into_owned()
            })
        })
        .collect();
    (words, bad)
}

impl BadArgument {
    pub fn refuse(&self, tool: &str) -> ExitCode {
        eprintln!("{}", message(tool, self));
        crate::envelope::reason(crate::reason::Reason::refusal(
            crate::reason::Code::InvalidArguments,
            None,
        ));
        ExitCode::from(2)
    }
}

/// The sentence for a bad argument.
pub fn message(tool: &str, bad: &BadArgument) -> String {
    format!(
        "{tool}: argument {} ({}) has bytes that are not valid text. Nothing was changed. Type it again without them.",
        bad.position, bad.shown
    )
}

/// Output mode for dispatcher commands that have no value-taking options.
pub fn json_before_terminator_os(args: &[OsString]) -> bool {
    args.iter()
        .take_while(|arg| arg.as_os_str() != "--")
        .any(|arg| arg.as_os_str() == "--json")
}

/// Split `--opt=value` into `("--opt", "value")`. Returns `None` for tokens
/// without `=` or that do not start with `--` (including `"--"` itself).
pub fn split_long_option(arg: &str) -> Option<(&str, &str)> {
    if !arg.starts_with("--") {
        return None;
    }
    let (name, value) = arg.split_once('=')?;
    if name == "--" {
        return None;
    }
    Some((name, value))
}

/// True when `value` looks like a negative number (`-1`, `-3d`, etc.) rather
/// than an option flag.
pub fn is_negative_number(value: &str) -> bool {
    value.starts_with('-') && value[1..].starts_with(|c: char| c.is_ascii_digit())
}

/// A single-pass parsed command line: flags (with values) from before `--`,
/// positional operands (including everything after the first `--`), and
/// whether `--help`/`-h` or `--version`/`-V` appeared in option position.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedArgs {
    pub command: &'static str,
    pub flags: Vec<(String, Option<String>)>,
    pub positionals: Vec<String>,
    pub help: bool,
    pub version: bool,
}

#[derive(Debug)]
pub enum OptionError<'a> {
    Unknown(&'a str),
    Missing(&'a str, Option<&'a str>),
    UnexpectedValue(&'a str),
    Repeated(&'a str),
}

impl OptionError<'_> {
    pub fn message(&self) -> String {
        match *self {
            Self::Unknown(name) => format!("unknown option {}.", crate::shown_text(name)),
            Self::Missing(name, Some("--")) => {
                format!("{name} needs a value before `--`.")
            }
            Self::Missing(name, Some(next)) if !next.is_empty() => format!(
                "{name} needs a value, and `{}` is another option.",
                crate::shown_text(next)
            ),
            Self::Missing(name, _) => format!("{name} needs a value."),
            Self::UnexpectedValue(name) => format!("{name} does not take a value."),
            Self::Repeated(name) => format!(
                "{name} was given more than once, and only the first would have been used. Remove the ones you do not mean."
            ),
        }
    }
}

/// Read through errors so output mode and operation reflect every actual flag.
/// Once the first terminator is seen all remaining words are literal operands.
pub fn parse_options<'a>(
    parsed: &mut ParsedArgs,
    words: &'a [String],
    allowed: &[(&str, bool)],
    repeatable: &[&str],
    accepts_value: impl Fn(&str, &str) -> bool,
) -> Result<(), OptionError<'a>> {
    let mut words = words.iter().map(String::as_str).peekable();
    let mut first_error = None;
    while let Some(word) = words.next() {
        if word == "--" {
            parsed.positionals.extend(words.map(str::to_owned));
            break;
        }
        if !word.starts_with('-') || word == "-" {
            parsed.positionals.push(word.to_owned());
            continue;
        }
        let (name, attached) = split_long_option(word).map_or((word, None), |(n, v)| (n, Some(v)));
        let takes_value = match name {
            "--help" | "-h" | "--version" | "-V" => false,
            _ => match allowed.iter().find(|(flag, _)| *flag == name) {
                Some((_, takes_value)) => *takes_value,
                None => {
                    // Even a command that refuses --json must report that refusal as JSON.
                    if word == "--json" {
                        parsed.flags.push((word.to_owned(), None));
                    }
                    first_error.get_or_insert(OptionError::Unknown(word));
                    continue;
                }
            },
        };
        let value = if takes_value {
            let value = match attached {
                Some(v) => Some(v),
                None => words.next_if(|v| *v != "--" && accepts_value(name, v)),
            };
            if value.is_none_or(str::is_empty) {
                first_error.get_or_insert(OptionError::Missing(
                    name,
                    value.or_else(|| words.peek().copied()),
                ));
                continue;
            }
            value.map(str::to_owned)
        } else {
            if attached.is_some() {
                first_error.get_or_insert(OptionError::UnexpectedValue(name));
                continue;
            }
            None
        };
        match name {
            "--help" | "-h" => parsed.help = true,
            "--version" | "-V" => parsed.version = true,
            _ => {
                if !repeatable.contains(&name) && parsed.has(name) {
                    first_error.get_or_insert(OptionError::Repeated(name));
                }
                parsed.flags.push((name.to_owned(), value));
            }
        }
    }
    // Asking for help wins over every other mistake on the line, as it did
    // before options were parsed once: the person learns the right spelling.
    if parsed.help {
        return Ok(());
    }
    first_error.map_or(Ok(()), Err)
}

impl ParsedArgs {
    /// A leading help or version subcommand has the same options as its flag spelling.
    pub fn help_or_version(words: &[String]) -> (Self, &[String]) {
        let first = words.first().map(String::as_str);
        let parsed = Self {
            help: first == Some("help"),
            version: first == Some("version"),
            ..Self::default()
        };
        let start = usize::from(parsed.help || parsed.version);
        (parsed, &words[start..])
    }

    pub fn invocation(&self, operation: crate::envelope::Operation) -> crate::envelope::Invocation {
        crate::envelope::Invocation {
            operation,
            json: self.has("--json"),
            no_journal: self.has("--no-journal"),
            progress_json: self.has(crate::progress::FLAG),
        }
    }

    pub fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|(name, _)| name == flag)
    }

    pub fn value(&self, flag: &str) -> Option<String> {
        self.flags
            .iter()
            .find(|(name, _)| name == flag)
            .and_then(|(_, value)| value.clone())
    }

    pub fn value_ref(&self, flag: &str) -> Option<&str> {
        self.flags
            .iter()
            .find(|(name, _)| name == flag)
            .and_then(|(_, value)| value.as_deref())
    }

    pub fn values(&self, flag: &str) -> Vec<String> {
        self.flags
            .iter()
            .filter(|(name, _)| name == flag)
            .filter_map(|(_, value)| value.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    fn os(bytes: &[u8]) -> OsString {
        OsString::from_vec(bytes.to_vec())
    }

    #[test]
    fn text_passes_through() {
        let (got, bad) = decode([os(b"scan"), os("café".as_bytes())]);
        assert!(bad.is_none());
        assert_eq!(got, ["scan", "café"]);
    }

    #[test]
    fn first_bad_argument_is_named_without_its_bytes() {
        let bad = decode([os(b"ok"), os(b"bad\xff\xfe\x1b[2Jend"), os(b"\xff")])
            .1
            .unwrap();
        assert_eq!(bad.position, 2);
        assert_eq!(bad.shown, "bad???[2Jend");
        let text = message("sweep", &bad);
        assert!(text.is_ascii() && !text.contains('\x1b'));
    }
}
