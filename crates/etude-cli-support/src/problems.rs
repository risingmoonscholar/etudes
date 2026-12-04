//! Plan, scan and journal failures in a person's words, shared by `sweep` and
//! `stash` so one condition gets one answer. Each says what failed and the next
//! step, and picks the code that fits the real cause.

use std::path::Path;
use std::process::ExitCode;

use etude_core::journal::JournalError;
use etude_core::plan::PlanFault;
use etude_core::scan::{self, RefusedLocation, ScanError};

use crate::reason::{Code, Reason};
use crate::{plain_io_error, quoted_path, shown, shown_text};

/// A failed request: what to print, the code, and the exit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub text: String,
    pub code: Code,
    pub exit: u8,
}

impl Problem {
    pub fn refused(text: String, code: Code) -> Self {
        Self {
            text,
            code,
            exit: 2,
        }
    }

    pub fn failed(text: String, code: Code) -> Self {
        Self {
            text,
            code,
            exit: 3,
        }
    }

    /// Print it, set the reason, and return the exit.
    pub fn report(self) -> ExitCode {
        eprintln!("{}", self.text);
        crate::envelope::reason(Reason::of(self.code));
        ExitCode::from(self.exit)
    }
}

/// The disk has no room left.
pub fn disk_full(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::StorageFull
}

/// The disk is mounted read-only.
pub fn disk_read_only(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::ReadOnlyFilesystem
}

/// The file was opened without following links, and it is a link (ELOOP).
pub fn is_link_loop(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(if cfg!(target_os = "macos") { 62 } else { 40 })
}

/// How to make a new plan for this folder. The name is a placeholder, because
/// a plan is never written over an old file.
fn new_plan_step(tool: &str, root: &Path) -> String {
    format!("{tool} {} --export-plan NEW_PLAN_FILE", quoted_path(root))
}

/// A move that failed and could not remove the copy it had made at
/// `copy`. With nothing moved, this replaces "Nothing was moved", which would
/// be false; after other moves it follows the undo step, which cannot see
/// this copy. The copy may be the only one if the original vanished.
pub fn copy_left_text(copy: &Path, moved_any: bool) -> String {
    let first = if moved_any {
        "The move that failed also left a copy at"
    } else {
        "No file was moved, but the failed move left a copy at"
    };
    format!(
        "{first} {}. Undo leaves this copy in place.\n\
         If the original is still where it was, delete the copy: rm -- {}\n\
         If the original is gone, this copy is the only one, so keep it.",
        shown(copy),
        quoted_path(copy)
    )
}

/// Report a copy or an occupied destination whose identity could not be
/// checked. Confirmed leftover copies record `details.copy_left`; unchecked
/// destinations omit `details.copy_left` and record `details.unchecked_destination`
/// instead (or `"<redacted>"` where the result shows no paths).
pub fn report_copy_left(
    copy: Option<&Path>,
    uncertain: bool,
    moved_any: bool,
    redacted: bool,
) -> Option<String> {
    let copy = copy?;
    crate::envelope::detail_field(
        if uncertain {
            "unchecked_destination"
        } else {
            "copy_left"
        },
        if redacted {
            etude_core::json::str("<redacted>")
        } else {
            etude_core::json::path(copy)
        },
    );
    Some(if uncertain {
        format!(
            "{} could not be confirmed as a leftover copy. It may hold an existing file or a copy from the failed move. Undo leaves it in place. Inspect it before making changes.",
            shown(copy)
        )
    } else {
        copy_left_text(copy, moved_any)
    })
}

/// A saved plan no longer matches its folder. Nothing was moved when this prints.
pub fn plan_stale_text(tool: &str, root: &Path) -> String {
    format!(
        "{tool}: {} changed since this plan was made, or this plan already ran. Nothing was moved.\n\
         Make a new plan: {}",
        shown(root),
        new_plan_step(tool, root)
    )
}

/// A plan that could not be checked against its folder.
pub fn plan_check_problem(tool: &str, root: &Path, error: &std::io::Error) -> Problem {
    let text = match PlanFault::of(error) {
        Some(PlanFault::ToolChanged) => format!(
            "{tool}: this plan was made by another version of {tool}, or under other settings. Nothing was moved.\n\
             Make a new plan: {}",
            new_plan_step(tool, root)
        ),
        _ => plan_stale_text(tool, root),
    };
    Problem::refused(text, Code::PlanStale)
}

/// The folder changed while a command that planned it just now was running.
pub fn folder_changed_just_now(tool: &str, root: &Path) -> String {
    let again = match tool {
        "sweep" => "Scan and apply again.",
        _ => "Run it again.",
    };
    format!(
        "{tool}: {} changed just now, perhaps by another run. Nothing was moved. {again}",
        shown(root)
    )
}

/// The plan named by `--plan` could not be loaded.
pub fn plan_load_problem(tool: &str, file: &Path, error: &std::io::Error) -> Problem {
    let name = shown(file);
    let export = format!("Export a new one with {tool} FOLDER --export-plan NEW_PLAN_FILE.");
    if let Some(fault) = PlanFault::of(error) {
        return match fault {
            PlanFault::DigestArgument => Problem::refused(
                format!(
                    "{tool}: --plan-digest needs the 64-character digest printed when you exported the plan."
                ),
                Code::InvalidArguments,
            ),
            PlanFault::NotAFile if file.is_dir() => Problem::refused(
                format!("{tool}: {name} is a folder. --plan needs the plan file."),
                Code::InvalidArguments,
            ),
            PlanFault::NotAFile => Problem::refused(
                format!("{tool}: {name} is not a regular file. --plan needs the plan file."),
                Code::InvalidArguments,
            ),
            PlanFault::NotAPlan => Problem::refused(
                format!("{tool}: {name} is not an exported plan. {export}"),
                Code::InvalidArguments,
            ),
            _ => Problem::refused(
                format!(
                    "{tool}: this plan file does not match that digest. It was changed, or the digest is from another export. Nothing was moved. {export}"
                ),
                Code::PlanStale,
            ),
        };
    }
    match error.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => Problem::failed(
            format!("{tool}: no plan file at {name}. Check the path. {export}"),
            Code::MissingInput,
        ),
        std::io::ErrorKind::PermissionDenied => Problem::failed(
            format!("{tool}: cannot read {name}: permission denied. Check it with `ls -l`."),
            Code::PermissionDenied,
        ),
        _ if is_link_loop(error) => Problem::refused(
            format!("{tool}: {name} is a symbolic link. --plan needs the plan file itself."),
            Code::InvalidArguments,
        ),
        // The digest matched and the contents still do not form a plan this
        // version can use: forged, or written by a format it does not read.
        std::io::ErrorKind::Other | std::io::ErrorKind::InvalidData => Problem::refused(
            format!(
                "{tool}: {name} is not a plan this version of {tool} can use. Nothing was moved. {export}"
            ),
            Code::PlanStale,
        ),
        _ => Problem::failed(
            format!("{tool}: cannot read {name}: {}.", plain_io_error(error)),
            Code::InternalError,
        ),
    }
}

