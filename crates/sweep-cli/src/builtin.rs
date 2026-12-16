//! The built-in proposer: a local, deterministic answer to `--intent`.
//!
//! It is a proposer like any `--proposer EXECUTABLE`, and it is held to the
//! same rules. It is handed the plan's eligible items and nothing else, so a
//! personal record, a project file, a package, a download in progress, a
//! recent file, a symlink or a hidden item is never in front of it. What it
//! returns is an ordinary proposal, and the caller passes that through
//! `etude_core::proposal::propose`, which checks every decision against the
//! plan, exactly as it checks a stranger's.
//!
//! What it looks at, all on this machine:
//!
//! - the words of each eligible file's name;
//! - at most the first [`CONTENT_BYTES`] of an eligible file whose extension
//!   is in [`TEXT_EXTENSIONS`] and whose bytes hold no NUL;
//! - the words of the caller's `--intent`;
//! - the names of the folders already in the plan root;
//! - the saved preferences in `sweep-preferences.toml`.
//!
//! What decides where a file goes is plain counting: how many of a folder's
//! keywords the file's name holds, and how often its opening text does. No
//! model, no weights, no training, no network, and no state kept between
//! runs: the same inputs give the same proposal.
//!
//! **A folder name never comes from a file's contents.** Every destination is
//! a folder the intent named, a folder that already exists, or a folder a
//! saved preference names. Contents only decide which of those a file
//! matches, so no word read from a file is ever printed or saved.

use etude_core::json as j;
use etude_core::plan::MemoryRule;
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The name `--proposer` takes to ask for this proposer.
pub const NAME: &str = "builtin";
/// The name `--proposer` takes to run no proposer, whatever `--intent` says.
pub const NONE: &str = "none";

/// The most bytes read from the start of any one file.
pub const CONTENT_BYTES: usize = 4096;

/// A proposal holds at most this many decisions; past it, nothing is proposed.
const MAX_DECISIONS: usize = etude_core::proposal::MAX_DECISIONS;

/// Extensions whose opening bytes may be read: plain text, Markdown, code,
/// JSON, CSV and logs. Everything else is judged by its name alone.
pub const TEXT_EXTENSIONS: &[&str] = &[
    "txt", "text", "md", "markdown", "rst", "org", "log", "csv", "tsv", "json", "jsonl", "ndjson",
    "yaml", "yml", "toml", "ini", "cfg", "conf", "xml", "html", "htm", "css", "tex", "rs", "py",
    "js", "mjs", "ts", "tsx", "jsx", "go", "c", "h", "cc", "cpp", "hpp", "java", "kt", "swift",
    "rb", "php", "pl", "lua", "r", "sql", "sh", "bash", "zsh", "fish", "ps1",
];

/// Words that say what to do, not what a file is about.
const STOPWORDS: &[&str] = &[
    "a",
    "all",
    "also",
    "an",
    "and",
    "any",
    "are",
    "away",
    "by",
    "clean",
    "cleanup",
    "content",
    "contents",
    "directory",
    "dir",
    "each",
    "every",
    "everything",
    "file",
    "files",
    "folder",
    "folders",
    "for",
    "from",
    "go",
    "goes",
    "group",
    "here",
    "in",
    "inside",
    "into",
    "is",
    "it",
    "its",
    "keep",
    "kind",
    "make",
    "me",
    "move",
    "my",
    "new",
    "of",
    "old",
    "on",
    "one",
    "or",
    "organise",
    "organize",
    "other",
    "our",
    "out",
    "please",
    "put",
    "related",
    "should",
    "some",
    "sort",
    "stuff",
    "that",
    "the",
    "their",
    "them",
    "then",
    "these",
    "thing",
    "things",
    "this",
    "those",
    "tidy",
    "to",
    "together",
    "topic",
    "type",
    "under",
    "up",
    "want",
    "with",
];

/// One eligible file, as the plan lists it.
#[derive(Debug, Clone)]
pub struct Item {
    pub id: String,
    pub name: String,
    /// The folder the plan already proposes for it, if any.
    pub group: Option<String>,
    /// Where it is, when the caller knows. Without it only the name is judged.
    pub path: Option<PathBuf>,
}

