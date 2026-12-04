#![cfg(unix)]

use std::path::PathBuf;
use std::process::Command;

#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
use test_tool::keyed_tool;

struct TestDir(PathBuf);

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An archive carrying a symlink is refused outright, and nothing outside is
/// touched.
///
/// This test used to assert that unpack SUCCEEDED on such an archive and
/// merely declined to follow the link while tidying junk. That was the right
/// assertion for a tool that extracted symlinks; it is the wrong one now.
/// Measured before the change: `unpack lone.zip` printed "Checked 2 paths
/// before writing anything" and landed `shortcut -> /etc/passwd` in the
/// target, because a name-only listing cannot see a member's type. The
/// symlink is refused at preflight now, so the guarantee is stronger --
/// nothing is written at all -- and this asserts the stronger thing.
#[test]
fn a_tar_carrying_a_symlink_is_refused_and_touches_nothing() {
    let root =
        std::env::temp_dir().join(format!("unpack-tar-symlink-escape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = TestDir(root);

    let outside = root.0.join("outside");
    std::fs::create_dir(&outside).unwrap();
    let sentinel = outside.join(".DS_Store");
    std::fs::write(&sentinel, b"outside sentinel").unwrap();

    let source = root.0.join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("ordinary.txt"), b"ordinary").unwrap();
    std::os::unix::fs::symlink(&outside, source.join("outside-link")).unwrap();

    let archive = root.0.join("input.tar");
    let tar = Command::new("tar")
        .arg("-cf")
        .arg(&archive)
        .arg("-C")
        .arg(&source)
        .arg(".")
        .status()
        .unwrap();
    assert!(tar.success(), "tar failed with {tar}");

    let dest = root.0.join("target");
    let unpack = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .arg("--into")
        .arg(&dest)
        .output()
        .unwrap();

    // Refused, exit 2, naming the member and offering a recourse.
    assert_eq!(
        unpack.status.code(),
        Some(2),
        "an archive with a symlink was not refused: {}",
        String::from_utf8_lossy(&unpack.stderr)
    );
    let msg = String::from_utf8_lossy(&unpack.stderr).to_string();
    assert!(
        msg.contains("symlink"),
        "the refusal does not name the kind: {msg}"
    );
    assert!(
        msg.contains("outside-link"),
        "the refusal does not name the member: {msg}"
    );
    assert!(
        msg.contains("--list"),
        "the refusal offers no recourse: {msg}"
    );

    // Nothing written, and nothing outside disturbed.
    assert!(
        !dest.exists(),
        "a refused archive still created its destination"
    );
    assert!(sentinel.exists());
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"outside sentinel");
}

/// ZIP has no extractor-level symlink backstop, so its type-listing preflight
/// must reject the link before `unzip` is ever invoked.
#[test]
fn a_zip_carrying_a_symlink_is_refused_and_touches_nothing() {
    let root =
        std::env::temp_dir().join(format!("unpack-zip-symlink-escape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = TestDir(root);

    let outside = root.0.join("outside");
    std::fs::create_dir(&outside).unwrap();
    let sentinel = outside.join(".DS_Store");
    std::fs::write(&sentinel, b"outside sentinel").unwrap();

    let source = root.0.join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("ordinary.txt"), b"ordinary").unwrap();
    std::os::unix::fs::symlink(&outside, source.join("outside-link")).unwrap();

    let archive = root.0.join("input.zip");
    let zip = match Command::new("zip")
        .arg("-y")
        .arg(&archive)
        .arg("ordinary.txt")
        .arg("outside-link")
        .current_dir(&source)
        .status()
    {
        Ok(status) => status,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            panic!(
                "zip test fixture requires `zip` — install zip \
                 (for example: apt install zip, apk add zip, or dnf install zip)"
            );
        }
        Err(err) => panic!("zip failed to start: {err}"),
    };
    assert!(zip.success(), "zip failed with {zip}");

    let dest = root.0.join("target");
    let unpack = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .arg("--into")
        .arg(&dest)
        .output()
        .unwrap();

    assert_eq!(
        unpack.status.code(),
        Some(2),
        "a ZIP with a symlink was not refused: {}",
        String::from_utf8_lossy(&unpack.stderr)
    );
    let msg = String::from_utf8_lossy(&unpack.stderr).to_string();
    assert!(
        msg.contains("symlink"),
        "the refusal does not name the kind: {msg}"
    );
    assert!(
        msg.contains("outside-link"),
        "the refusal does not name the member: {msg}"
    );
    assert!(
        msg.contains("--list"),
        "the refusal offers no recourse: {msg}"
    );
    assert!(
        !dest.exists(),
        "a refused archive still created its destination"
    );
    assert!(sentinel.exists());
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"outside sentinel");
}

