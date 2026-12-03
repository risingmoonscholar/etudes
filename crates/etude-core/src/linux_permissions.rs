use std::fs;

// The fourth Gid is the filesystem gid. Groups holds supplementary gids.
// https://man7.org/linux/man-pages/man5/proc_pid_status.5.html
pub(crate) fn in_file_group(status: &str, gid: u32) -> bool {
    let group = gid.to_string();
    status.lines().any(|line| {
        line.strip_prefix("Gid:")
            .and_then(|ids| ids.split_whitespace().nth(3))
            == Some(group.as_str())
            || line
                .strip_prefix("Groups:")
                .is_some_and(|ids| ids.split_whitespace().any(|gid| gid == group))
    })
}

// Only stage an ownership change when the caller might be able to make it.
// If procfs cannot tell us, attempt the operation and let fchown decide.
// https://man7.org/linux/man-pages/man2/chown.2.html
// https://man7.org/linux/man-pages/man7/capabilities.7.html
// https://github.com/torvalds/linux/blob/v6.14/include/uapi/linux/capability.h
pub(crate) fn may_chown(euid: u32, uid: u32, gid: u32) -> bool {
    if euid == 0 {
        return true;
    }
    let Ok(status) = fs::read_to_string("/proc/thread-self/status") else {
        return true;
    };
    let effective = status
        .lines()
        .find_map(|line| line.strip_prefix("CapEff:"))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok());
    effective.is_none_or(|caps| caps & 1 != 0) || (euid == uid && in_file_group(&status, gid))
}
