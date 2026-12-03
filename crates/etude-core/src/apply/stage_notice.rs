//! A stage name is a recovery hint, never proof that we own that file.

use crate::open_flags::{O_DIRECTORY, O_NOFOLLOW};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File, ReadDir};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

fn stage_name(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|s| s.strip_prefix(".etude-stage-"))
        .and_then(|s| s.rsplit_once('-'))
        .is_some_and(|(op, n)| {
            crate::journal::valid_journal_id(op)
                && !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit())
        })
}

fn notice(path: &Path) -> String {
    let word = crate::quoted_path(path);
    format!(
        "Possible interrupted copy at {word}. After verifying the source is intact and the move has stopped, remove the confirmed stage using Bash. Run rm -- {word}"
    )
}

pub(super) fn report<'a>(root: &Path, items: impl Iterator<Item = &'a Path>, restoring: bool) {
    // A selected original can be outside the operation root. Inspect just
    // its immediate parent. Inside the root, an earlier run's stage might
    // be in a folder that the new plan does not use.
    let items: HashSet<_> = items.collect();
    let external: HashSet<_> = items
        .iter()
        .filter(|p| restoring && !p.starts_with(root))
        .filter_map(|p| p.parent())
        .collect();
    let mut visited = HashSet::new();
    for (dir, descend) in
        std::iter::once((root, true)).chain(external.into_iter().map(|p| (p, false)))
    {
        if crate::scan::refused_location(dir).is_some() {
            continue;
        }
        let Ok(file) = File::options()
            .read(true)
            .custom_flags(O_DIRECTORY | O_NOFOLLOW)
            .open(dir)
        else {
            continue;
        };
        let Some(entries) = open_entries(&file, &mut visited) else {
            continue;
        };
        let mut stack = vec![(file, dir.to_owned(), entries)];
        while let Some((parent, path, children)) = stack.last_mut() {
            let Some(child) = children.next() else {
                stack.pop();
                continue;
            };
            let Ok(child) = child else { continue };
            let Ok(ty) = child.file_type() else { continue };
            let name = child.file_name();
            if ty.is_file() && stage_name(&name) {
                let _ = writeln!(io::stderr().lock(), "{}", notice(&path.join(name)));
            } else if descend && ty.is_dir() {
                let child_path = path.join(&name);
                if items.contains(child_path.as_path())
                    || crate::scan::is_package(&name.to_string_lossy())
                    || crate::scan::refused_location(&child_path).is_some()
                {
                    continue;
                }
                let Ok(child) = super::linux::open_at(parent, &name, O_DIRECTORY | O_NOFOLLOW, 0)
                else {
                    continue;
                };
                if let Some(children) = open_entries(&child, &mut visited) {
                    stack.push((child, child_path, children));
                }
            }
        }
    }
}

// Enumerate through the open directory. A racing replacement of a directory
// with a symlink must not redirect discovery outside the operation tree.
// https://github.com/torvalds/linux/blob/v6.14/fs/proc/fd.c (proc_fd_link)
fn open_entries(file: &File, visited: &mut HashSet<(u64, u64)>) -> Option<ReadDir> {
    let md = file.metadata().ok()?;
    if !visited.insert((md.dev(), md.ino())) {
        return None;
    }
    fs::read_dir(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()
}