/// Everything the proposer is given.
pub struct Request<'a> {
    pub digest: &'a str,
    pub intent: Option<&'a str>,
    pub existing_folders: &'a [String],
    pub items: &'a [Item],
    pub rules: &'a [MemoryRule],
    /// The plan root, when known: lets a decision be left out when its
    /// destination name is already taken there.
    pub root: Option<&'a Path>,
}

/// What it proposes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The proposal, as `sweep propose` reads it.
    pub proposal: String,
    /// Files it places somewhere other than where the plan had them.
    pub changed: usize,
    /// Files whose opening bytes were read.
    pub content_files_read: usize,
    /// Why it proposes nothing different, when `changed` is 0.
    pub note: Option<&'static str>,
    /// Files the caller's intent chose a folder for, moved or not. Zero with
    /// an intent means the intent selected nothing here.
    pub intent_matched: usize,
    /// The parts of the intent, as written, that chose no file here: a clause
    /// that matches nothing, or one whose folder is not one plain name.
    pub unused_intent: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Intent,
    Preference,
    Folder,
}

#[derive(Debug, Clone)]
struct Topic {
    folder: String,
    /// Stemmed single words.
    words: Vec<String>,
    /// Lowercase text matched as a substring: a quoted phrase, or a saved
    /// preference's `name_contains`.
    phrases: Vec<String>,
    source: Source,
    /// The caller named a folder for these words, so a word that is a file's
    /// extension (`pdfs into Papers`) selects the files of that kind. A bare
    /// word does not: `tidy pdfs` must not make a folder for every PDF.
    by_kind: bool,
    /// For an intent's topic, which clause of the intent asked for it.
    clause: Option<usize>,
}

fn stem(word: &str) -> String {
    let lower = word.to_lowercase();
    if lower.chars().count() > 3 && lower.ends_with('s') && !lower.ends_with("ss") {
        lower[..lower.len() - 1].to_owned()
    } else {
        lower
    }
}

/// The words of `text`: runs of letters and digits, split again where a
/// lowercase letter meets an uppercase one (`taxReturn`), stemmed.
fn words(text: &str) -> Vec<String> {
    raw_words(text).iter().map(|word| stem(word)).collect()
}

/// [`words`] before stemming, as written.
fn raw_words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for c in text.chars() {
        if c.is_alphanumeric() {
            if c.is_uppercase() && previous_lower && !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            previous_lower = c.is_lowercase();
            current.push(c);
        } else {
            previous_lower = false;
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn keyword(word: &str) -> bool {
    word.chars().count() >= 3 && !STOPWORDS.contains(&word)
}

/// One plain visible folder name, as `proposal::propose` will require.
fn plain_folder(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 255
        && !name.starts_with('.')
        && !name
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control())
        && name.trim() == name
}

/// The existing folder `name` means. The folder with exactly that name wins:
/// where `papers` and `Papers` are both there, each is found by its own name.
/// Otherwise names are compared without case and by stem, so `reports` finds
/// `Reports` and `invoice` finds `Invoices`.
fn existing<'a>(name: &str, folders: &'a [String]) -> Option<&'a String> {
    folders
        .iter()
        .find(|folder| folder.as_str() == name)
        .or_else(|| {
            folders
                .iter()
                .find(|folder| folder.eq_ignore_ascii_case(name))
        })
        .or_else(|| {
            let wanted = stem(name);
            folders.iter().find(|folder| stem(folder) == wanted)
        })
}

fn title(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(String),
    Quoted(String),
    Break,
}