/// A plan that belongs to another tool.
pub fn plan_of_another_tool(tool: &str, maker: &str) -> Problem {
    let maker = shown_text(maker);
    Problem::refused(
        format!(
            "{tool}: this plan was made by {maker}. Run it with {maker}, or export one with {tool}."
        ),
        Code::InvalidArguments,
    )
}

/// A flag that would change what a saved plan already fixed.
pub fn plan_flag_problem(tool: &str, flag: &str) -> Problem {
    Problem::refused(
        format!(
            "{tool}: {flag} cannot change a saved plan. Remove {flag}, or export a new plan with the settings you want."
        ),
        Code::InvalidArguments,
    )
}

/// A folder named beside a saved plan, which already names its own.
pub fn plan_path_problem(tool: &str) -> Problem {
    Problem::refused(
        format!(
            "{tool}: a saved plan already names its folder. Remove the folder from this command."
        ),
        Code::InvalidArguments,
    )
}

/// `--export-plan` failed.
pub fn plan_export_problem(
    tool: &str,
    file: &Path,
    root: &Path,
    error: &std::io::Error,
) -> Problem {
    let name = shown(file);
    let cannot = format!("{tool}: cannot write the plan to {name}");
    match PlanFault::of(error) {
        Some(PlanFault::ExportInsideTree) => {
            return Problem::refused(
                format!(
                    "{cannot}: that is inside the folder being planned. Choose a place outside it."
                ),
                Code::InvalidArguments,
            );
        }
        Some(PlanFault::ExportNoName) => {
            return Problem::refused(
                format!("{cannot}: that does not name a file. Give it a file name."),
                Code::InvalidArguments,
            );
        }
        Some(_) => return plan_check_problem(tool, root, error),
        None => {}
    }
    match error.kind() {
        std::io::ErrorKind::AlreadyExists => Problem::refused(
            format!("{cannot}: that file already exists. Choose a new name."),
            Code::DestinationExists,
        ),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => Problem::failed(
            format!("{cannot}: no folder there. Check the path."),
            Code::MissingInput,
        ),
        std::io::ErrorKind::PermissionDenied => Problem::failed(
            format!("{cannot}: permission denied. Check that folder with `ls -ld`."),
            Code::PermissionDenied,
        ),
        _ if disk_full(error) => Problem::failed(
            format!("{cannot}: the disk is full. Free some space, or choose another disk."),
            Code::InsufficientSpace,
        ),
        _ if disk_read_only(error) => Problem::failed(
            format!("{cannot}: the disk is read-only. Choose another disk."),
            Code::PermissionDenied,
        ),
        _ => Problem::failed(
            format!("{cannot}: {}.", plain_io_error(error)),
            Code::InternalError,
        ),
    }
}

/// What a person can do about a move the system denied. EPERM on a move usually
/// means a locked file, so that is checked first. `paths` are the items the move
/// was working through, and their folders count too. `within` is where to look
/// for the locked item; file names stay out of the message, so the step finds them.
pub fn move_denied_advice(
    error: &std::io::Error,
    paths: &[std::path::PathBuf],
    within: &Path,
) -> Option<String> {
    denied_advice(error, paths, within, LockedWork::Move)
}

/// What the denied work was, so the words say what really failed. Tag work
/// moves nothing.
#[derive(Clone, Copy)]
pub enum LockedWork {
    Move,
    TagApply,
    TagUndo,
}

pub fn denied_advice(
    error: &std::io::Error,
    paths: &[std::path::PathBuf],
    within: &Path,
    work: LockedWork,
) -> Option<String> {
    if error.raw_os_error() != Some(1) {
        return scan::permission_advice(error).map(str::to_owned);
    }
    let mut locked: Vec<(&Path, scan::LockKind)> = paths
        .iter()
        .flat_map(|path| [Some(path.as_path()), path.parent()])
        .flatten()
        .filter_map(|path| match scan::check_lock_at(path) {
            Ok(scan::LockState::Locked(kind)) => Some((path, kind)),
            _ => None,
        })
        .collect();
    locked.sort_by_key(|(path, _)| *path);
    locked.dedup_by_key(|(path, _)| *path);
    let Some((first, _)) = locked.first().copied() else {
        #[cfg(target_os = "linux")]
        return Some(format!(
            "A file may be locked. {UNLOCK}\n       See which with: lsattr -d {0} && lsattr -R {0}\n       If none is locked, check file ownership, mount options, or security policy.",
            crate::quoted_path(within),
        ));
        #[cfg(not(target_os = "linux"))]
        return Some(format!(
            "A file may be locked. {UNLOCK}\n       See which with: find {} -flags +uchg\n       If none is locked, macOS may be blocking the app running this command. Check System Settings > Privacy & Security > Files & Folders for that app.",
            crate::quoted_path(within),
        ));
    };
    let folder = if first.starts_with(within) {
        within
    } else if first.is_dir() {
        first
    } else {
        first.parent().unwrap_or(first)
    };
    let system = locked
        .iter()
        .any(|(path, _)| scan::has_system_lock_flag(path));
    let kind = if locked
        .iter()
        .any(|(_, kind)| *kind == scan::LockKind::FatSysImmutable)
    {
        scan::LockKind::FatSysImmutable
    } else {
        scan::LockKind::Standard
    };
    let locked_paths: Vec<&Path> = locked.iter().map(|(path, _)| *path).collect();
    let parent_only = locked_paths.iter().all(|path| {
        path.is_dir() && (*path == within || paths.iter().any(|p| p.parent() == Some(*path)))
    });
    if parent_only {
        return Some(locked_parent_advice(
            locked_paths.len(),
            &locked_paths,
            system,
            kind,
            work,
        ));
    }
    Some(locked_advice_for(
        locked_paths.len(),
        folder,
        system,
        kind,
        work,
    ))
}

#[cfg(test)]
fn locked_advice(count: usize, folder: &Path, system: bool, work: LockedWork) -> String {
    locked_advice_for(count, folder, system, scan::LockKind::Standard, work)
}

fn locked_work_words(count: usize, work: LockedWork) -> (String, &'static str) {
    match work {
        LockedWork::Move => (
            crate::counted(count, "item is", "items are"),
            "a locked item cannot be moved",
        ),
        LockedWork::TagApply => (
            crate::counted(count, "file is", "files are"),
            "a locked file cannot take a new tag",
        ),
        LockedWork::TagUndo => (
            crate::counted(count, "file is", "files are"),
            "a locked file cannot take back its old tags",
        ),
    }
}

fn locked_parent_advice(
    count: usize,
    parents: &[&Path],
    system: bool,
    kind: scan::LockKind,
    work: LockedWork,
) -> String {
    let (items, why) = locked_work_words(count, work);
    if kind == scan::LockKind::FatSysImmutable {
        return format!(
            "{items} locked by the FAT system attribute, and {why}. {}",
            fat_unlock_parent_steps(parents)
        );
    }
    let step = if system {
        system_unlock_parent_steps(parents)
    } else {
        unlock_parent_steps(parents)
    };
    if system {
        return format!("{items} locked by a system flag, and {why}. {step}");
    }
    format!("{items} locked, and {why}. {step}")
}

