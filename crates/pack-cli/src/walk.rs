//! The walk: what under SOURCE goes in the archive, in archive order.
//!
//! Nothing is followed. A symlink is counted and left out; a FIFO, socket or
//! device is noted so the run can refuse. `.git`, `.DS_Store` and AppleDouble
//! `._*` files are never packed. `--exclude` globs, then `.gitignore` rules,
//! decide the rest; an excluded or ignored folder is not entered, and a
//! folder those rules leave with nothing in it is not packed either.

use crate::ignore::{self, Rule};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
}

#[derive(Debug, Clone)]
pub struct Item {
    /// Relative to SOURCE, `/`-separated, valid UTF-8.
    pub path: String,
    pub absolute: PathBuf,
    pub kind: Kind,
    pub size: u64,
    pub executable: bool,
    pub device: u64,
    pub inode: u64,
}

#[derive(Debug, Default)]
pub struct Walk {
    /// Sorted by path bytes; a folder comes before what is inside it.
    pub items: Vec<Item>,
    pub skipped_ignored: usize,
    pub skipped_excluded: usize,
    pub skipped_symlinks: usize,
    pub skipped_junk: usize,
    /// Folders left out because .gitignore or --exclude took everything in them.
    pub pruned_empty: usize,
    /// Relative paths of FIFOs, sockets and devices.
    pub special: Vec<String>,
    /// Paths whose name is not valid UTF-8, shown with `?` for bad bytes.
    pub not_text: Vec<String>,
}

impl Walk {
    pub fn files(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|item| item.kind == Kind::File)
    }
}

pub struct Options {
    pub gitignore: bool,
    pub excludes: Vec<Rule>,
}

#[derive(Debug)]
pub struct WalkError {
    pub path: PathBuf,
    pub error: std::io::Error,
}

/// Walk `root`, a folder that is not a symlink.
pub fn walk(root: &Path, options: &Options) -> Result<Walk, WalkError> {
    let mut out = Walk::default();
    let mut rules = Vec::new();
    visit(root, "", options, &mut rules, &mut out)?;
    out.items
        .sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    Ok(out)
}

fn is_junk(name: &str) -> bool {
    name == ".DS_Store" || name.starts_with("._")
}

fn visit(
    folder: &Path,
    prefix: &str,
    options: &Options,
    rules: &mut Vec<Rule>,
    out: &mut Walk,
) -> Result<(), WalkError> {
    let fail = |path: &Path| {
        let path = path.to_path_buf();
        move |error| WalkError { path, error }
    };
    let depth = rules.len();
    if options.gitignore {
        let file = folder.join(".gitignore");
        if let Ok(meta) = std::fs::symlink_metadata(&file)
            && meta.file_type().is_file()
        {
            let bytes = etude_core::scan::observe_read("gitignore_bytes", std::fs::read(&file))
                .map_err(fail(&file))?;
            let base = prefix.trim_end_matches('/');
            rules.extend(ignore::parse_file(&String::from_utf8_lossy(&bytes), base));
        }
    }
    let entries =
        etude_core::scan::observe_read("selected_tree_metadata", std::fs::read_dir(folder))
            .map_err(fail(folder))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(fail(folder))?;
        names.push(entry.file_name());
    }
    names.sort();
    for name in names {
        let absolute = folder.join(&name);
        let Some(text) = name.to_str() else {
            out.not_text.push(format!(
                "{prefix}{}",
                etude_cli_support::shown_text(&name.to_string_lossy())
            ));
            continue;
        };
        if text == ".git" {
            continue;
        }
        let meta = etude_core::scan::observe_read(
            "selected_tree_metadata",
            std::fs::symlink_metadata(&absolute),
        )
        .map_err(fail(&absolute))?;
        let kind = meta.file_type();
        if is_junk(text) && !kind.is_dir() {
            out.skipped_junk += 1;
            continue;
        }
        let path = format!("{prefix}{text}");
        let is_dir = kind.is_dir();
        if ignore::any_match(&options.excludes, &path, is_dir) {
            out.skipped_excluded += 1;
            continue;
        }
        if ignore::ignored(rules, &path, is_dir) {
            out.skipped_ignored += 1;
            continue;
        }
        if kind.is_symlink() {
            out.skipped_symlinks += 1;
            continue;
        }
        let item = |kind| Item {
            path: path.clone(),
            absolute: absolute.clone(),
            kind,
            size: if kind == Kind::File { meta.len() } else { 0 },
            executable: meta.mode() & 0o111 != 0,
            device: meta.dev(),
            inode: meta.ino(),
        };
        if kind.is_dir() {
            out.items.push(item(Kind::Directory));
            let (inside, left_out) = (out.items.len(), out.skipped_ignored + out.skipped_excluded);
            visit(&absolute, &format!("{path}/"), options, rules, out)?;
            // Nothing of this folder is packed, and a rule took something out
            // of it: it is empty only because of what was left out, so it is
            // left out as well. A folder that is empty in SOURCE stays.
            if out.items.len() == inside && out.skipped_ignored + out.skipped_excluded > left_out {
                out.items.pop();
                out.pruned_empty += 1;
            }
        } else if kind.is_file() {
            out.items.push(item(Kind::File));
        } else {
            // A FIFO, a socket, a block or character device: nothing a tar
            // of plain files and folders can hold, so the run refuses.
            debug_assert!(
                kind.is_fifo()
                    || kind.is_socket()
                    || kind.is_block_device()
                    || kind.is_char_device()
            );
            out.special.push(path);
        }
    }
    rules.truncate(depth);
    Ok(())
}