fn intent_tokens(intent: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut chars = intent.chars().peekable();
    let flush = |current: &mut String, tokens: &mut Vec<Token>| {
        if current.is_empty() {
            return;
        }
        let word = std::mem::take(current);
        // A sentence end, but not the dot inside `v1.2` or `notes.txt`.
        let (word, ended) = match word.strip_suffix('.') {
            Some(rest) if !rest.is_empty() => (rest.to_owned(), true),
            _ => (word, false),
        };
        if matches!(word.to_lowercase().as_str(), "and" | "then") {
            tokens.push(Token::Break);
        } else {
            tokens.push(Token::Word(word));
        }
        if ended {
            tokens.push(Token::Break);
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '"' | '\u{201c}' | '\u{201d}' => {
                flush(&mut current, &mut tokens);
                let mut quoted = String::new();
                for q in chars.by_ref() {
                    if matches!(q, '"' | '\u{201c}' | '\u{201d}') {
                        break;
                    }
                    quoted.push(q);
                }
                if !quoted.trim().is_empty() {
                    tokens.push(Token::Quoted(quoted.trim().to_owned()));
                }
            }
            ',' | ';' | ':' | '\n' => {
                flush(&mut current, &mut tokens);
                tokens.push(Token::Break);
            }
            c if c.is_whitespace() => flush(&mut current, &mut tokens),
            c => current.push(c),
        }
    }
    flush(&mut current, &mut tokens);
    tokens
}

/// The folders an intent asks for, in the order it names them.
///
/// A clause shaped `WORDS into FOLDER` (also `to`, `in`, `under`, `inside`)
/// sends files matching WORDS to FOLDER. A clause with no such word makes each
/// of its keywords a folder of its own: the existing folder of that name, or
/// a new one. A clause that names a folder and no keyword asks for nothing.
fn intent_topics(intent: &str, folders: &[String]) -> Vec<Topic> {
    intent_clauses(intent, folders).0
}

/// The intent's topics, and the text of each clause as written, by index.
/// Every part of an intent, as written, for a report that none was used.
pub fn intent_parts(intent: &str) -> Vec<String> {
    intent_clauses(intent, &[]).1
}

fn intent_clauses(intent: &str, folders: &[String]) -> (Vec<Topic>, Vec<String>) {
    let tokens = intent_tokens(intent);
    let mut topics: Vec<Topic> = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    for clause in tokens.split(|token| *token == Token::Break) {
        if clause.is_empty() {
            continue;
        }
        let index = texts.len();
        texts.push(
            clause
                .iter()
                .filter_map(|token| match token {
                    Token::Word(word) => Some(word.clone()),
                    Token::Quoted(text) => Some(format!("\"{text}\"")),
                    Token::Break => None,
                })
                .collect::<Vec<_>>()
                .join(" "),
        );
        let lower = |token: &Token| match token {
            Token::Word(word) => word.to_lowercase(),
            _ => String::new(),
        };
        let strong = clause
            .iter()
            .rposition(|token| matches!(lower(token).as_str(), "into" | "under" | "inside"));
        let weak = clause
            .iter()
            .rposition(|token| matches!(lower(token).as_str(), "to" | "in"));
        let split = strong
            .or(weak)
            .filter(|at| *at > 0 && *at + 1 < clause.len());
        let (selectors, destination) = match split {
            Some(at) => (&clause[..at], Some(&clause[at + 1..])),
            None => (clause, None),
        };
        let mut words_found: Vec<String> = Vec::new();
        // Each keyword as the caller wrote it, to name a folder after.
        let mut written: Vec<String> = Vec::new();
        let mut phrases: Vec<String> = Vec::new();
        for token in selectors {
            match token {
                Token::Word(word) => {
                    for raw in raw_words(word) {
                        let word = stem(&raw);
                        if keyword(&word)
                            && keyword(&raw.to_lowercase())
                            && !words_found.contains(&word)
                        {
                            words_found.push(word);
                            written.push(raw.to_lowercase());
                        }
                    }
                }
                Token::Quoted(text) => {
                    let text = text.to_lowercase();
                    if text.chars().count() >= 3 && !phrases.contains(&text) {
                        phrases.push(text);
                    }
                }
                Token::Break => {}
            }
        }
        match destination {
            Some(destination) => {
                let mut parts: Vec<&str> = destination
                    .iter()
                    .filter_map(|token| match token {
                        Token::Word(word) | Token::Quoted(word) => Some(word.as_str()),
                        Token::Break => None,
                    })
                    .collect();
                while parts.first().is_some_and(|word| {
                    matches!(
                        word.to_lowercase().as_str(),
                        "the" | "a" | "an" | "my" | "our" | "folder"
                    )
                }) {
                    parts.remove(0);
                }
                while parts.last().is_some_and(|word| {
                    matches!(word.to_lowercase().as_str(), "folder" | "directory" | "dir")
                }) {
                    parts.pop();
                }
                let named = parts.join(" ");
                let folder = existing(&named, folders).cloned().unwrap_or(named);
                if !plain_folder(&folder) || (words_found.is_empty() && phrases.is_empty()) {
                    continue;
                }
                topics.push(Topic {
                    folder,
                    words: words_found,
                    phrases,
                    source: Source::Intent,
                    by_kind: true,
                    clause: Some(index),
                });
            }
            None => {
                for (word, raw) in words_found.into_iter().zip(written) {
                    let folder = existing(&raw, folders)
                        .cloned()
                        .unwrap_or_else(|| title(&raw));
                    if plain_folder(&folder) {
                        topics.push(Topic {
                            folder,
                            words: vec![word],
                            phrases: Vec::new(),
                            source: Source::Intent,
                            by_kind: false,
                            clause: Some(index),
                        });
                    }
                }
                for phrase in phrases {
                    let folder = existing(&phrase, folders)
                        .cloned()
                        .unwrap_or_else(|| title(&phrase));
                    if plain_folder(&folder) {
                        topics.push(Topic {
                            folder,
                            words: Vec::new(),
                            phrases: vec![phrase],
                            source: Source::Intent,
                            by_kind: false,
                            clause: Some(index),
                        });
                    }
                }
            }
        }
    }
    (topics, texts)
}