fn locked_advice_for(
    count: usize,
    folder: &Path,
    system: bool,
    kind: scan::LockKind,
    work: LockedWork,
) -> String {
    let (items, why) = locked_work_words(count, work);
    if kind == scan::LockKind::FatSysImmutable {
        return format!(
            "{items} locked by the FAT system attribute, and {why}. {}",
            fat_unlock_step_in(std::slice::from_ref(&folder.to_path_buf()))
        );
    }
    if system {
        return format!(
            "{items} locked by a system flag, and {why}. {}",
            system_unlock_step(folder)
        );
    }
    format!("{items} locked, and {why}. {}", unlock_step(folder))
}

#[cfg(not(target_os = "linux"))]
pub const UNLOCK: &str =
    "In Finder, choose Get Info and clear Locked, or run chflags nouchg on the item.";
#[cfg(target_os = "linux")]
pub const UNLOCK: &str = "Run sudo chattr -i on the item (or sudo chattr -a if it is append-only).";

#[cfg(not(target_os = "linux"))]
pub const UNLOCK_FOLDER: &str =
    "In Finder, choose Get Info and clear Locked, or run chflags nouchg on the folder.";
#[cfg(target_os = "linux")]
pub const UNLOCK_FOLDER: &str =
    "Run sudo chattr -i on the folder (or sudo chattr -a if it is append-only).";

/// FAT (`vfat`/`msdos`) mounted with `-o sys_immutable`: `ATTR_SYS` is enforced
/// as `S_IMMUTABLE` (`fs/fat/inode.c` v6.14 L554-557; `Documentation/filesystems/vfat.rst`
/// L167-169) and requires `CAP_LINUX_IMMUTABLE` to clear (`fs/fat/file.c` L78-84)
/// via `fatattr(1)` (<https://manpages.debian.org/bookworm/fatattr/fatattr.1.en.html>)
/// or remounting without `sys_immutable`.
pub const UNLOCK_FAT: &str =
    "Run sudo fatattr -s on the item, or remount the FAT volume without sys_immutable.";

pub const UNLOCK_FAT_FOLDER: &str =
    "Run sudo fatattr -s on the folder, or remount the FAT volume without sys_immutable.";

/// Unlock instruction for a folder given its [`scan::LockKind`].
pub fn unlock_folder_for(kind: scan::LockKind) -> &'static str {
    match kind {
        scan::LockKind::Standard => UNLOCK_FOLDER,
        scan::LockKind::FatSysImmutable => UNLOCK_FAT_FOLDER,
    }
}

fn fat_unlock_parent_steps(folders: &[&Path]) -> String {
    let quoted: Vec<String> = folders.iter().map(|f| crate::quoted_path(f)).collect();
    format!(
        "{UNLOCK_FAT_FOLDER}\n       See which with: fatattr {}",
        quoted.join(" ")
    )
}

fn fat_unlock_step_in(folders: &[std::path::PathBuf]) -> String {
    let quoted: Vec<String> = folders.iter().map(|f| crate::quoted_path(f)).collect();
    format!(
        "{UNLOCK_FAT}\n       See which with: find {} -exec fatattr {{}} +",
        quoted.join(" ")
    )
}

/// How to inspect and clear a lock on a parent folder itself.
/// On Linux, `lsattr -d` inspects the directory itself whereas `lsattr -R`
/// lists only its contents.
pub fn unlock_parent_step(folder: &Path) -> String {
    unlock_parent_steps(&[folder])
}

