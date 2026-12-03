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