fn topics(request: &Request) -> Vec<Topic> {
    let mut out = request
        .intent
        .map(|intent| intent_topics(intent, request.existing_folders))
        .unwrap_or_default();
    // A saved rule already places files by name when the plan is made. Here
    // its text is looked for in a file's opening lines as well.
    for rule in request.rules {
        if let (Some(folder), Some(text)) = (&rule.folder, &rule.name_contains)
            && plain_folder(folder)
            && text.chars().count() >= 3
        {
            out.push(Topic {
                folder: folder.clone(),
                words: Vec::new(),
                phrases: vec![text.to_lowercase()],
                source: Source::Preference,
                by_kind: false,
                clause: None,
            });
        }
    }
    let mut folders: Vec<&String> = request.existing_folders.iter().collect();
    folders.sort();
    for folder in folders {
        let found: Vec<String> = words(folder)
            .into_iter()
            .filter(|word| keyword(word))
            .collect();
        if !found.is_empty() && plain_folder(folder) {
            out.push(Topic {
                folder: folder.clone(),
                words: found,
                phrases: Vec::new(),
                source: Source::Folder,
                by_kind: false,
                clause: None,
            });
        }
    }
    out
}

fn extension(name: &str) -> Option<String> {
    let at = name.rfind('.')?;
    (at > 0 && at + 1 < name.len()).then(|| name[at + 1..].to_lowercase())
}

fn stem_of_name(name: &str) -> &str {
    match name.rfind('.') {
        Some(at) if at > 0 && at + 1 < name.len() => &name[..at],
        _ => name,
    }
}

/// The opening text of a file whose extension allows it, lowercased. `None`
/// when it is not read: another kind of file, not a regular file, unreadable,
/// or holding a NUL, which text does not.
fn opening_text(path: &Path, name: &str) -> Option<String> {
    use etude_core::open_flags::O_NOFOLLOW;
    use std::os::unix::fs::OpenOptionsExt;
    let ext = extension(name)?;
    if !TEXT_EXTENSIONS.contains(&ext.as_str()) {
        return None;
    }
    if !std::fs::symlink_metadata(path).ok()?.file_type().is_file() {
        return None;
    }
    let read = etude_core::scan::observe_read(
        "proposer_text_prefixes",
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW)
            .open(path)
            .and_then(|file| {
                let mut bytes = Vec::with_capacity(CONTENT_BYTES);
                file.take(CONTENT_BYTES as u64).read_to_end(&mut bytes)?;
                Ok(bytes)
            }),
    )
    .ok()?;
    if read.contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(&read).to_lowercase())
}