/// The ZIP plain and typed listings use different display formats.  This is
/// the ordinary case that proves their rows still line up before extraction.
#[test]
fn a_benign_zip_with_directory_spaced_and_non_ascii_names_extracts() {
    let root = std::env::temp_dir().join(format!("unpack-zip-benign-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = TestDir(root);

    let source = root.0.join("source");
    let nested = source.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join(" spaced  name.txt"), b"nested").unwrap();
    std::fs::write(source.join("café.txt"), b"utf8").unwrap();
    std::fs::write(source.join("literal -> arrow.txt"), b"arrow").unwrap();

    let archive = root.0.join("input.zip");
    let zip = match Command::new("zip")
        .args(["-r", "-q"])
        .arg(&archive)
        .arg("nested")
        .arg("café.txt")
        .arg("literal -> arrow.txt")
        .current_dir(&source)
        .status()
    {
        Ok(status) => status,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            panic!(
                "zip test fixture requires `zip` — install zip \
                 (for example: apt install zip, apk add zip, or dnf install zip)"
            );
        }
        Err(err) => panic!("zip failed to start: {err}"),
    };
    assert!(zip.success(), "zip failed with {zip}");

    let dest = root.0.join("target");
    let unpack = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .arg("--into")
        .arg(&dest)
        .status()
        .unwrap();
    assert!(unpack.success(), "benign ZIP was refused: {unpack}");
    let found = |name: &str| read_or_show_tree(&dest, name);
    assert_eq!(found("nested/ spaced  name.txt"), b"nested");
    assert_eq!(found("café.txt"), b"utf8");
    assert_eq!(found("literal -> arrow.txt"), b"arrow");
}

/// The bytes of `name` under `dest`, or a failure that lists what was
/// extracted, so a name the extractor rewrote is visible in the message.
fn read_or_show_tree(dest: &std::path::Path, name: &str) -> Vec<u8> {
    std::fs::read(dest.join(name)).unwrap_or_else(|error| {
        let mut seen = Vec::new();
        let mut stack = vec![dest.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = entry.path();
                seen.push(format!("{:?}", path.strip_prefix(dest).unwrap_or(&path)));
                if path.is_dir() {
                    stack.push(path);
                }
            }
        }
        seen.sort();
        panic!("{name:?}: {error}; extracted: {seen:?}")
    })
}

/// One stored member of a [`raw_zip`].
struct Member<'a> {
    name: &'a [u8],
    /// General purpose flags: 0x800 marks the name UTF-8.
    flags: u16,
    /// The host that made it, the high byte of "version made by": 0 MS-DOS
    /// (FAT), 3 Unix.
    host: u8,
    /// Whether it carries the 9-byte UT extra field Info-ZIP `zip` 3.0 writes.
    extra: bool,
    /// The UTF-8 name of an Info-ZIP Unicode Path extra field (0x7075), after
    /// the UT field when there is one.
    unicode_path: Option<&'a str>,
    data: &'a [u8],
}

