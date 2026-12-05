//! A stage name is a recovery hint, never proof that we own that file.

use crate::open_flags::{O_DIRECTORY, O_NOFOLLOW};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File, ReadDir};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

fn stage_name(name: &OsStr, operation: Option<&str>) -> bool {
    name.to_str()
        .and_then(|s| s.strip_prefix(".etude-stage-"))
        .and_then(|s| s.rsplit_once('-'))
        .is_some_and(|(op, n)| {
            operation.is_none_or(|id| id == op)
                && crate::journal::valid_journal_id(op)
                && !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit())
        })
}

pub(super) fn notice(path: &Path) -> String {
    let word = crate::quoted_path(path);
    format!(
        "Possible interrupted copy at {word}. After verifying the source is intact and the move has stopped, remove the confirmed stage using Bash. Run rm -- {word}"
    )
}

pub(super) fn find<'a>(
    directories: impl Iterator<Item = &'a Path>,
    operation: Option<&str>,
) -> Vec<PathBuf> {
    let mut visited = HashSet::new();
    let mut stages = Vec::new();
    for dir in directories.collect::<HashSet<_>>() {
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
        let Some(children) = open_entries(dir, &file, &mut visited) else {
            continue;
        };
        for child in children.flatten() {
            let name = child.file_name();
            if stage_name(&name, operation) && child.file_type().is_ok_and(|ty| ty.is_file()) {
                #[cfg(target_os = "macos")]
                if !super::stat_at(&file, &name).is_ok_and(|stat| {
                    stat.is_file()
                        && Some(stat.identity()) == super::file_identity(&dir.join(&name))
                }) {
                    continue;
                }
                stages.push(dir.join(name));
            }
        }
    }
    stages.sort();
    stages
}

pub(super) fn for_journal(j: &crate::journal::Journal) -> Vec<PathBuf> {
    find(
        j.entries
            .iter()
            .flat_map(|e| e.from.parent().into_iter().chain(e.to.parent()))
            .chain(j.created_directories.iter().map(|d| d.path.as_path())),
        Some(&j.id),
    )
}

// On Linux enumerate through the descriptor. On macOS confirm each candidate
// against the pinned directory before reporting the path.
// https://github.com/torvalds/linux/blob/v6.14/fs/proc/fd.c (proc_fd_link)
fn open_entries(_dir: &Path, file: &File, visited: &mut HashSet<(u64, u64)>) -> Option<ReadDir> {
    let md = file.metadata().ok()?;
    if !visited.insert((md.dev(), md.ino())) {
        return None;
    }
    #[cfg(target_os = "linux")]
    let entries = fs::read_dir(format!("/proc/self/fd/{}", file.as_raw_fd()));
    #[cfg(target_os = "macos")]
    let entries = fs::read_dir(_dir);
    entries.ok()
}
