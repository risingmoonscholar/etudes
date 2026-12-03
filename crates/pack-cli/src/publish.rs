//! Writing beside a destination, then publishing without replacing anything.
//!
//! The bytes go to a private `0600` file created with `O_CREAT | O_EXCL` in
//! the destination's folder, are flushed with `fsync`, and only then take the
//! destination's name by exclusive rename on macOS and Linux. This refuses
//! an existing destination atomically. Publication uses `link` then `unlink` where that
//! is unsupported, since `link` refuses an existing name too. A destination
//! that appears in the meantime is never replaced. Until publication the
//! temporary file is removed on every failure, panics included.

use std::fs::File;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// A private file beside the destination, removed when dropped unless
/// published.
pub struct Temp {
    pub path: PathBuf,
    pub file: Option<File>,
    armed: bool,
}

impl Drop for Temp {
    fn drop(&mut self) {
        self.file.take();
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Temp {
    /// Create `.NAME.pack-NONCE.partial` beside `dest`.
    pub fn beside(dest: &Path) -> std::io::Result<Temp> {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let parent = parent_of(dest);
        let mut last = None;
        for _ in 0..64 {
            let mut nonce = [0u8; 8];
            etude_core::scan::observe_read(
                "os_random_bytes",
                File::open("/dev/urandom").and_then(|mut random| random.read_exact(&mut nonce)),
            )?;
            let mut name = vec![b'.'];
            name.extend_from_slice(dest.file_name().unwrap_or_default().as_bytes());
            name.extend_from_slice(b".pack-");
            for byte in nonce {
                name.extend_from_slice(format!("{byte:02x}").as_bytes());
            }
            name.extend_from_slice(b".partial");
            let path = parent.join(std::ffi::OsString::from_vec(name));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(O_NOFOLLOW)
                .open(&path)
            {
                Ok(file) => {
                    return Ok(Temp {
                        path,
                        file: Some(file),
                        armed: true,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    last = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last.unwrap_or_else(|| std::io::Error::other("no free temporary name")))
    }

    /// Flush the bytes to disk, then give them the destination's name, never
    /// replacing it. On success the temporary name is gone.
    pub fn publish(mut self, dest: &Path) -> Result<(), PublishError> {
        if let Some(file) = self.file.take() {
            file.sync_all().map_err(PublishError::Io)?;
        }
        publish_no_replace(&self.path, dest)?;
        self.armed = false;
        if let Ok(folder) = File::open(parent_of(dest)) {
            let _ = folder.sync_all();
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum PublishError {
    Exists,
    Io(std::io::Error),
}

use etude_core::open_flags::O_NOFOLLOW;

/// Flags for opening a file pack reads: never through a symlink.
pub const fn nofollow() -> i32 {
    O_NOFOLLOW
}

pub fn parent_of(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn publish_no_replace(from: &Path, to: &Path) -> Result<(), PublishError> {
    publish_with(from, to, rename_excl)
}

fn publish_with(
    from: &Path,
    to: &Path,
    rename: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), PublishError> {
    let _rename_error = match rename(from, to) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(PublishError::Exists);
        }
        Err(error) if !unsupported(&error) => return Err(PublishError::Io(error)),
        Err(error) => error,
    };
    // link refuses an existing destination, including in the Linux fallback.
    // https://man7.org/linux/man-pages/man2/link.2.html
    match std::fs::hard_link(from, to) {
        Ok(()) => {
            let _ = std::fs::remove_file(from);
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(PublishError::Exists)
        }
        Err(error) => {
            #[cfg(target_os = "linux")]
            let error = etude_core::linux_rename::link_error(_rename_error, error);
            Err(PublishError::Io(error))
        }
    }
}

/// ENOTSUP, EINVAL or ENOSYS: this volume or system cannot rename
/// exclusively, so the link fallback runs.
#[cfg(not(target_os = "linux"))]
fn unsupported(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::Unsupported
        || (cfg!(target_os = "macos") && matches!(error.raw_os_error(), Some(45 | 22 | 78)))
}

#[cfg(target_os = "macos")]
fn rename_excl(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    unsafe extern "C" {
        fn renamex_np(
            from: *const std::ffi::c_char,
            to: *const std::ffi::c_char,
            flags: u32,
        ) -> i32;
    }
    // SAFETY: both pointers are live NUL-terminated paths. RENAME_EXCL (4)
    // makes macOS refuse an existing destination atomically.
    if unsafe { renamex_np(from.as_ptr(), to.as_ptr(), 4) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
use etude_core::linux_rename::{may_link as unsupported, no_replace as rename_excl};

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn rename_excl(_from: &Path, _to: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pack-publish-{name}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_temporary_file_is_private_and_published_without_replacing() {
        let dir = scratch("publish");
        let dest = dir.join("out.tar");
        let mut temp = Temp::beside(&dest).unwrap();
        let mode = std::fs::metadata(&temp.path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        temp.file.as_mut().unwrap().write_all(b"bytes").unwrap();
        let temp_path = temp.path.clone();
        temp.publish(&dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"bytes");
        assert!(!temp_path.exists());

        let mut again = Temp::beside(&dest).unwrap();
        again.file.as_mut().unwrap().write_all(b"other").unwrap();
        let again_path = again.path.clone();
        assert!(matches!(again.publish(&dest), Err(PublishError::Exists)));
        assert_eq!(std::fs::read(&dest).unwrap(), b"bytes");
        assert!(
            !again_path.exists(),
            "a refused publish removes its temporary file"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn linux_publication_renames_and_uses_the_link_fallback_only_when_needed() {
        let dir = scratch("linux-rename");
        let from = dir.join("from");
        let to = dir.join("to");
        // A directory cannot be hard-linked. A successful publish through
        // the production entry point witnesses the exclusive rename itself.
        // https://man7.org/linux/man-pages/man2/link.2.html
        std::fs::create_dir(&from).unwrap();
        publish_no_replace(&from, &to).unwrap();
        std::fs::remove_dir(&to).unwrap();
        std::fs::write(&from, b"first").unwrap();
        // ENOSYS and EINVAL come from the Linux UAPI errno headers.
        // https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno.h
        // https://github.com/torvalds/linux/blob/v6.14/include/uapi/asm-generic/errno-base.h
        let unavailable = |_: &Path, _: &Path| Err(std::io::Error::from_raw_os_error(38));
        publish_with(&from, &to, unavailable).unwrap();
        std::fs::write(&from, b"second").unwrap();
        assert!(matches!(
            publish_with(&from, &to, unavailable),
            Err(PublishError::Exists)
        ));
        assert_eq!(std::fs::read(&to).unwrap(), b"first");

        std::fs::remove_file(&from).unwrap();
        std::fs::create_dir(&from).unwrap();
        assert!(
            matches!(publish_with(&from, &dir.join("free"), |_, _| Err(std::io::Error::from_raw_os_error(22))),
            Err(PublishError::Io(e)) if e.raw_os_error() == Some(22))
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_dropped_temporary_file_is_removed() {
        let dir = scratch("drop");
        let temp = Temp::beside(&dir.join("x.tar.gz")).unwrap();
        let path = temp.path.clone();
        assert!(path.exists());
        drop(temp);
        assert!(!path.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_link_fallback_also_refuses_an_existing_name() {
        let dir = scratch("link");
        let from = dir.join("from");
        let to = dir.join("to");
        std::fs::write(&from, b"new").unwrap();
        std::fs::write(&to, b"old").unwrap();
        assert!(std::fs::hard_link(&from, &to).is_err());
        assert_eq!(std::fs::read(&to).unwrap(), b"old");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