struct Signals {
    name_lower: String,
    name_words: HashSet<String>,
    content_lower: Option<String>,
    content_words: BTreeMap<String, usize>,
    /// The extension, lowercased, and as [`stem`] leaves it: an intent that
    /// says `pdfs` or `.pdf` means the files of that kind.
    kind: Option<String>,
}

fn signals(item: &Item) -> Signals {
    let content_lower = item
        .path
        .as_deref()
        .and_then(|path| opening_text(path, &item.name));
    let mut content_words = BTreeMap::new();
    if let Some(text) = &content_lower {
        for word in words(text) {
            *content_words.entry(word).or_insert(0) += 1;
        }
    }
    Signals {
        name_lower: stem_of_name(&item.name).to_lowercase(),
        name_words: words(stem_of_name(&item.name)).into_iter().collect(),
        content_lower,
        content_words,
        kind: extension(&item.name).map(|kind| stem(&kind)),
    }
}

/// Three for each keyword in the name, and one for each time a keyword is in
/// the opening text, up to five. Where the caller named the folder, a keyword that
/// is the file's extension counts as in the name.
fn score(topic: &Topic, signals: &Signals) -> usize {
    let mut in_name = 0usize;
    let mut in_text = 0usize;
    for word in &topic.words {
        if signals.name_words.contains(word)
            || (topic.by_kind && signals.kind.as_ref() == Some(word))
        {
            in_name += 1;
        }
        in_text += signals.content_words.get(word).copied().unwrap_or(0);
    }
    for phrase in &topic.phrases {
        if signals.name_lower.contains(phrase.as_str()) {
            in_name += 1;
        }
        if let Some(text) = &signals.content_lower {
            in_text += text.matches(phrase.as_str()).count();
        }
    }
    3 * in_name + in_text.min(5)
}

/// The folder `item` belongs in by the topics, or `None` to leave it where
/// the plan had it. The highest score wins; an equal score goes to the topic
/// named first.
fn choose<'a>(item: &Item, signals: &Signals, topics: &'a [Topic]) -> Option<&'a Topic> {
    let mut best: Option<(&Topic, usize)> = None;
    for topic in topics {
        let needed = match topic.source {
            Source::Intent | Source::Preference => 2,
            // A folder that merely exists was not asked for: it takes only a
            // file the plan had no place for, and on a stronger match.
            Source::Folder if item.group.is_none() => 3,
            Source::Folder => continue,
        };
        let score = score(topic, signals);
        if score >= needed && best.is_none_or(|(_, top)| score > top) {
            best = Some((topic, score));
        }
    }
    best.map(|(topic, _)| topic)
}

fn empty(request: &Request, note: &'static str, content_files_read: usize) -> Answer {
    Answer {
        proposal: proposal_json(request.digest, &[]),
        changed: 0,
        content_files_read,
        note: Some(note),
        intent_matched: 0,
        unused_intent: Vec::new(),
    }
}

fn proposal_json(digest: &str, decisions: &[String]) -> String {
    j::obj(&[
        ("schema_version", j::num(1)),
        ("plan_digest", j::str(digest)),
        ("rest", j::str("leave")),
        ("decisions", j::arr(decisions.iter().cloned())),
    ])
}