/// A ZIP written byte by byte. Info-ZIP UnZip 6.0 converts a name marked
/// UTF-8 to the local character set only while it reads the member's extra
/// field (`fileio.c` lines 2337-2380 in Ubuntu's 6.0-29ubuntu1), and Ubuntu's
/// iconv patch converts names from DOS, OS/2 and NTFS hosts by code page
/// (`unix/unix.c`), so both the host and the extra field are chosen per
/// member.
fn raw_zip(members: &[Member]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    let ut: &[u8] = &[0x55, 0x54, 0x05, 0x00, 0x03, 0x00, 0x00, 0x00, 0x60];
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for &Member {
        name,
        flags,
        host,
        extra,
        unicode_path,
        data,
    } in members
    {
        let mut fields = if extra { ut.to_vec() } else { Vec::new() };
        if let Some(path) = unicode_path {
            // APPNOTE 4.6.9: version 1, the CRC-32 of the standard name, then
            // the UTF-8 name.
            fields.extend(0x7075u16.to_le_bytes());
            fields.extend(u16::try_from(5 + path.len()).unwrap().to_le_bytes());
            fields.push(1);
            fields.extend(crc32(name).to_le_bytes());
            fields.extend(path.as_bytes());
        }
        let ut = fields.as_slice();
        let offset = u32::try_from(out.len()).unwrap();
        let (crc, size) = (crc32(data), u32::try_from(data.len()).unwrap());
        let name_len = u16::try_from(name.len()).unwrap();
        let extra_len = u16::try_from(ut.len()).unwrap();
        out.extend(0x0403_4b50u32.to_le_bytes());
        for half in [20u16, flags, 0, 0, 0x21] {
            out.extend(half.to_le_bytes());
        }
        for word in [crc, size, size] {
            out.extend(word.to_le_bytes());
        }
        out.extend(name_len.to_le_bytes());
        out.extend(extra_len.to_le_bytes());
        out.extend(name);
        out.extend(ut);
        out.extend(data);
        central.extend(0x0201_4b50u32.to_le_bytes());
        for half in [u16::from(host) << 8 | 0x1e, 20, flags, 0, 0, 0x21] {
            central.extend(half.to_le_bytes());
        }
        for word in [crc, size, size] {
            central.extend(word.to_le_bytes());
        }
        for half in [name_len, extra_len, 0, 0, 0] {
            central.extend(half.to_le_bytes());
        }
        // A regular file, mode 644, with the DOS archive bit. ZipInfo shows a
        // DOS host's Unix mode only when the high half is set.
        central.extend(((0o100_644u32 << 16) | 0x20).to_le_bytes());
        central.extend(offset.to_le_bytes());
        central.extend(name);
        central.extend(ut);
    }
    let count = u16::try_from(members.len()).unwrap();
    let start = u32::try_from(out.len()).unwrap();
    let length = u32::try_from(central.len()).unwrap();
    out.extend(central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    for half in [0u16, 0, count, count] {
        out.extend(half.to_le_bytes());
    }
    out.extend(length.to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

/// Names keep their stored bytes. Without `-UU`, Ubuntu's UnZip 6.0-29ubuntu1
/// in `C` wrote a Unix member marked UTF-8, `café.txt`, as `caf#U00e9.txt` and
/// its own listing agreed, so the audit passed and the file had the wrong name
/// (Debian's 6.0-29+deb13u1 also wrote `music #L01f3b5.txt`). In `C.UTF-8`,
/// Ubuntu 22.04's and 24.04's UnZip, whose iconv patch maps a UTF-8 locale to
/// CP866 for DOS names, wrote a DOS member's `café.txt` as `caf├й.txt`.
/// Unmarked Unix names are bytes either way and must stay so.
#[test]
fn utf8_marked_zip_names_extract_with_their_own_bytes() {
    let root = std::env::temp_dir().join(format!("unpack-zip-utf8-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = TestDir(root);
    let archive = root.0.join("names.zip");
    let mut members = vec![
        Member {
            name: "café.txt".as_bytes(),
            flags: 0x800,
            host: 3,
            extra: true,
            unicode_path: None,
            data: b"marked",
        },
        Member {
            name: "music \u{1f3b5}.txt".as_bytes(),
            flags: 0x800,
            host: 3,
            extra: true,
            unicode_path: None,
            data: b"astral",
        },
        Member {
            name: "plain é.txt".as_bytes(),
            flags: 0,
            host: 3,
            extra: true,
            unicode_path: None,
            data: b"unmarked",
        },
        // A UTF-8 name only in a Unicode Path field. `-UU` ignores that field,
        // as macOS `unzip`, built without UNICODE_SUPPORT, always does, so the
        // standard name is the one listed and written. Without `-UU`, in `C`,
        // UnZip took the field's name and wrote `caf#U00e9.txt`.
        Member {
            name: b"cafe path.txt",
            flags: 0,
            host: 3,
            extra: true,
            unicode_path: Some("café path.txt"),
            data: b"unicode path",
        },
    ];
    // A DOS member marked UTF-8, with and without an extra field: only where
    // unzip carries Ubuntu's iconv patch, which `unzip -h` shows as its
    // `-O CHARSET` option. Elsewhere UnZip maps DOS names through its own
    // tables whatever the locale or options (Debian 13 writes this `café` as
    // `caf+®`), which unpack does not change.
    let iconv_patch = Command::new("unzip")
        .arg("-h")
        .output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains("-O CHARSET"));
    if iconv_patch {
        members.push(Member {
            name: "windows é.txt".as_bytes(),
            flags: 0x800,
            host: 0,
            extra: false,
            unicode_path: None,
            data: b"dos",
        });
        members.push(Member {
            name: "windows extra é.txt".as_bytes(),
            flags: 0x800,
            host: 0,
            extra: true,
            unicode_path: None,
            data: b"dos extra",
        });
    }
    std::fs::write(&archive, raw_zip(&members)).unwrap();

    let dest = root.0.join("target");
    let unpack = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .arg("--into")
        .arg(&dest)
        .output()
        .unwrap();
    assert!(
        unpack.status.success(),
        "{}",
        String::from_utf8_lossy(&unpack.stderr)
    );
    assert_eq!(read_or_show_tree(&dest, "café.txt"), b"marked");
    assert_eq!(read_or_show_tree(&dest, "music \u{1f3b5}.txt"), b"astral");
    assert_eq!(read_or_show_tree(&dest, "plain é.txt"), b"unmarked");
    assert_eq!(read_or_show_tree(&dest, "cafe path.txt"), b"unicode path");
    if iconv_patch {
        assert_eq!(read_or_show_tree(&dest, "windows é.txt"), b"dos");
        assert_eq!(
            read_or_show_tree(&dest, "windows extra é.txt"),
            b"dos extra"
        );
    }
}

#[test]
fn a_benign_tar_gz_reports_the_visible_entry_count_as_checked() {
    let root = std::env::temp_dir().join(format!("unpack-targz-count-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = TestDir(root);

    let source = root.0.join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("ordinary.txt"), b"ordinary").unwrap();
    let archive = root.0.join("input.tar.gz");
    let tar = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&source)
        .arg(".")
        .status()
        .unwrap();
    assert!(tar.success(), "tar failed with {tar}");

    let dest = root.0.join("target");
    let unpack = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .arg("--into")
        .arg(&dest)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        unpack.status.success(),
        "benign tar.gz failed: {:?}",
        unpack
    );
    let stdout = String::from_utf8_lossy(&unpack.stdout);
    assert!(
        stdout.contains("\"entries\":2"),
        "unexpected listing count: {stdout}"
    );
    assert!(
        stdout.contains("\"paths_checked\":2"),
        "type count diverged: {stdout}"
    );
}

/// BSD tar changes old timestamps from `Aug 31 18:50` to `Jan  1  2024`.
/// The typed preflight must still reach the member rather than refusing a
/// harmless archive simply because its timestamp has crossed that boundary.
#[test]
fn a_benign_tar_with_an_old_timestamp_extracts() {
    let root = std::env::temp_dir().join(format!("unpack-old-tar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = TestDir(root);

    let source = root.0.join("source");
    std::fs::create_dir(&source).unwrap();
    let member = source.join("old file -> literal.txt");
    std::fs::write(&member, b"old").unwrap();
    let touch = Command::new("touch")
        .args(["-t", "202401010101"])
        .arg(&member)
        .status()
        .unwrap();
    assert!(touch.success(), "touch failed with {touch}");

    let archive = root.0.join("input.tar");
    let tar = Command::new("tar")
        .arg("-cf")
        .arg(&archive)
        .arg("-C")
        .arg(&source)
        .arg("old file -> literal.txt")
        .status()
        .unwrap();
    assert!(tar.success(), "tar failed with {tar}");

    let dest = root.0.join("target");
    let unpack = keyed_tool(env!("CARGO_BIN_EXE_unpack"))
        .arg(&archive)
        .arg("--into")
        .arg(&dest)
        .status()
        .unwrap();
    assert!(unpack.success(), "old benign tar was refused: {unpack}");
    assert_eq!(
        std::fs::read(dest.join("old file -> literal.txt")).unwrap(),
        b"old"
    );
}