fn unlock_parent_steps(folders: &[&Path]) -> String {
    let quoted: Vec<String> = folders.iter().map(|f| crate::quoted_path(f)).collect();
    #[cfg(target_os = "linux")]
    {
        format!(
            "{UNLOCK_FOLDER}\n       See which with: lsattr -d {}",
            quoted.join(" ")
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        format!(
            "{UNLOCK_FOLDER}\n       See which with: find {} -maxdepth 0 -flags +uchg",
            quoted.join(" ")
        )
    }
}

fn system_unlock_parent_steps(folders: &[&Path]) -> String {
    #[cfg(target_os = "linux")]
    {
        unlock_parent_steps(folders)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let quoted: Vec<String> = folders.iter().map(|f| crate::quoted_path(f)).collect();
        format!(
            "An administrator can clear it with sudo chflags noschg on the folder.\n       See which with: find {} -maxdepth 0 -flags +schg",
            quoted.join(" ")
        )
    }
}

/// How to clear a lock. Scans count locked items without naming them, so the
/// step also finds them.
pub fn unlock_step(folder: &Path) -> String {
    unlock_step_in(std::slice::from_ref(&folder.to_path_buf()))
}

/// The same step for items that sit in several folders.
pub fn unlock_step_in(folders: &[std::path::PathBuf]) -> String {
    let folders: Vec<String> = folders.iter().map(|f| crate::quoted_path(f)).collect();
    #[cfg(target_os = "linux")]
    {
        format!(
            "{UNLOCK}\n       See which with: lsattr -R {}",
            folders.join(" ")
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        format!(
            "{UNLOCK}\n       See which with: find {} -flags +uchg",
            folders.join(" ")
        )
    }
}

/// The system flag: Finder and `nouchg` cannot clear it, and `+uchg` cannot find it.
/// On Linux, both immutable and append-only require `CAP_LINUX_IMMUTABLE` (root),
/// so `unlock_step` already gives the `sudo chattr` command.
fn system_unlock_step(folder: &Path) -> String {
    #[cfg(target_os = "linux")]
    {
        unlock_step(folder)
    }
    #[cfg(not(target_os = "linux"))]
    {
        format!(
            "An administrator can clear it with sudo chflags noschg on the item.\n       See which with: find {} -flags +schg",
            crate::quoted_path(folder)
        )
    }
}

/// The steps for what a scan held: `system` of the `count` items carry the
/// system flag. Only the steps that apply are printed.
pub fn locked_steps(folder: &Path, count: usize, system: usize) -> String {
    locked_steps_for(folder, count, system, 0)
}

/// Like [`locked_steps`], also carrying how many locked items are FAT
/// `ATTR_SYS` + `sys_immutable` locks so FAT volumes get `fatattr`/remount
/// advice instead of `lsattr`/`chattr`.
pub fn locked_steps_for(folder: &Path, count: usize, system: usize, fat: usize) -> String {
    let standard_count = count.saturating_sub(fat);
    if fat > 0 && standard_count == 0 {
        return fat_unlock_step_in(std::slice::from_ref(&folder.to_path_buf()));
    }
    let standard = {
        #[cfg(target_os = "linux")]
        {
            let _ = (standard_count, system);
            unlock_step(folder)
        }
        #[cfg(not(target_os = "linux"))]
        if system == 0 {
            unlock_step(folder)
        } else if system >= standard_count {
            system_unlock_step(folder)
        } else {
            format!(
                "{}\n       {}",
                unlock_step(folder),
                system_unlock_step(folder)
            )
        }
    };
    if fat > 0 {
        format!(
            "{standard}\n       {}",
            fat_unlock_step_in(std::slice::from_ref(&folder.to_path_buf()))
        )
    } else {
        standard
    }
}

/// One wording for items a scan held because of a lock, in every tool. Sweep
/// also holds a group whose existing folder is locked, so the item itself may
/// not carry the flag.
pub fn locked_note(count: usize) -> String {
    if count == 1 {
        "1 item is locked or headed for a locked folder, and stays in place".into()
    } else {
        format!("{count} items are locked or headed for a locked folder, and stay in place")
    }
}

/// A folder the plan needs is locked. Nothing can move into or out of it. The
/// line after this one says what became of the files. `again` is the command
/// that makes a new plan.
pub fn locked_folder_message(tool: &str, folder: &Path, again: &str) -> String {
    locked_folder_message_for(tool, folder, scan::LockKind::Standard, again)
}

/// Like [`locked_folder_message`], tailored to the folder's [`scan::LockKind`]
/// so FAT `ATTR_SYS` + `sys_immutable` locks direct the user to `fatattr` or
/// remounting without `sys_immutable`.
pub fn locked_folder_message_for(
    tool: &str,
    folder: &Path,
    kind: scan::LockKind,
    again: &str,
) -> String {
    if kind == scan::LockKind::FatSysImmutable {
        return format!(
            "{tool}: {} is locked by the FAT system attribute, so nothing can move into or out of it, and this plan cannot run as made.\n       {UNLOCK_FAT_FOLDER} Check with: fatattr {}. Then plan again with: {again}",
            crate::shown(folder),
            crate::quoted_path(folder),
        );
    }
    #[cfg(target_os = "linux")]
    {
        format!(
            "{tool}: {} is locked, so nothing can move into or out of it, and this plan cannot run as made.\n       {UNLOCK_FOLDER} Check with: lsattr -d {}. Then plan again with: {again}",
            crate::shown(folder),
            crate::quoted_path(folder),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        format!(
            "{tool}: {} is locked, so nothing can move into or out of it, and this plan cannot run as made.\n       {UNLOCK_FOLDER} Then plan again with: {again}",
            crate::shown(folder)
        )
    }
}

/// A folder named on the command line that cannot be opened. One condition, one
/// answer, on every command of both tools.
pub fn folder_open_problem(tool: &str, typed: &Path, error: &std::io::Error) -> Problem {
    let folder = shown(typed);
    match error.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => Problem::failed(
            format!("{tool}: no folder at {folder}."),
            Code::MissingInput,
        ),
        std::io::ErrorKind::PermissionDenied => {
            let advice = scan::permission_advice(error).unwrap_or("Check who may open it.");
            Problem::failed(
                format!("{tool}: cannot open {folder}: permission denied. {advice}"),
                Code::PermissionDenied,
            )
        }
        _ => Problem::failed(
            format!("{tool}: cannot open {folder}: {}.", plain_io_error(error)),
            Code::MissingInput,
        ),
    }
}

/// A scan failure, naming the folder the person gave. Files the tool found by
/// itself are never named here.
pub fn scan_problem(tool: &str, typed: &Path, error: &ScanError) -> String {
    let folder = shown(typed);
    match error {
        ScanError::NotADirectory(_) if typed.is_file() => {
            format!("{tool}: {folder} is a file. Give the folder that holds it.")
        }
        ScanError::NotADirectory(_) => format!("{tool}: {folder} is not a folder."),
        ScanError::Io(source)
            if matches!(
                source.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            format!("{tool}: no folder at {folder}.")
        }
        ScanError::Io(source) => {
            let mut text = format!("{tool}: cannot read {folder}: {}.", plain_io_error(source));
            if let Some(advice) = scan::permission_advice(source) {
                text.push('\n');
                text.push_str(advice);
            }
            text
        }
        ScanError::RefusedSystemLocation(found) => match scan::refused_location(found) {
            Some(RefusedLocation::SystemRoot(root)) if Path::new(root) == found => {
                format!(
                    "{tool}: refused: {root} is a system folder. These tools never organise it."
                )
            }
            Some(RefusedLocation::SystemRoot(root)) => format!(
                "{tool}: refused: {folder} is inside {root}, a system folder. These tools never organise it."
            ),
            Some(RefusedLocation::NamedFolder(name)) if name == "Trash" => {
                // `NamedFolder("Trash")` is returned only for the Freedesktop
                // home Trash (`$XDG_DATA_HOME/Trash` or `~/.local/share/Trash`),
                // never for an ordinary folder named `Trash`.
                let place = if found.parent().and_then(scan::refused_location)
                    != Some(RefusedLocation::NamedFolder(name))
                {
                    "is the desktop Trash"
                } else {
                    "is inside the desktop Trash"
                };
                format!(
                    "{tool}: refused: {folder} {place}, which these tools never organise. Move the files elsewhere to tidy them."
                )
            }
            Some(RefusedLocation::NamedFolder(name)) => {
                let inside = found.parent().and_then(scan::refused_location)
                    == Some(RefusedLocation::NamedFolder(name.clone()));
                let name = shown_text(&name);
                let place = if inside {
                    "is inside a folder named"
                } else {
                    "is a folder named"
                };
                format!(
                    "{tool}: refused: {folder} {place} {name}, which these tools never organise. Move the files elsewhere to tidy them."
                )
            }
            None => format!("{tool}: refused: these tools never organise {folder}."),
        },
        ScanError::RefusedSyncRoot(found) => format!(
            "{tool}: refused: {folder} looks cloud-synced (its path contains \"{}\"). If it is not, or you accept that, pass --allow-sync.",
            scan::sync_marker(found).unwrap_or("a sync folder's name")
        ),
        ScanError::RefusedInFlightRoot(_) => format!(
            "{tool}: refused: {folder} is a download still in progress. Run this again once it has finished arriving."
        ),
        ScanError::RefusedProjectRoot { root, marker } => {
            let itself = root
                .file_name()
                .is_some_and(|name| name.to_string_lossy() == marker.as_str());
            let because = if itself {
                "it is a project bundle".to_owned()
            } else {
                format!("{} is in it", shown_text(marker))
            };
            let next = match tool {
                "sweep" => "so sorting them into type folders would break it. Sweep the folder that contains it instead.".to_owned(),
                _ => format!(
                    "so moving them out would break it. Nothing was moved. To stash the whole folder in one piece, run: stash select {}",
                    quoted_path(typed)
                ),
            };
            format!(
                "{tool}: refused: {folder} looks like a project ({because}). Its files reference each other by relative path, {next}"
            )
        }
        ScanError::TooManyEntries { found, cap } => format!(
            "{tool}: refused: {folder} has {found} items, and {tool} handles {cap} at a time. Choose a smaller folder."
        ),
        ScanError::RootDenied { .. } | ScanError::RefusedRunningAsRoot => {
            format!("{tool}: {error}")
        }
    }
}

/// Why a saved undo record cannot be opened, for a person.
pub fn record_open_reason(error: &JournalError) -> String {
    match error {
        JournalError::Seal(_) => "wrong key, or it was altered".to_owned(),
        JournalError::NotARecordFile(_) => "it is not a regular file".to_owned(),
        JournalError::SameTime(_) => "another record has the same time".to_owned(),
        JournalError::Malformed(_) => "it is damaged".to_owned(),
        JournalError::Io(source) => plain_io_error(source),
        JournalError::NotFound => "it is gone".to_owned(),
    }
}

/// The code for a failure to list or choose a record: a tie has its own.
pub fn record_listing_code(error: &JournalError) -> Code {
    match error {
        JournalError::SameTime(_) => Code::JournalTimesTied,
        _ => Code::JournalUnreadable,
    }
}

/// The command that opens one record by its id, if the id can be typed.
pub fn record_id_step(tool: &str, id: &str) -> Option<String> {
    let verb = if tool == "stash" { "pop" } else { "undo" };
    etude_core::journal::valid_journal_id(id)
        .then(|| crate::shell_word(id))
        .flatten()
        .map(|word| format!("{tool} {verb} --id {word}"))
}

/// Records whose times are the same: the tool cannot tell which one is newer,
/// so it chooses none. Each one still opens by its id, and that is the step.
/// The ids are only records the command could have chosen: with work left,
/// and of the folder asked about when `of_folder` is set.
pub fn same_time_problem(tool: &str, ids: &[String], of_folder: bool) -> String {
    let (records, nothing, see) = if tool == "stash" {
        (
            "stashes",
            "Nothing was restored.",
            "To see every stash, run: stash status --all".to_owned(),
        )
    } else {
        (
            if of_folder {
                "undo records of this folder that can still be undone"
            } else {
                "undo records that can still be undone"
            },
            "Nothing was moved.",
            ids.iter()
                .find_map(|id| {
                    crate::shell_word(id)
                        .filter(|_| etude_core::journal::valid_journal_id(id))
                        .map(|word| {
                            format!("To see the folder of a record, run: sweep status --id {word}")
                        })
                })
                .unwrap_or_default(),
        )
    };
    let mut lines = vec![format!(
        "{tool}: {} {records} have the same time, so {tool} cannot tell which one is newer. {nothing}",
        ids.len()
    )];
    lines.extend(same_time_step_lines(tool, ids));
    if !see.is_empty() {
        lines.push(see);
    }
    lines.join("\n")
}

/// One step per tied record, every one, each on its own line. A step that
/// only shows the rest would stop being a listing once the tie is gone.
pub fn same_time_step_lines(tool: &str, ids: &[String]) -> Vec<String> {
    let goal = if tool == "stash" {
        "To restore one of them"
    } else {
        "To undo one of them"
    };
    ids.iter()
        .filter_map(|id| record_id_step(tool, id))
        .enumerate()
        .map(|(index, step)| {
            if index == 0 {
                format!("{goal}, run: {step}")
            } else {
                format!("Or run: {step}")
            }
        })
        .collect()
}

/// `details.same_time_records` for a tie: every id, each with its step.
pub fn same_time_details(tool: &str, ids: &[String]) -> String {
    use etude_core::json as j;
    j::obj(&[(
        "same_time_records",
        j::arr(ids.iter().map(|id| {
            j::obj(&[
                ("operation_id", j::str(id)),
                (
                    "command",
                    record_id_step(tool, id)
                        .map(|step| j::str(&step))
                        .unwrap_or_else(|| "null".into()),
                ),
            ])
        })),
    )])
}

/// The undo records folder itself cannot be used, or the records in it cannot
/// be put in order. Each cause gets its own words and a step that works.
pub fn record_folder_problem(tool: &str, error: &JournalError) -> String {
    let folder = match etude_core::journal::state_dir() {
        Ok(dir) => dir,
        Err(e) => return format!("{tool}: {e}"),
    };
    let nothing = "Nothing was moved.";
    match error {
        JournalError::SameTime(ids) => same_time_problem(tool, ids, false),
        JournalError::NotARecordFile(path) => {
            let mut aside = path.clone().into_os_string();
            aside.push(".set-aside");
            format!(
                "{tool}: cannot use the undo records folder {}: {} in it is not a regular file, so it is not an undo record. {nothing}\n\
                 To go on, rename it so {tool} no longer reads it: mv -i {} {}",
                shown(&folder),
                path.file_name()
                    .map(|name| shown_text(&name.to_string_lossy()))
                    .unwrap_or_else(|| shown(path)),
                quoted_path(path),
                quoted_path(Path::new(&aside))
            )
        }
        JournalError::Io(source) if source.kind() == std::io::ErrorKind::PermissionDenied => {
            format!(
                "{tool}: cannot use the undo records folder {}: {}. {nothing}\n\
                 Check who may read it with: ls -ld {}",
                shown(&folder),
                plain_io_error(source),
                quoted_path(&folder)
            )
        }
        other => format!(
            "{tool}: cannot use the undo records folder {}: {}. {nothing}\n\
             To use another folder, set ETUDE_STATE_DIR to it.",
            shown(&folder),
            record_open_reason(other)
        ),
    }
}

/// A saved undo record cannot be opened. Where it lives is a path the tool
/// chose, and the person needs it to act.
pub fn record_open_problem(tool: &str, id: &str, error: &JournalError) -> String {
    let path = match etude_core::journal::state_dir() {
        Ok(dir) => dir.join(format!("{tool}-{id}.journal")),
        Err(e) => return format!("{tool}: {e}"),
    };
    let fix = match error {
        JournalError::Seal(_) => "Use the key it was made with.",
        JournalError::Io(source) if source.kind() == std::io::ErrorKind::PermissionDenied => {
            "Check that file with `ls -l`."
        }
        _ => "It cannot be repaired.",
    };
    format!(
        "the undo record {} cannot be opened ({}). {fix}",
        shown(&path),
        record_open_reason(error)
    )
}

#[cfg(test)]
mod tests {
    /// Records with the same time: the words name each record and give one
    /// step per sentence, and the code is the tie's own. A step is offered
    /// only for an id the command accepts and the shell keeps whole.
    #[test]
    fn same_time_records_are_named_with_a_step_each() {
        let ids = vec!["1-2-0-aa".to_owned(), "1-2-0-bb".to_owned()];
        let text = super::record_folder_problem("sweep", &JournalError::SameTime(ids.clone()));
        assert_eq!(
            text,
            "sweep: 2 undo records that can still be undone have the same time, so sweep cannot tell which one is newer. Nothing was moved.\n\
             To undo one of them, run: sweep undo --id 1-2-0-aa\n\
             Or run: sweep undo --id 1-2-0-bb\n\
             To see the folder of a record, run: sweep status --id 1-2-0-aa"
        );
        let stash = super::same_time_problem("stash", &ids, false);
        assert!(
            stash.starts_with("stash: 2 stashes have the same time"),
            "{stash}"
        );
        assert!(stash.contains("Nothing was restored."), "{stash}");
        assert!(
            stash.contains("To restore one of them, run: stash pop --id 1-2-0-aa"),
            "{stash}"
        );
        assert!(stash.contains("Or run: stash pop --id 1-2-0-bb"), "{stash}");
        let folder = super::same_time_problem("sweep", &ids, true);
        assert!(
            folder.starts_with(
                "sweep: 2 undo records of this folder that can still be undone have the same time"
            ),
            "{folder}"
        );
        assert_eq!(
            super::same_time_details("sweep", &ids),
            r#"{"same_time_records":[{"operation_id":"1-2-0-aa","command":"sweep undo --id 1-2-0-aa"},{"operation_id":"1-2-0-bb","command":"sweep undo --id 1-2-0-bb"}]}"#
        );
        assert_eq!(
            super::record_listing_code(&JournalError::SameTime(ids)),
            Code::JournalTimesTied
        );
        // Seven tied: a step for every one, and no line that only shows the
        // rest, because such a step stops listing once the tie is gone.
        let many: Vec<String> = (0..7).map(|n| format!("1-2-0-{n}")).collect();
        let text = super::same_time_problem("sweep", &many, false);
        for id in &many {
            assert!(text.contains(&format!("sweep undo --id {id}\n")), "{text}");
        }
        assert!(!text.contains("more"), "{text}");
        assert!(!text.contains("--json"), "{text}");
        assert!(super::same_time_details("sweep", &many).contains("1-2-0-6"));
        // An id with a separator is never offered as a step.
        assert!(super::record_id_step("sweep", "a/b").is_none());
        assert!(
            super::same_time_details("sweep", &["a/b".to_owned()]).contains(r#""command":null"#)
        );
    }

    /// Only the tie is called a tie. An entry that is not a file is named with
    /// a rename step, and a denied folder with the step that shows its owner.
    #[test]
    fn each_listing_failure_says_its_own_cause() {
        let odd = Path::new("/state/it's-odd/sweep-x.journal");
        let text =
            super::record_folder_problem("sweep", &JournalError::NotARecordFile(odd.to_path_buf()));
        assert!(
            text.contains("sweep-x.journal in it is not a regular file"),
            "{text}"
        );
        assert!(
            text.contains("mv -i '/state/it'\\''s-odd/sweep-x.journal' '/state/it'\\''s-odd/sweep-x.journal.set-aside'"),
            "{text}"
        );
        let denied = super::record_folder_problem(
            "sweep",
            &JournalError::Io(std::io::Error::from_raw_os_error(13)),
        );
        assert!(denied.contains("ls -ld"), "{denied}");
        let damaged = super::record_folder_problem("stash", &JournalError::Malformed("x"));
        assert!(damaged.contains("set ETUDE_STATE_DIR to it"), "{damaged}");
        for text in [&text, &denied, &damaged] {
            assert!(!text.contains("same time"), "{text}");
            assert!(!text.contains("fix this one"), "{text}");
        }
        assert_eq!(
            super::record_listing_code(&JournalError::NotARecordFile(odd.to_path_buf())),
            Code::JournalUnreadable
        );
    }

    /// A failed move that left a copy must not say nothing was moved, and
    /// must name the copy with a step that works when pasted.
    #[test]
    fn a_left_copy_is_named_and_nothing_moved_is_not_claimed() {
        for moved_any in [false, true] {
            let text = super::copy_left_text(Path::new("/no where/it's.txt"), moved_any);
            assert!(!text.contains("Nothing was moved"), "{text}");
            assert!(text.contains("left a copy at"), "{text}");
            assert!(text.contains("Undo leaves this copy in place"), "{text}");
            assert!(text.contains("rm -- '/no where/it'\\''s.txt'"), "{text}");
            assert!(text.contains("this copy is the only one"), "{text}");
            assert_eq!(text.starts_with("No file was moved"), !moved_any, "{text}");
        }
    }

    /// The copy is in the `--json` result whether or not other files moved,
    /// as its path, or redacted where that result shows no paths.
    #[test]
    fn a_left_copy_is_in_the_json_result() {
        let copy = Path::new("/no where/it.txt");
        for (moved_any, redacted, field) in [
            (false, false, r#""copy_left":"/no where/it.txt""#),
            (true, false, r#""copy_left":"/no where/it.txt""#),
            (true, true, r#""copy_left":"<redacted>""#),
        ] {
            crate::envelope::begin(
                "sweep",
                "0.5.4",
                crate::envelope::Invocation {
                    operation: crate::envelope::Operation::Apply,
                    json: true,
                    ..crate::envelope::Invocation::default()
                },
            );
            let text =
                super::report_copy_left(Some(copy), false, moved_any, redacted).expect("text");
            assert!(text.contains("left a copy at"), "{text}");
            let details = crate::envelope::payloads_for_tests();
            assert_eq!(details.len(), 1, "{details:?}");
            assert!(details[0].contains(field), "{details:?}");
        }
        crate::envelope::begin(
            "sweep",
            "0.5.4",
            crate::envelope::Invocation {
                operation: crate::envelope::Operation::Apply,
                json: true,
                ..crate::envelope::Invocation::default()
            },
        );
        assert!(super::report_copy_left(None, false, true, false).is_none());
        assert!(crate::envelope::payloads_for_tests().is_empty());
    }

    #[test]
    fn an_unchecked_destination_is_reported_without_a_delete_command() {
        let copy = Path::new("/no where/occupied.txt");
        for (moved_any, redacted) in [(false, false), (true, true)] {
            crate::envelope::begin(
                "sweep",
                "0.5.4",
                crate::envelope::Invocation {
                    operation: crate::envelope::Operation::Apply,
                    json: true,
                    ..crate::envelope::Invocation::default()
                },
            );
            let text = super::report_copy_left(Some(copy), true, moved_any, redacted).unwrap();
            assert!(text.contains("/no where/occupied.txt"), "{text}");
            assert!(
                text.contains("could not be confirmed as a leftover copy"),
                "{text}"
            );
            assert!(text.contains("an existing file or a copy"), "{text}");
            assert!(text.contains("Undo leaves it in place"), "{text}");
            assert!(text.contains("Inspect it before making changes"), "{text}");
            assert!(!text.contains("rm --"), "{text}");
            let details = crate::envelope::payloads_for_tests();
            let expected = if redacted {
                r#""unchecked_destination":"<redacted>""#
            } else {
                r#""unchecked_destination":"/no where/occupied.txt""#
            };
            assert_eq!(details.len(), 1, "{details:?}");
            assert!(details[0].contains(expected), "{details:?}");
            assert!(!details[0].contains(r#""copy_left""#), "{details:?}");
        }
    }

    #[test]
    fn a_denied_move_names_a_locked_file_first_and_the_privacy_setting_second() {
        let eperm = std::io::Error::from_raw_os_error(1);
        let advice = move_denied_advice(&eperm, &[], Path::new("/nowhere")).unwrap();
        let locked = advice.find("may be locked").unwrap();
        #[cfg(target_os = "linux")]
        {
            assert!(advice.contains("sudo chattr -i"), "{advice}");
            assert!(advice.contains("lsattr -R '/nowhere'"), "{advice}");
            assert!(!advice.contains("Finder"), "{advice}");
            assert!(!advice.contains("chflags"), "{advice}");
            assert!(!advice.contains("Privacy & Security"), "{advice}");
            let fallback = advice.find("If none is locked").unwrap();
            assert!(locked < fallback, "{advice}");
            let quoted = move_denied_advice(&eperm, &[], Path::new("/no where/it's")).unwrap();
            assert!(
                quoted.contains("lsattr -R '/no where/it'\\''s'"),
                "{quoted}"
            );
        }
        #[cfg(not(target_os = "linux"))]
        {
            let privacy = advice.find("Privacy & Security").unwrap();
            assert!(locked < privacy, "{advice}");
            assert!(
                advice.contains("find '/nowhere' -flags +uchg"),
                "no locked item in the plan still gets the step that finds it: {advice}"
            );
            let quoted = move_denied_advice(&eperm, &[], Path::new("/no where/it's")).unwrap();
            assert!(
                quoted.contains("find '/no where/it'\\''s' -flags +uchg"),
                "{quoted}"
            );
        }
        let eacces = std::io::Error::from_raw_os_error(13);
        let modes = move_denied_advice(&eacces, &[], Path::new("/nowhere")).unwrap();
        assert!(modes.contains("ls -ld"), "{modes}");
        assert!(!modes.contains("locked"), "{modes}");
        let enoent = std::io::Error::from_raw_os_error(2);
        assert!(move_denied_advice(&enoent, &[], Path::new("/nowhere")).is_none());
        let plain = locked_advice(2, Path::new("/nowhere"), false, LockedWork::Move);
        assert!(plain.starts_with("2 items are locked"), "{plain}");
        #[cfg(target_os = "linux")]
        {
            assert!(plain.contains("sudo chattr -i"), "{plain}");
            assert!(plain.contains("lsattr -R '/nowhere'"), "{plain}");
            assert!(!plain.contains("chflags"), "{plain}");
            assert!(!plain.contains("Finder"), "{plain}");
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert!(plain.contains("chflags nouchg"), "{plain}");
            assert!(plain.contains("-flags +uchg"), "{plain}");
            // Finder and nouchg cannot clear the system flag, and +uchg cannot find it.
            let system = locked_advice(1, Path::new("/nowhere"), true, LockedWork::Move);
            assert!(system.contains("sudo chflags noschg"), "{system}");
            assert!(system.contains("-flags +schg"), "{system}");
            assert!(!system.contains("nouchg"), "{system}");
            assert!(!system.contains("+uchg"), "{system}");
        }

        let tag = locked_advice(1, Path::new("/nowhere"), false, LockedWork::TagApply);
        assert!(tag.starts_with("1 file is locked, and a locked file cannot take a new tag."));
        let tag = locked_advice(2, Path::new("/nowhere"), true, LockedWork::TagUndo);
        assert!(tag.contains("cannot take back its old tags"), "{tag}");
        assert!(!tag.contains("moved"), "{tag}");

        let folder = Path::new("/nowhere");
        let fat_item = locked_advice_for(
            2,
            folder,
            false,
            scan::LockKind::FatSysImmutable,
            LockedWork::Move,
        );
        assert!(fat_item.contains("sudo fatattr -s"), "{fat_item}");
        assert!(fat_item.contains("sys_immutable"), "{fat_item}");
        assert!(fat_item.contains("fatattr"), "{fat_item}");
        assert!(!fat_item.contains("chattr"), "{fat_item}");
        assert!(!fat_item.contains("lsattr"), "{fat_item}");

        let fat_parent = locked_parent_advice(
            1,
            &[folder],
            false,
            scan::LockKind::FatSysImmutable,
            LockedWork::Move,
        );
        assert!(fat_parent.contains("sudo fatattr -s"), "{fat_parent}");
        assert!(fat_parent.contains("fatattr '/nowhere'"), "{fat_parent}");
        assert!(fat_parent.contains("sys_immutable"), "{fat_parent}");
        assert!(!fat_parent.contains("lsattr"), "{fat_parent}");

        let fat_steps = locked_steps_for(folder, 2, 0, 2);
        assert!(fat_steps.contains("sudo fatattr -s"), "{fat_steps}");
        assert!(fat_steps.contains("sys_immutable"), "{fat_steps}");
        assert!(!fat_steps.contains("chattr"), "{fat_steps}");

        let fat_folder_msg = locked_folder_message_for(
            "sweep",
            folder,
            scan::LockKind::FatSysImmutable,
            "sweep '/nowhere'",
        );
        assert!(
            fat_folder_msg.contains("sudo fatattr -s"),
            "{fat_folder_msg}"
        );
        assert!(
            fat_folder_msg.contains("fatattr '/nowhere'"),
            "{fat_folder_msg}"
        );
        assert!(fat_folder_msg.contains("sys_immutable"), "{fat_folder_msg}");
        assert!(!fat_folder_msg.contains("lsattr"), "{fat_folder_msg}");
        assert!(!fat_folder_msg.contains("chattr"), "{fat_folder_msg}");

        let parent_step = unlock_parent_step(folder);
        #[cfg(target_os = "linux")]
        {
            assert!(
                parent_step.contains("lsattr -d '/nowhere'"),
                "{parent_step}"
            );
            assert!(!parent_step.contains("lsattr -R"), "{parent_step}");
            let locked_msg = locked_folder_message("stash", folder, "stash '/nowhere'");
            assert!(locked_msg.contains("lsattr -d '/nowhere'"), "{locked_msg}");
            assert!(!locked_msg.contains("lsattr -R"), "{locked_msg}");
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert!(
                parent_step.contains("find '/nowhere' -maxdepth 0 -flags +uchg"),
                "{parent_step}"
            );
        }
        #[cfg(target_os = "linux")]
        {
            let step = locked_steps(folder, 2, 0);
            assert!(step.contains("sudo chattr -i") && step.contains("lsattr -R"));
            assert_eq!(locked_steps(folder, 2, 1), step);
            assert_eq!(locked_steps(folder, 2, 2), step);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let user_only = locked_steps(folder, 2, 0);
            assert!(user_only.contains("nouchg") && !user_only.contains("noschg"));
            let system_only = locked_steps(folder, 2, 2);
            assert!(system_only.contains("noschg") && !system_only.contains("nouchg"));
            let both = locked_steps(folder, 2, 1);
            assert!(both.contains("+uchg") && both.contains("+schg"));
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn parent_lock_advice_names_the_actual_locked_subfolder() {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;

        let dir =
            std::env::temp_dir().join(format!("etude-problems-parent-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let child = sub.join("file.txt");
        std::fs::write(&child, b"x").unwrap();

        let fd = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(etude_core::open_flags::NOFOLLOW_NONBLOCK)
            .open(&sub)
            .unwrap();

        #[cfg(target_os = "macos")]
        let locked = {
            unsafe extern "C" {
                fn fchflags(fd: std::ffi::c_int, flags: u32) -> std::ffi::c_int;
            }
            const UF_IMMUTABLE: u32 = 0x0000_0002;
            assert_eq!(unsafe { fchflags(fd.as_raw_fd(), UF_IMMUTABLE) }, 0);
            true
        };

        #[cfg(target_os = "linux")]
        let locked = {
            use etude_core::linux_iflags::{FS_IMMUTABLE_FL, FS_IOC_GETFLAGS, FS_IOC_SETFLAGS};
            #[cfg(not(any(target_env = "musl", target_os = "android")))]
            type IoctlRequest = core::ffi::c_ulong;
            #[cfg(any(target_env = "musl", target_os = "android"))]
            type IoctlRequest = std::ffi::c_int;
            unsafe extern "C" {
                fn ioctl(fd: std::ffi::c_int, request: IoctlRequest, ...) -> std::ffi::c_int;
            }
            let mut flags: std::ffi::c_int = 0;
            let got = unsafe { ioctl(fd.as_raw_fd(), FS_IOC_GETFLAGS as IoctlRequest, &mut flags) };
            if got == 0 {
                let mut updated = ((flags as u32) | FS_IMMUTABLE_FL) as std::ffi::c_int;
                unsafe {
                    ioctl(
                        fd.as_raw_fd(),
                        FS_IOC_SETFLAGS as IoctlRequest,
                        &mut updated,
                    ) == 0
                }
            } else {
                false
            }
        };

        let advice = if locked {
            let eperm = std::io::Error::from_raw_os_error(1);
            move_denied_advice(&eperm, std::slice::from_ref(&child), &dir)
        } else {
            None
        };

        // Always unlock via the pinned descriptor before asserting.
        #[cfg(target_os = "macos")]
        if locked {
            unsafe extern "C" {
                fn fchflags(fd: std::ffi::c_int, flags: u32) -> std::ffi::c_int;
            }
            let _ = unsafe { fchflags(fd.as_raw_fd(), 0) };
        }
        #[cfg(target_os = "linux")]
        if locked {
            use etude_core::linux_iflags::{FS_IOC_GETFLAGS, FS_IOC_SETFLAGS, LOCK_FLAGS};
            #[cfg(not(any(target_env = "musl", target_os = "android")))]
            type IoctlRequest = core::ffi::c_ulong;
            #[cfg(any(target_env = "musl", target_os = "android"))]
            type IoctlRequest = std::ffi::c_int;
            unsafe extern "C" {
                fn ioctl(fd: std::ffi::c_int, request: IoctlRequest, ...) -> std::ffi::c_int;
            }
            let mut flags: std::ffi::c_int = 0;
            if unsafe { ioctl(fd.as_raw_fd(), FS_IOC_GETFLAGS as IoctlRequest, &mut flags) } == 0 {
                let mut updated = ((flags as u32) & !LOCK_FLAGS) as std::ffi::c_int;
                let _ = unsafe {
                    ioctl(
                        fd.as_raw_fd(),
                        FS_IOC_SETFLAGS as IoctlRequest,
                        &mut updated,
                    )
                };
            }
        }
        drop(fd);
        let _ = std::fs::remove_dir_all(&dir);

        if !locked {
            if std::env::var_os("ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS").is_some() {
                panic!("ETUDE_REQUIRE_LINUX_IMMUTABLE_TESTS is set, but locking subfolder failed");
            }
            return;
        }

        let advice = advice.expect("parent lock advice");
        let quoted_sub = crate::quoted_path(&sub);
        #[cfg(target_os = "linux")]
        {
            assert!(
                advice.contains(&format!("lsattr -d {quoted_sub}")),
                "expected locked subfolder {quoted_sub}, got: {advice}"
            );
            assert!(!advice.contains("lsattr -R"), "{advice}");
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert!(
                advice.contains(&format!("find {quoted_sub} -maxdepth 0 -flags +uchg")),
                "expected locked subfolder {quoted_sub}, got: {advice}"
            );
        }
    }

    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_missing_folder_has_one_answer_and_a_denied_one_does_not_share_it() {
        let folder = Path::new("/o/gone");
        for errno in [2, 20] {
            let problem =
                folder_open_problem("sweep", folder, &std::io::Error::from_raw_os_error(errno));
            assert_eq!(problem.text, "sweep: no folder at /o/gone.");
            assert_eq!((problem.code, problem.exit), (Code::MissingInput, 3));
        }
        let denied = folder_open_problem("stash", folder, &std::io::Error::from_raw_os_error(13));
        assert!(denied.text.contains("permission denied"), "{}", denied.text);
        assert_eq!((denied.code, denied.exit), (Code::PermissionDenied, 3));
    }

    #[test]
    fn a_full_disk_and_a_read_only_disk_get_their_own_code_when_a_plan_cannot_be_saved() {
        let (file, root) = (Path::new("/o/plan"), Path::new("/o/tree"));
        let full = plan_export_problem("sweep", file, root, &std::io::Error::from_raw_os_error(28));
        assert_eq!((full.code, full.exit), (Code::InsufficientSpace, 3));
        assert!(full.text.contains("the disk is full"), "{}", full.text);
        let locked =
            plan_export_problem("stash", file, root, &std::io::Error::from_raw_os_error(30));
        assert_eq!((locked.code, locked.exit), (Code::PermissionDenied, 3));
        assert!(locked.text.contains("read-only"), "{}", locked.text);
    }

    #[test]
    fn the_rule_that_refused_a_folder_is_the_rule_the_words_state() {
        let line = |path: &str| {
            let found = PathBuf::from(path);
            scan_problem(
                "sweep",
                &found,
                &ScanError::RefusedSystemLocation(found.clone()),
            )
        };
        // The platform's own system folders: macOS's /System, Linux's /etc (FHS).
        #[cfg(not(target_os = "linux"))]
        let root = "/System";
        #[cfg(target_os = "linux")]
        let root = "/etc";
        assert!(line(root).contains(&format!("{root} is a system folder")));
        assert!(line(&format!("{root}/x")).contains(&format!("{root}/x is inside {root}")));
        #[cfg(target_os = "macos")]
        {
            assert!(line("/a/Library/b").contains("is inside a folder named Library"));
            assert!(line("/a/Library").contains("is a folder named Library"));
        }
        #[cfg(target_os = "linux")]
        {
            assert!(line("/a/.local/share/Trash/files").contains("is inside the desktop Trash"));
            assert!(line("/a/.local/share/Trash").contains("is the desktop Trash"));
            assert!(
                line("/a/.local/share/Trash/files/Trash").contains("is inside the desktop Trash")
            );
            assert!(
                line("/mnt/usb/.Trash-1000/files/.Trash-1000")
                    .contains("is inside a folder named .Trash-1000")
            );
            assert!(!line("/a/.local/share/Trash").contains("a folder named Trash"));
            assert!(!line("/a/.local/share/Trash/files").contains("a folder named Trash"));
            assert!(
                line("/mnt/usb/.Trash-1000/files").contains("is inside a folder named .Trash-1000")
            );
            assert!(line("/mnt/usb/.Trash-1000").contains("is a folder named .Trash-1000"));
        }
        assert!(line("/a/node_modules/b").contains("a folder named node_modules"));
    }

    #[test]
    fn control_characters_in_a_typed_name_never_reach_the_terminal() {
        let found = PathBuf::from("/a/x\x1b[31m");
        let text = scan_problem("sweep", &found, &ScanError::RefusedSyncRoot(found.clone()));
        assert!(!text.contains('\x1b'), "{text}");
    }

    #[test]
    fn nothing_the_person_reads_uses_a_bare_os_error() {
        let file = Path::new("/o/plan");
        for code in [1, 2, 5, 13, 20, 21, 28, 30, 62, 63] {
            let error = std::io::Error::from_raw_os_error(code);
            let load = plan_load_problem("sweep", file, &error);
            let export = plan_export_problem("sweep", file, file, &error);
            for text in [load.text, export.text] {
                assert!(!text.contains("os error"), "{text}");
            }
        }
    }
}