/// Propose a folder for every eligible item it can place.
///
/// A proposal replaces the plan's groups, so an item that matches no topic is
/// proposed for the folder the plan already had for it: only what the topics
/// decide differently changes. When nothing would change, [`Answer::changed`]
/// is 0 and the caller keeps its own plan.
pub fn propose(request: &Request) -> Answer {
    if request.items.len() > MAX_DECISIONS {
        return empty(
            request,
            "the plan holds more items than one proposal can",
            0,
        );
    }
    let mut topics = topics(request);
    // The intent's folder is the one already there when the volume opens it
    // under the name the caller wrote.
    if let Some(root) = request.root {
        for topic in &mut topics {
            if let Some(spelled) = etude_core::plan::folder_spelled_on_disk(root, &topic.folder) {
                topic.folder = spelled;
            }
        }
    }
    let mut content_files_read = 0usize;
    let mut decisions = Vec::new();
    let mut changed = 0usize;
    let mut taken: HashSet<(String, String)> = HashSet::new();
    let mut intent_matched = 0usize;
    let clause_texts = request
        .intent
        .map(|intent| intent_clauses(intent, request.existing_folders).1)
        .unwrap_or_default();
    let mut clause_used = vec![false; clause_texts.len()];
    for item in request.items {
        let chosen = if topics.is_empty() {
            None
        } else {
            let signals = signals(item);
            if signals.content_lower.is_some() {
                content_files_read += 1;
            }
            choose(item, &signals, &topics)
        };
        if chosen.is_some_and(|topic| topic.source == Source::Intent) {
            intent_matched += 1;
        }
        if let Some(index) = chosen.and_then(|topic| topic.clause)
            && let Some(used) = clause_used.get_mut(index)
        {
            *used = true;
        }
        let folder = match (chosen, &item.group) {
            (Some(topic), _) => &topic.folder,
            (None, Some(group)) => group,
            (None, None) => continue,
        };
        if !plain_folder(folder) {
            continue;
        }
        // A folder name that something other than a folder holds cannot take
        // the file. It stays, and the plan reports the name as blocked; the
        // rest of the proposal is not refused for it. A folder the caller's
        // intent named is still proposed, so the check refuses it aloud.
        let asked_for = chosen.is_some_and(|topic| topic.source == Source::Intent);
        if !asked_for
            && request.root.is_some_and(|root| {
                std::fs::symlink_metadata(root.join(folder)).is_ok_and(|held| {
                    // A group folder that is a project or a package is one
                    // item to the check; its files stay rather than refuse
                    // an intent about other files.
                    !held.is_dir() || etude_core::scan::is_whole_unit(&root.join(folder))
                })
            })
        {
            // Leaving it differs from the plan, which would move it there:
            // the proposal must stand in for the plan, or that move comes back.
            if item.group.is_some() {
                changed += 1;
            }
            continue;
        }
        // A file keeps its name, so a name already there, or already given to
        // another file in this proposal, is left where it is. A file the
        // caller's intent chose is still proposed: the check then refuses it
        // by name, and no plan without it reads as the plan that was asked for.
        let name_taken = request.root.is_some_and(|root| {
            std::fs::symlink_metadata(root.join(folder).join(&item.name)).is_ok()
        }) || !taken.insert((folder.to_lowercase(), item.name.to_lowercase()));
        if name_taken && !asked_for {
            if item.group.is_some() {
                changed += 1;
            }
            continue;
        }
        if item.group.as_deref() != Some(folder.as_str()) {
            changed += 1;
        }
        let there = request
            .existing_folders
            .iter()
            .any(|existing| existing == folder);
        decisions.push(j::obj(&[
            ("item", j::str(&item.id)),
            ("folder", j::str(folder)),
            (
                "mode",
                j::str(if there {
                    "require_existing"
                } else {
                    "allow_create"
                }),
            ),
        ]));
    }
    let unused_intent: Vec<String> = clause_texts
        .into_iter()
        .zip(clause_used)
        .filter(|(_, used)| !used)
        .map(|(text, _)| text)
        .collect();
    // The intent chose files and every one already has that place in the
    // plan. The decisions still go out, so the check can refuse one whose
    // name is taken there.
    if changed == 0 && intent_matched > 0 {
        return Answer {
            proposal: proposal_json(request.digest, &decisions),
            changed: 0,
            content_files_read,
            note: Some("the intent asks for what sweep's own plan already does"),
            intent_matched,
            unused_intent,
        };
    }
    if changed == 0 {
        return Answer {
            intent_matched,
            unused_intent,
            ..empty(
                request,
                if topics.is_empty() {
                    "the intent names no keyword and no folder here matches a file"
                } else {
                    "no eligible file matches the intent, a saved preference or an existing folder"
                },
                content_files_read,
            )
        };
    }
    Answer {
        proposal: proposal_json(request.digest, &decisions),
        changed,
        content_files_read,
        note: None,
        intent_matched,
        unused_intent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: usize, name: &str, group: Option<&str>) -> Item {
        Item {
            id: format!("i-{id:06}"),
            name: name.to_owned(),
            group: group.map(str::to_owned),
            path: None,
        }
    }

    fn ask(intent: Option<&str>, folders: &[&str], items: &[Item], rules: &[MemoryRule]) -> Answer {
        let folders: Vec<String> = folders.iter().map(|f| (*f).to_owned()).collect();
        propose(&Request {
            digest: "d",
            intent,
            existing_folders: &folders,
            items,
            rules,
            root: None,
        })
    }

    fn placed(answer: &Answer) -> Vec<(String, String, String)> {
        // The proposal is this module's own output; read it back by shape.
        let mut out = Vec::new();
        for part in answer.proposal.split("{\"item\":").skip(1) {
            let field = |key: &str| {
                let start = part.find(key).unwrap() + key.len();
                part[start..].split('"').next().unwrap().to_owned()
            };
            let id = part.trim_start_matches('"').split('"').next().unwrap();
            out.push((id.to_owned(), field("\"folder\":\""), field("\"mode\":\"")));
        }
        out
    }

    #[test]
    fn a_clause_with_into_sends_its_keywords_to_the_named_folder() {
        let items = [
            item(0, "meeting-notes-jan.md", None),
            item(1, "holiday.png", Some("Images")),
            item(2, "Q3 Meeting agenda.txt", Some("Text")),
        ];
        let answer = ask(
            Some("put the meeting notes into Work"),
            &["Images"],
            &items,
            &[],
        );
        assert_eq!(answer.changed, 2);
        assert_eq!(
            placed(&answer),
            vec![
                ("i-000000".into(), "Work".into(), "allow_create".into()),
                (
                    "i-000001".into(),
                    "Images".into(),
                    "require_existing".into()
                ),
                ("i-000002".into(), "Work".into(), "allow_create".into()),
            ]
        );
    }

    #[test]
    fn a_bare_keyword_is_its_own_folder_and_an_existing_folder_is_reused() {
        let items = [
            item(0, "invoice-acme.txt", None),
            item(1, "recipes-soup.txt", None),
            item(2, "unrelated.txt", None),
        ];
        let answer = ask(Some("invoices, recipes"), &["Invoices"], &items, &[]);
        assert_eq!(
            placed(&answer),
            vec![
                (
                    "i-000000".into(),
                    "Invoices".into(),
                    "require_existing".into()
                ),
                ("i-000001".into(), "Recipes".into(), "allow_create".into()),
            ]
        );
    }

    #[test]
    fn instructions_alone_propose_nothing() {
        let items = [item(0, "tidy.txt", Some("Text")), item(1, "a.png", None)];
        for intent in [
            "tidy this up please",
            "move everything into Archive",
            "organize my files",
        ] {
            let answer = ask(Some(intent), &[], &items, &[]);
            assert_eq!(answer.changed, 0, "{intent}");
            assert!(placed(&answer).is_empty(), "{intent}");
            assert!(answer.note.is_some());
        }
    }

    #[test]
    fn an_extension_is_not_a_keyword_match() {
        // "pdfs" must not sweep every .pdf into a folder called Pdf.
        let items = [item(0, "report.pdf", Some("PDFs"))];
        let answer = ask(Some("tidy pdfs"), &[], &items, &[]);
        assert_eq!(answer.changed, 0);
    }

    #[test]
    fn an_existing_folder_takes_only_files_the_plan_had_no_place_for() {
        let items = [
            item(0, "taxes-2019.txt", None),
            item(1, "taxes-2020.txt", Some("Text")),
        ];
        let answer = ask(None, &["Taxes"], &items, &[]);
        assert_eq!(answer.changed, 1);
        assert_eq!(
            placed(&answer),
            vec![
                ("i-000000".into(), "Taxes".into(), "require_existing".into()),
                ("i-000001".into(), "Text".into(), "allow_create".into()),
            ]
        );
    }

    #[test]
    fn a_name_the_intent_chose_twice_is_proposed_twice_for_the_check_to_judge() {
        // Two names that differ by case are two files where case is kept.
        // The intent chose both, so both are proposed and the check, which
        // knows the volume, decides. Dropping one here would hide it.
        let items = [
            item(0, "notes.txt", None),
            item(1, "Notes.TXT", None),
            item(2, "notes-two.txt", None),
        ];
        let answer = ask(Some("notes into Kept"), &[], &items, &[]);
        let ids: Vec<String> = placed(&answer).into_iter().map(|row| row.0).collect();
        assert_eq!(ids, ["i-000000", "i-000001", "i-000002"]);
    }

    #[test]
    fn a_folder_name_that_is_not_plain_is_never_proposed() {
        let items = [item(0, "notes.txt", None)];
        for intent in ["notes into ../up", "notes into .hidden", "notes into a/b"] {
            assert_eq!(ask(Some(intent), &[], &items, &[]).changed, 0, "{intent}");
        }
    }

    #[test]
    fn it_reads_at_most_the_opening_bytes_of_text_files_only() {
        let dir = std::env::temp_dir().join(format!("sweep-builtin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        // The keyword twice in the opening text.
        let near = write("a.md", b"# Kestrel\nnotes on the kestrel project\n");
        // The keyword only past the first 4 KiB.
        let mut late = vec![b'x'; CONTENT_BYTES];
        late.extend_from_slice(b" kestrel kestrel kestrel");
        let far = write("b.md", &late);
        // The keyword in a file whose extension is not text.
        let binary = write("c.pdf", b"kestrel kestrel kestrel");
        // Text by extension, but holding a NUL.
        let nul = write("d.txt", b"kestrel kestrel\0kestrel");
        let link = dir.join("e.md");
        std::os::unix::fs::symlink(&near, &link).unwrap();
        let with = |id: usize, name: &str, path: &Path| Item {
            path: Some(path.to_path_buf()),
            ..item(id, name, None)
        };
        let items = [
            with(0, "a.md", &near),
            with(1, "b.md", &far),
            with(2, "c.pdf", &binary),
            with(3, "d.txt", &nul),
            with(4, "e.md", &link),
        ];
        let answer = propose(&Request {
            digest: "d",
            intent: Some("kestrel into Birds"),
            existing_folders: &[],
            items: &items,
            rules: &[],
            root: Some(&dir),
        });
        assert_eq!(
            placed(&answer),
            vec![("i-000000".into(), "Birds".into(), "allow_create".into())]
        );
        // a.md and b.md were opened; the PDF, the NUL file and the link were not used.
        assert_eq!(answer.content_files_read, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_saved_preference_is_matched_in_the_opening_text_too() {
        let dir = std::env::temp_dir().join(format!("sweep-builtin-pref-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("letter.txt");
        std::fs::write(&path, b"Dear Acme Corp,\nabout the acme corp order\n").unwrap();
        let items = [Item {
            path: Some(path),
            ..item(0, "letter.txt", Some("Text"))
        }];
        let rules = [MemoryRule {
            extension: None,
            name_contains: Some("acme corp".into()),
            folder: Some("Clients".into()),
        }];
        let folders = ["Clients".to_owned()];
        let answer = propose(&Request {
            digest: "d",
            intent: None,
            existing_folders: &folders,
            items: &items,
            rules: &rules,
            root: Some(&dir),
        });
        assert_eq!(
            placed(&answer),
            vec![(
                "i-000000".into(),
                "Clients".into(),
                "require_existing".into()
            )]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_same_request_gives_the_same_proposal() {
        let items: Vec<Item> = (0..40)
            .map(|n| {
                item(
                    n,
                    &format!("{}-{n}.txt", ["alpha", "beta", "gamma"][n % 3]),
                    None,
                )
            })
            .collect();
        let first = ask(Some("alpha, beta into Second"), &["Gamma"], &items, &[]);
        for _ in 0..5 {
            assert_eq!(
                ask(Some("alpha, beta into Second"), &["Gamma"], &items, &[]),
                first
            );
        }
        assert_eq!(first.changed, 40);
    }

    #[test]
    fn too_many_items_propose_nothing() {
        let items: Vec<Item> = (0..MAX_DECISIONS + 1)
            .map(|n| item(n, &format!("alpha-{n}.txt"), None))
            .collect();
        let answer = ask(Some("alpha"), &[], &items, &[]);
        assert_eq!(answer.changed, 0);
        assert!(placed(&answer).is_empty());
    }
}
