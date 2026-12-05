//! Journal encryption (M7).
//!
//! Isolated in its own crate so that `etude-core` (the classification engine)
//! keeps **zero dependencies**. The no-network claim is about the engine, and
//! keeping the engine dependency-free is what makes that claim cheap to check.
//!
//! # Design
//!
//! - XChaCha20-Poly1305 from RustCrypto. Not hand-rolled; a hand-rolled cipher
//!   in a privacy tool would be a worse bug than no cipher at all.
//! - A 256-bit key comes from, in order: **ETUDE_JOURNAL_KEY**, a local
//!   `journal.key` file in the state directory, or the login keychain. On a
//!   machine with no reachable keychain (headless, SSH, CI) and no undo
//!   records yet, the first run mints `journal.key` (mode 0600) instead of
//!   refusing. With undo records already present it refuses rather than mint
//!   a second key that would strand them.
//! - The key reaches `security` over **stdin**, never `argv`, because process
//!   arguments are readable with `ps`.
//! - A fresh random 192-bit nonce per write. XChaCha's nonce is large enough
//!   that random generation is safe without a counter.
//! - The plaintext is padded to a 4 KiB boundary before sealing, so ciphertext
//!   length reveals only which 4 KiB bucket the plaintext falls in, not its
//!   exact size.

use chacha20poly1305::aead::rand_core::RngCore;
use chacha20poly1305::aead::{Aead, KeyInit, OsRng};
use chacha20poly1305::{AeadCore, Key, XChaCha20Poly1305, XNonce};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The name the journal key has in the login keychain, as Keychain Access shows it.
pub const SERVICE: &str = "sweep-journal-key";
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const ACCOUNT: &str = "sweep";
const MAGIC: &[u8] = b"SWEEPJ1\0";
const PAD_TO: usize = 4096;
// Absolute path on purpose. A bare `security` resolves via PATH; an
// attacker-controlled binary earlier on PATH would then receive the 256-bit
// journal key on stdin from store_key. Do not tidy this back to a PATH lookup.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const SECURITY_BIN: &str = "/usr/bin/security";
/// The local key file's name inside the state directory.
pub const KEY_FILE: &str = "journal.key";
// A well-formed key file is 64 hex digits and a newline. Anything much longer
// is not a key file, and reading it whole would be a way to exhaust memory.
const KEY_FILE_MAX: u64 = 256;

#[derive(Debug)]
pub enum KeepError {
    MissingStateFolder(etude_core::journal::MissingStateFolder),
    Keychain(String),
    SuppliedKey,
    Crypto(&'static str),
    Malformed(&'static str),
    /// The local `journal.key` exists but cannot be trusted or read.
    KeyFile(String),
    /// The keychain cannot be reached, there is no local key file, and undo
    /// records already exist: a new key would strand them.
    SplitBrain {
        dir: PathBuf,
        keychain: String,
    },
}

impl std::fmt::Display for KeepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeepError::MissingStateFolder(e) => e.fmt(f),
            KeepError::SuppliedKey => write!(
                f,
                "ETUDE_JOURNAL_KEY must contain exactly 64 ASCII hex digits (32 random bytes)"
            ),
            KeepError::Keychain(m) => write!(f, "the login keychain {m}"),
            // Never distinguish "wrong key" from "tampered" to a caller that
            // might print it; both mean the same thing operationally.
            KeepError::Crypto(m) => write!(f, "cannot decrypt journal: {m}"),
            KeepError::Malformed(m) => write!(f, "journal malformed: {m}"),
            KeepError::KeyFile(m) => write!(f, "{m}"),
            KeepError::SplitBrain { dir, keychain } if keychain.is_empty() => write!(
                f,
                "{} already holds undo records, but {} is missing; a new key would strand them, \
                 so none was made. Restore {} (mode 0600, readable only by you) or set ETUDE_JOURNAL_KEY",
                dir.display(),
                dir.join(KEY_FILE).display(),
                dir.join(KEY_FILE).display()
            ),
            KeepError::SplitBrain { dir, keychain } => write!(
                f,
                "the login keychain {keychain}, and {} already holds undo records sealed with a key \
                 this machine cannot reach; a new key would strand them, so none was made. \
                 Restore {} or reach the keychain that holds the key",
                dir.display(),
                dir.join(KEY_FILE).display()
            ),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

use etude_core::journal::state_dir;

/// A journal sealer over one key, for the tools that only write a record.
pub struct Keyed(pub [u8; 32]);

impl etude_core::journal::Sealer for Keyed {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        seal(&self.0, plaintext).map_err(|_| "could not seal the journal")
    }
    fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, &'static str> {
        open(&self.0, sealed).map_err(|_| "wrong key or the journal was altered")
    }
}

/// Read the key, creating one on first use.
///
/// Precedence: `ETUDE_JOURNAL_KEY`, then `journal.key` in the state
/// directory, then the login keychain. When the keychain cannot be used and
/// the state directory holds no undo records, a local `journal.key` is made.
pub fn key() -> Result<[u8; 32], KeepError> {
    key_noting(|_| {})
}

/// [`key`], calling `created` with the path of a `journal.key` this call
/// made. The stderr line is printed either way; `created` lets a tool put
/// the same fact in its structured result.
pub fn key_noting(created: impl FnOnce(&Path)) -> Result<[u8; 32], KeepError> {
    #[cfg(target_os = "macos")]
    {
        key_from(std::env::var("ETUDE_JOURNAL_KEY"), || {
            stored_key(
                &state_dir().map_err(KeepError::MissingStateFolder)?,
                keychain_key,
                |path| {
                    eprintln!(
                        "etudes: created local journal key at {} (0600)",
                        etude_core::shown_text(&path.to_string_lossy())
                    );
                    created(path);
                },
            )
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        // On Linux there is no macOS login keychain; keys live in the mode-0600
        // journal.key file in the state directory (or ETUDE_JOURNAL_KEY). Never
        // attempt to execute /usr/bin/security here.
        key_from(std::env::var("ETUDE_JOURNAL_KEY"), || {
            stored_key(
                &state_dir().map_err(KeepError::MissingStateFolder)?,
                || Err(KeepError::Keychain(String::new())),
                |path| {
                    eprintln!(
                        "etudes: created journal key at {} (mode 0600, readable only by you)",
                        etude_core::shown_text(&path.to_string_lossy())
                    );
                    created(path);
                },
            )
        })
    }
}

/// Read a supplied or existing key without creating a key file or keychain item.
///
/// Read-only journal lookups must use this path rather than `key()`: an
/// absent key is reported as `Ok(None)` and leaves both stores untouched.
pub fn key_if_present() -> Result<Option<[u8; 32]>, KeepError> {
    #[cfg(target_os = "macos")]
    {
        key_if_present_from(std::env::var("ETUDE_JOURNAL_KEY"), || {
            existing_key(
                &state_dir().map_err(KeepError::MissingStateFolder)?,
                read_key,
            )
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        key_if_present_from(std::env::var("ETUDE_JOURNAL_KEY"), || {
            existing_key(&state_dir().map_err(KeepError::MissingStateFolder)?, || {
                Ok(None)
            })
        })
    }
}

/// The local key file, if there is one, else whatever the keychain holds.
fn existing_key(
    dir: &Path,
    keychain: impl FnOnce() -> Result<Option<[u8; 32]>, KeepError>,
) -> Result<Option<[u8; 32]>, KeepError> {
    match read_key_file(dir)? {
        Some(key) => Ok(Some(key)),
        None => keychain(),
    }
}

/// The key for `dir` when none was supplied, minting a local one only when
/// that cannot strand an existing undo record.
fn stored_key(
    dir: &Path,
    keychain: impl FnOnce() -> Result<[u8; 32], KeepError>,
    created: impl FnOnce(&Path),
) -> Result<[u8; 32], KeepError> {
    if let Some(key) = read_key_file(dir)? {
        return Ok(key);
    }
    let reason = match keychain() {
        Ok(key) => return Ok(key),
        // Only a keychain that cannot be used falls back. A randomness
        // failure would fail the same way for the file.
        Err(KeepError::Keychain(reason)) => reason,
        Err(other) => return Err(other),
    };
    if has_journals(dir)? {
        return Err(KeepError::SplitBrain {
            dir: dir.to_path_buf(),
            keychain: reason,
        });
    }
    let (key, made) = create_key_file(dir)?;
    if made {
        created(&dir.join(KEY_FILE));
    }
    Ok(key)
}

fn key_file_error(path: &Path, what: &str) -> KeepError {
    KeepError::KeyFile(format!("the key file {} {what}", path.display()))
}

/// Read `dir/journal.key`. `Ok(None)` only when it does not exist; a key
/// file that is there but cannot be trusted is an error, never a fallback.
fn read_key_file(dir: &Path) -> Result<Option<[u8; 32]>, KeepError> {
    let path = dir.join(KEY_FILE);
    let before = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(key_file_error(
                &path,
                &format!("could not be read: {}", plain(&e)),
            ));
        }
    };
    if before.file_type().is_symlink() {
        return Err(key_file_error(
            &path,
            "is a symbolic link; replace it with the key itself",
        ));
    }
    if !before.file_type().is_file() {
        return Err(key_file_error(&path, "is not a regular file"));
    }
    check_private(&path, &before)?;
    // A same-user swap to a symlink or FIFO between the check above and this
    // open must neither be followed nor block: O_NOFOLLOW | O_NONBLOCK. The
    // identity check below then refuses whatever was opened instead.
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    options.custom_flags(etude_core::open_flags::NOFOLLOW_NONBLOCK);
    let mut file = options
        .open(&path)
        .map_err(|e| key_file_error(&path, &format!("could not be read: {}", plain(&e))))?;
    // The name could have been swapped between the check and the open; the
    // file actually opened must be the one that was checked.
    let opened = file
        .metadata()
        .map_err(|e| key_file_error(&path, &format!("could not be read: {}", plain(&e))))?;
    if opened.dev() != before.dev() || opened.ino() != before.ino() {
        return Err(key_file_error(&path, "changed while it was being read"));
    }
    check_private(&path, &opened)?;
    let mut text = String::new();
    (&mut file)
        .take(KEY_FILE_MAX + 1)
        .read_to_string(&mut text)
        .map_err(|_| key_file_error(&path, "is not 64 hex digits"))?;
    if text.len() as u64 > KEY_FILE_MAX {
        return Err(key_file_error(&path, "is not 64 hex digits"));
    }
    supplied_key(text.trim_end_matches(|c: char| c.is_ascii_whitespace()))
        .map(Some)
        .map_err(|_| key_file_error(&path, "is not 64 hex digits"))
}

/// A key anyone else on the machine can read is not a secret.
fn check_private(path: &Path, meta: &std::fs::Metadata) -> Result<(), KeepError> {
    let mode = meta.mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(key_file_error(
            path,
            &format!("has mode {mode:04o}; others can read it. Run chmod 600 on it"),
        ));
    }
    Ok(())
}

/// Whether `dir` already holds an undo record (or one being written).
/// An unreadable directory says nothing, so it counts as holding some.
fn has_journals(dir: &Path) -> Result<bool, KeepError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => {
            return Err(KeepError::KeyFile(format!(
                "{} could not be listed to check for undo records: {}",
                dir.display(),
                plain(&e)
            )));
        }
    };
    for entry in entries {
        let entry = entry.map_err(|e| {
            KeepError::KeyFile(format!(
                "{} could not be listed to check for undo records: {}",
                dir.display(),
                plain(&e)
            ))
        })?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".journal") || name.ends_with(".journal.tmp") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Mint `dir/journal.key`. Returns the key, and whether this call made it
/// (false when another process made it first; that key is used instead).
///
/// The key is written in full to a private temporary file opened with
/// `O_CREAT | O_EXCL`, then hard-linked into place. The link fails if the
/// name exists, so a reader never sees a half-written key and two
/// concurrent first runs cannot each mint their own.
fn create_key_file(dir: &Path) -> Result<([u8; 32], bool), KeepError> {
    let path = dir.join(KEY_FILE);
    let failed = |what: &str, e: &std::io::Error| {
        key_file_error(
            &path,
            &format!("could not be created: {what}: {}", plain(e)),
        )
    };
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| failed("the state directory could not be made", &e))?;

    let mut fresh = [0u8; 32];
    getrandom_fill(&mut fresh)?;
    let mut tag = [0u8; 8];
    getrandom_fill(&mut tag)?;
    let tmp = dir.join(format!(".{KEY_FILE}.{}.tmp", hex(&tag)));
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        writeln!(file, "{}", hex(&fresh))?;
        file.sync_all()
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(&tmp);
        return Err(failed("the key could not be written", &e));
    }
    let linked = std::fs::hard_link(&tmp, &path);
    let _ = std::fs::remove_file(&tmp);
    let made = match linked {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(e) => return Err(failed("the key could not be put in place", &e)),
    };
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    // Read back rather than trusting the write, as for the keychain: a key
    // that cannot be read again seals journals nobody can open.
    match read_key_file(dir)? {
        Some(key) if !made || key == fresh => Ok((key, made)),
        _ => Err(key_file_error(
            &path,
            "would not read back the key just written",
        )),
    }
}

fn key_if_present_from(
    supplied: Result<String, std::env::VarError>,
    existing_key: impl FnOnce() -> Result<Option<[u8; 32]>, KeepError>,
) -> Result<Option<[u8; 32]>, KeepError> {
    match supplied {
        Ok(value) => supplied_key(&value).map(Some),
        Err(std::env::VarError::NotUnicode(_)) => Err(KeepError::SuppliedKey),
        Err(std::env::VarError::NotPresent) => existing_key(),
    }
}

fn key_from(
    supplied: Result<String, std::env::VarError>,
    keychain: impl FnOnce() -> Result<[u8; 32], KeepError>,
) -> Result<[u8; 32], KeepError> {
    match supplied {
        Ok(value) => supplied_key(&value),
        Err(std::env::VarError::NotUnicode(_)) => Err(KeepError::SuppliedKey),
        Err(std::env::VarError::NotPresent) => keychain(),
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn keychain_key() -> Result<[u8; 32], KeepError> {
    if let Some(k) = read_key()? {
        return Ok(k);
    }
    let mut fresh = [0u8; 32];
    getrandom_fill(&mut fresh)?;
    store_key(&fresh)?;
    // Read back rather than trusting the write: a key we cannot retrieve would
    // produce a journal nobody can ever decrypt, including the owner.
    match read_key()? {
        Some(k) if k == fresh => Ok(k),
        _ => Err(KeepError::Keychain(
            "would not read back the journal key it just saved".into(),
        )),
    }
}

// Validate bytes before slicing: non-ASCII hex must refuse, never panic.
fn supplied_key(value: &str) -> Result<[u8; 32], KeepError> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(KeepError::SuppliedKey);
    }
    unhex(value)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(KeepError::SuppliedKey)
}

fn getrandom_fill(buf: &mut [u8]) -> Result<(), KeepError> {
    // OsRng draws from the OS CSPRNG. `try_fill_bytes` rather than
    // `fill_bytes` so an entropy failure surfaces instead of panicking.
    OsRng
        .try_fill_bytes(buf)
        .map_err(|_| KeepError::Crypto("no secure randomness available"))
}

/// Said, on stderr, when a test build is about to reach the login keychain.
pub const TEST_KEYCHAIN_REFUSAL: &str =
    "test build: a tool ran without ETUDE_JOURNAL_KEY; the login keychain is off-limits in tests";

/// True when this is a test build that must never reach the login keychain:
/// a debug build run with ETUDE_TEST_NO_KEYCHAIN set to anything non-empty
/// (.cargo/config.toml sets it for every `cargo test` and `cargo run` here).
/// A release build never compiles the check in, so its behaviour is unchanged.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn keychain_off_limits(flag: Option<std::ffi::OsString>) -> bool {
    #[cfg(debug_assertions)]
    {
        flag.is_some_and(|value| !value.is_empty())
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = flag;
        false
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn security() -> Result<Command, KeepError> {
    // Every keychain call goes through here. In a test build the keychain is
    // off-limits: stop with a distinct failure (exit 101, like a panic) that
    // no test can mistake for an ordinary "no keychain" refusal.
    if keychain_off_limits(std::env::var_os("ETUDE_TEST_NO_KEYCHAIN")) {
        eprintln!("{TEST_KEYCHAIN_REFUSAL}");
        std::process::exit(101);
    }
    // exists() rather than is_file(): /usr/bin/security may be a symlink.
    if !Path::new(SECURITY_BIN).exists() {
        return Err(KeepError::Keychain(
            "cannot be reached: /usr/bin/security is missing".into(),
        ));
    }
    Ok(Command::new(SECURITY_BIN))
}

/// An I/O failure in a person's words, without the system's error number.
fn plain(error: &std::io::Error) -> String {
    let text = error.to_string();
    let text = text.split(" (os error").next().unwrap_or_default();
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn read_key() -> Result<Option<[u8; 32]>, KeepError> {
    let out = security()?
        .args(["find-generic-password", "-a", ACCOUNT, "-s", SERVICE, "-w"])
        .output()
        .map_err(|e| KeepError::Keychain(format!("could not be read: {}", plain(&e))))?;
    if !out.status.success() {
        return read_failure(out.status.code());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let bytes = unhex(&text).ok_or(KeepError::Keychain(
        "holds a journal key that is not hex digits".into(),
    ))?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| KeepError::Keychain("holds a journal key of the wrong length".into()))?;
    Ok(Some(arr))
}

// Only "not found" means first run. Any other failure, such as a locked keychain,
// says nothing about the key: treating it as absent would make a fresh key, and
// the `-U` in store_key would overwrite the real one and strand every journal.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn read_failure(code: Option<i32>) -> Result<Option<[u8; 32]>, KeepError> {
    const ITEM_NOT_FOUND: i32 = 44;
    if code == Some(ITEM_NOT_FOUND) {
        return Ok(None);
    }
    Err(KeepError::Keychain(
        "could not be read; if it is locked, unlock it or set ETUDE_JOURNAL_KEY".into(),
    ))
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn store_key(k: &[u8; 32]) -> Result<(), KeepError> {
    // The secret goes over stdin. `security` prompts for the value and then for
    // a confirmation, so it is written twice. It must never be an argument:
    // arguments are visible to `ps`.
    let mut child = security()?
        .args([
            "add-generic-password",
            "-a",
            ACCOUNT,
            "-s",
            SERVICE,
            "-U",
            "-w",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            KeepError::Keychain(format!("would not save the journal key: {}", plain(&e)))
        })?;

    let encoded = hex(k);
    {
        let stdin = child.stdin.as_mut().ok_or(KeepError::Keychain(
            "would not save the journal key: the save command took no input".into(),
        ))?;
        writeln!(stdin, "{encoded}").map_err(|e| {
            KeepError::Keychain(format!("would not save the journal key: {}", plain(&e)))
        })?;
        writeln!(stdin, "{encoded}").map_err(|e| {
            KeepError::Keychain(format!("would not save the journal key: {}", plain(&e)))
        })?;
    }
    let status = child.wait().map_err(|e| {
        KeepError::Keychain(format!("would not save the journal key: {}", plain(&e)))
    })?;
    if !status.success() {
        return Err(KeepError::Keychain("would not save the journal key".into()));
    }
    Ok(())
}

/// Remove the key. Returns true only once a subsequent read confirms it is
/// gone. Including when it was already absent. After a confirmed destroy,
/// existing journals are unreadable by anyone.
pub fn destroy_key() -> bool {
    // The caller owns supplied keys; do not destroy an unrelated stored key.
    if std::env::var_os("ETUDE_JOURNAL_KEY").is_some() {
        return false;
    }
    let Ok(dir) = state_dir() else {
        return false;
    };
    #[cfg(target_os = "macos")]
    {
        destroy_stored_key(&dir, destroy_keychain_key)
    }
    #[cfg(not(target_os = "macos"))]
    {
        // On Linux there is no keychain store; an already-absent key file is gone.
        destroy_stored_key(&dir, || true)
    }
}

/// Remove the local key file when there is one, else the keychain item.
fn destroy_stored_key(dir: &Path, keychain: impl FnOnce() -> bool) -> bool {
    let path = dir.join(KEY_FILE);
    match std::fs::symlink_metadata(&path) {
        Ok(_) => {
            let _ = std::fs::remove_file(&path);
            if let Ok(d) = std::fs::File::open(dir) {
                let _ = d.sync_all();
            }
            // Confirm gone rather than trusting the removal.
            matches!(
                std::fs::symlink_metadata(&path),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound
            )
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => keychain(),
        // A key file that cannot even be looked at cannot be confirmed gone.
        Err(_) => false,
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn destroy_keychain_key() -> bool {
    // A missing /usr/bin/security cannot have deleted anything, so report
    // failure rather than claiming a destroy that never happened.
    let Ok(mut cmd) = security() else {
        return false;
    };
    let _ = cmd
        .args(["delete-generic-password", "-a", ACCOUNT, "-s", SERVICE])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    // Confirm gone rather than trusting the delete: exit status alone does not
    // prove absence, and "already absent" is success for the caller.
    matches!(read_key(), Ok(None))
}

/// Seal plaintext. Layout: `MAGIC | nonce(24) | ciphertext`.
pub fn seal(key_bytes: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>, KeepError> {
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key_bytes));
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);

    // Pad to a 4 KiB bucket before sealing so length reveals only the bucket,
    // not the exact size. Length is stored in the first 4 bytes of the plaintext.
    let mut padded = Vec::with_capacity(plaintext.len() + 4 + PAD_TO);
    padded.extend_from_slice(&(plaintext.len() as u32).to_le_bytes());
    padded.extend_from_slice(plaintext);
    let target = padded.len().div_ceil(PAD_TO) * PAD_TO;
    padded.resize(target, 0);

    let ct = cipher
        .encrypt(&nonce, padded.as_ref())
        .map_err(|_| KeepError::Crypto("seal failed"))?;

    let mut out = Vec::with_capacity(MAGIC.len() + nonce.len() + ct.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Open a sealed journal. Fails closed on any tampering.
pub fn open(key_bytes: &[u8; 32], sealed: &[u8]) -> Result<Vec<u8>, KeepError> {
    if sealed.len() < MAGIC.len() + 24 || &sealed[..MAGIC.len()] != MAGIC {
        return Err(KeepError::Malformed("bad header"));
    }
    let nonce = XNonce::from_slice(&sealed[MAGIC.len()..MAGIC.len() + 24]);
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key_bytes));
    let padded = cipher
        .decrypt(nonce, &sealed[MAGIC.len() + 24..])
        .map_err(|_| KeepError::Crypto("wrong key or the file was altered"))?;

    if padded.len() < 4 {
        return Err(KeepError::Malformed("truncated"));
    }
    let len = u32::from_le_bytes([padded[0], padded[1], padded[2], padded[3]]) as usize;
    if 4 + len > padded.len() {
        return Err(KeepError::Malformed("length prefix exceeds payload"));
    }
    Ok(padded[4..4 + len].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    const K: [u8; 32] = [7u8; 32];

    #[cfg(debug_assertions)]
    #[test]
    fn a_test_build_keeps_the_keychain_off_limits_when_asked() {
        assert!(keychain_off_limits(Some("1".into())));
        assert!(keychain_off_limits(Some("yes".into())));
        assert!(!keychain_off_limits(Some("".into())));
        assert!(!keychain_off_limits(None));
    }

    /// Run with `cargo test --release -p etude-keep`: a release build ignores
    /// the variable, so the shipped tools behave exactly as before.
    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_has_no_test_guard() {
        assert!(!keychain_off_limits(Some("1".into())));
        assert!(!keychain_off_limits(None));
    }

    #[test]
    fn only_item_not_found_counts_as_no_key() {
        assert!(matches!(read_failure(Some(44)), Ok(None)));
        for code in [Some(1), Some(36), Some(51), Some(128), None] {
            assert!(matches!(read_failure(code), Err(KeepError::Keychain(_))));
        }
    }

    #[test]
    fn a_keychain_failure_has_no_system_error_number() {
        // The words are the C library's strerror(EMFILE). musl's differ:
        // E(EMFILE, "No file descriptors available") in src/errno/__strerror.h
        // (https://git.musl-libc.org/cgit/musl/tree/src/errno/__strerror.h?h=v1.2.5).
        let error = std::io::Error::from_raw_os_error(24);
        #[cfg(not(target_env = "musl"))]
        assert_eq!(plain(&error), "too many open files");
        #[cfg(target_env = "musl")]
        assert_eq!(plain(&error), "no file descriptors available");
    }

    #[test]
    fn round_trips() {
        let msg = b"mv\t/Users/x/Desktop/W2_2024.pdf\t/Users/x/Desktop/tax/W2_2024.pdf\n";
        let sealed = seal(&K, msg).expect("seal");
        assert_eq!(open(&K, &sealed).expect("open"), msg);
    }

    #[test]
    fn the_plaintext_never_appears_in_the_ciphertext() {
        // The whole point: a curious application reading the file learns nothing.
        let msg = b"/Users/x/Desktop/SSN_card_scan.jpg";
        let sealed = seal(&K, msg).expect("seal");
        let hay = String::from_utf8_lossy(&sealed);
        assert!(
            !hay.contains("SSN_card_scan"),
            "filename survived into the ciphertext"
        );
    }

    #[test]
    fn padding_hides_size_within_bucket_not_across() {
        // same 4 KiB bucket: 4+1 and 4+2000 both pad to 4096
        let small = seal(&K, b"x").expect("seal");
        let same_bucket = seal(&K, &vec![b'x'; 2000]).expect("seal");
        assert_eq!(
            small.len(),
            same_bucket.len(),
            "same-bucket payloads should seal to equal length"
        );
        // cross the boundary: 4+4092 == 4096; 4+4093 == 4097 → pads to 8192
        let at_boundary = seal(&K, &vec![b'x'; 4092]).expect("seal");
        let over_boundary = seal(&K, &vec![b'x'; 4093]).expect("seal");
        assert_ne!(
            at_boundary.len(),
            over_boundary.len(),
            "cross-bucket payloads should seal to different lengths"
        );
        // Pin the bucket size to PAD_TO itself, not just to "differs from
        // the other case" -- a shrunk bucket would still pass the two
        // checks above without this. overhead = MAGIC + nonce(24) + tag(16).
        let overhead = MAGIC.len() + 24 + 16;
        assert_eq!(at_boundary.len(), overhead + PAD_TO, "wrong bucket size");
        assert_eq!(
            over_boundary.len(),
            overhead + 2 * PAD_TO,
            "wrong bucket size after crossing the boundary"
        );
    }

    #[test]
    fn keychain_calls_use_absolute_path() {
        assert_eq!(SECURITY_BIN, "/usr/bin/security");
        assert!(SECURITY_BIN.starts_with('/'));

        // Build the needle from pieces so this test's own source does not
        // contain the contiguous bare PATH lookup the regression is guarding.
        let needle = format!("{}::{}(\"{}\")", "Command", "new", "security");
        let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![src_root];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("read src dir") {
                let entry = entry.expect("dir entry");
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let src = std::fs::read_to_string(&path).expect("read .rs");
                assert!(
                    !src.contains(&needle),
                    "{} must not call Command::new with a bare security name",
                    path.display()
                );
            }
        }
    }

    #[test]
    fn tampering_fails_closed() {
        let mut sealed = seal(&K, b"hello").expect("seal");
        let last = sealed.len() - 1;
        sealed[last] ^= 0xff;
        assert!(
            open(&K, &sealed).is_err(),
            "tampered ciphertext was accepted"
        );
    }

    #[test]
    fn a_wrong_key_cannot_open_it() {
        let sealed = seal(&K, b"hello").expect("seal");
        assert!(
            open(&[9u8; 32], &sealed).is_err(),
            "wrong key opened the journal"
        );
    }

    #[test]
    fn nonces_differ_between_writes() {
        let a = seal(&K, b"same").expect("seal");
        let b = seal(&K, b"same").expect("seal");
        assert_ne!(
            a, b,
            "identical ciphertext for identical input, nonce reuse"
        );
    }
}

#[cfg(test)]
mod supplied_key_tests {
    use super::*;

    #[test]
    fn a_keychain_failure_reads_as_a_sentence() {
        let error = KeepError::Keychain("would not save the journal key".into());
        assert_eq!(
            error.to_string(),
            "the login keychain would not save the journal key"
        );
    }

    #[test]
    fn supplied_key_works_with_unavailable_keychain() {
        let unavailable = || Err(KeepError::Keychain("unavailable".into()));
        assert!(key_from(Err(std::env::VarError::NotPresent), unavailable).is_err());
        let key = key_from(Ok("aB".repeat(32)), || {
            panic!("keychain must not be called")
        })
        .unwrap();
        assert_eq!(key, [0xab; 32]);
        let ciphertext = seal(&key, b"private journal").unwrap();
        assert_ne!(&ciphertext, b"private journal");
        assert_eq!(open(&key, &ciphertext).unwrap(), b"private journal");
    }

    #[test]
    fn invalid_supplied_keys_never_fall_back_or_panic() {
        for value in [
            "".into(),
            "ab".repeat(31),
            "ab".repeat(33),
            "gg".repeat(32),
            "é".repeat(32),
            format!("{}\n", "ab".repeat(32)),
        ] {
            assert!(key_from(Ok(value), || panic!("invalid key must not fall back")).is_err());
        }
        assert!(
            key_from(
                Err(std::env::VarError::NotUnicode(std::ffi::OsString::from(
                    "invalid"
                ))),
                || panic!("no fallback")
            )
            .is_err()
        );
    }

    #[test]
    fn read_only_lookup_never_calls_a_key_creator() {
        let absent = key_if_present_from(Err(std::env::VarError::NotPresent), || Ok(None))
            .expect("read-only lookup succeeds when no key exists");
        assert_eq!(absent, None);

        let key = key_if_present_from(Ok("12".repeat(32)), || {
            panic!("a supplied key must not consult or create a keychain item")
        })
        .expect("valid supplied key");
        assert_eq!(key, Some([0x12; 32]));
    }
}

#[cfg(test)]
mod key_file_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Serializes the tests that read or change `ETUDE_STATE_DIR`, which is
    /// process-wide; without it one test can see another's value mid-run.
    #[cfg(target_os = "linux")]
    static STATE_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

    const HEX: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";

    /// A fresh, empty, private directory removed on drop.
    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            static N: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "etude-keep-{name}-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Dir(path)
        }
        fn key(&self) -> PathBuf {
            self.0.join(KEY_FILE)
        }
        fn write_key(&self, text: &str, mode: u32) {
            std::fs::write(self.key(), text).unwrap();
            std::fs::set_permissions(self.key(), std::fs::Permissions::from_mode(mode)).unwrap();
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn unreachable_keychain() -> Result<[u8; 32], KeepError> {
        Err(KeepError::Keychain(
            "cannot be reached: /usr/bin/security is missing".into(),
        ))
    }

    fn no_notice(_: &Path) {
        panic!("no key file may be created here")
    }

    #[test]
    fn the_supplied_key_wins_over_a_key_file_and_the_keychain() {
        let dir = Dir::new("env-wins");
        dir.write_key(HEX, 0o600);
        let key = key_from(Ok("ab".repeat(32)), || {
            stored_key(&dir.0, || panic!("keychain must not be called"), no_notice)
        })
        .unwrap();
        assert_eq!(key, [0xab; 32]);
        let present = key_if_present_from(Ok("ab".repeat(32)), || {
            existing_key(&dir.0, || panic!("keychain must not be called"))
        })
        .unwrap();
        assert_eq!(present, Some([0xab; 32]));
    }

    #[test]
    fn an_existing_key_file_is_used_without_the_keychain() {
        let dir = Dir::new("file-read");
        for text in [HEX.to_string(), format!("{HEX}\n"), format!("{HEX} \r\n\t")] {
            dir.write_key(&text, 0o600);
            let key = stored_key(&dir.0, || panic!("keychain must not be called"), no_notice);
            assert_eq!(key.unwrap(), [0x5a; 32], "{text:?}");
            let present = existing_key(&dir.0, || panic!("keychain must not be called"));
            assert_eq!(present.unwrap(), Some([0x5a; 32]));
        }
        // Owner-only modes narrower than 0600 are private too.
        dir.write_key(HEX, 0o400);
        assert_eq!(read_key_file(&dir.0).unwrap(), Some([0x5a; 32]));
    }

    #[test]
    fn a_symlinked_key_file_is_refused_not_followed() {
        let dir = Dir::new("symlink");
        let target = dir.0.join("elsewhere");
        std::fs::write(&target, HEX).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&target, dir.key()).unwrap();
        let err = stored_key(&dir.0, || panic!("no fallback"), no_notice).unwrap_err();
        assert!(matches!(err, KeepError::KeyFile(_)), "{err}");
        assert!(err.to_string().contains("symbolic link"), "{err}");
        assert!(existing_key(&dir.0, || panic!("no fallback")).is_err());
        assert!(
            std::fs::symlink_metadata(dir.key())
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn a_key_file_others_can_read_is_refused() {
        let dir = Dir::new("loose");
        for mode in [0o640, 0o604, 0o644, 0o660, 0o666, 0o700 | 0o010] {
            dir.write_key(HEX, mode);
            let err = stored_key(&dir.0, || panic!("no fallback"), no_notice).unwrap_err();
            assert!(err.to_string().contains("chmod 600"), "{mode:o}: {err}");
            assert!(existing_key(&dir.0, || panic!("no fallback")).is_err());
        }
    }

    #[test]
    fn a_malformed_key_file_is_refused_not_replaced() {
        let dir = Dir::new("malformed");
        let long = format!("{HEX}{}", " ".repeat(300));
        for text in [
            "",
            "\n",
            &HEX[..62],
            &format!("{HEX}00"),
            &format!(" {HEX}"),
            &"zz".repeat(32),
            &"é".repeat(32),
            &format!("{HEX}\nextra"),
            &long,
        ] {
            dir.write_key(text, 0o600);
            let err = stored_key(&dir.0, unreachable_keychain, no_notice).unwrap_err();
            assert!(err.to_string().contains("64 hex digits"), "{text:?}: {err}");
            assert_eq!(
                std::fs::read_to_string(dir.key()).unwrap(),
                text,
                "file was rewritten"
            );
        }
        std::fs::remove_file(dir.key()).unwrap();
        std::fs::create_dir(dir.key()).unwrap();
        let err = stored_key(&dir.0, unreachable_keychain, no_notice).unwrap_err();
        assert!(err.to_string().contains("not a regular file"), "{err}");
    }

    #[test]
    fn a_clean_first_run_without_a_keychain_mints_a_private_key_file() {
        let base = Dir::new("first-run");
        // The state directory itself does not exist yet.
        let dir = base.0.join("state");
        let mut notices = Vec::new();
        let key = stored_key(&dir, unreachable_keychain, |p| {
            notices.push(p.to_path_buf())
        })
        .unwrap();
        let path = dir.join(KEY_FILE);
        assert_eq!(notices, std::slice::from_ref(&path));

        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.mode() & 0o777, 0o600);
        let dir_mode = std::fs::metadata(&dir).unwrap().mode() & 0o777;
        assert_eq!(dir_mode & 0o077, 0, "state dir mode {dir_mode:o}");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, format!("{}\n", hex(&key)));
        assert_ne!(key, [0u8; 32]);
        // No temporary file is left behind.
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from(KEY_FILE)]);

        // The next run reads the same key without the keychain or a notice.
        let again = stored_key(&dir, || panic!("keychain must not be called"), no_notice);
        assert_eq!(again.unwrap(), key);
    }

    #[test]
    fn a_reachable_keychain_is_used_and_no_file_is_made() {
        let dir = Dir::new("keychain-ok");
        let key = stored_key(&dir.0, || Ok([0x33; 32]), no_notice).unwrap();
        assert_eq!(key, [0x33; 32]);
        assert!(!dir.key().exists());
    }

    #[test]
    fn only_a_keychain_failure_falls_back_to_a_file() {
        let dir = Dir::new("crypto-fail");
        let err = stored_key(
            &dir.0,
            || Err(KeepError::Crypto("no secure randomness available")),
            no_notice,
        )
        .unwrap_err();
        assert!(matches!(err, KeepError::Crypto(_)));
        assert!(!dir.key().exists());
    }

    #[test]
    fn existing_journals_without_a_reachable_key_refuse_rather_than_split() {
        for name in [
            "sweep-20260101.journal",
            "stash-x.journal",
            "sweep-y.journal.tmp",
        ] {
            let dir = Dir::new("split-brain");
            std::fs::write(dir.0.join(name), b"SWEEPJ1\0sealed").unwrap();
            let err = stored_key(&dir.0, unreachable_keychain, no_notice).unwrap_err();
            assert!(matches!(err, KeepError::SplitBrain { .. }), "{name}: {err}");
            let text = err.to_string();
            assert!(text.contains("strand"), "{text}");
            assert!(text.contains(&dir.0.display().to_string()), "{text}");
            assert!(!dir.key().exists(), "{name}: a second key was minted");
        }
    }

    #[test]
    fn unrelated_files_do_not_count_as_journals() {
        let dir = Dir::new("not-journals");
        std::fs::write(dir.0.join("sweep-profile.json"), b"{}").unwrap();
        std::fs::write(dir.0.join("journal.notes"), b"").unwrap();
        let mut made = false;
        stored_key(&dir.0, unreachable_keychain, |_| made = true).unwrap();
        assert!(made);
    }

    #[test]
    fn a_key_file_made_by_a_concurrent_run_is_adopted() {
        let dir = Dir::new("race");
        dir.write_key(HEX, 0o600);
        let (key, made) = create_key_file(&dir.0).unwrap();
        assert_eq!(key, [0x5a; 32]);
        assert!(!made);
        assert_eq!(std::fs::read_to_string(dir.key()).unwrap(), HEX);
    }

    #[test]
    fn concurrent_first_runs_agree_on_one_key() {
        let dir = Dir::new("threads");
        let keys: Vec<[u8; 32]> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|_| s.spawn(|| create_key_file(&dir.0).unwrap()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap().0).collect()
        });
        assert!(keys.windows(2).all(|w| w[0] == w[1]));
    }

    #[test]
    fn the_read_only_lookup_never_creates_a_key() {
        let dir = Dir::new("read-only");
        // No file, keychain empty: absent, nothing made.
        assert_eq!(existing_key(&dir.0, || Ok(None)).unwrap(), None);
        // No file, keychain unreachable: the keychain's error, nothing made.
        let err = existing_key(&dir.0, || Err(KeepError::Keychain("locked".into())));
        assert!(matches!(err, Err(KeepError::Keychain(_))));
        // The keychain's key when there is no file.
        assert_eq!(
            existing_key(&dir.0, || Ok(Some([0x44; 32]))).unwrap(),
            Some([0x44; 32])
        );
        assert!(std::fs::read_dir(&dir.0).unwrap().next().is_none());
        // A missing state directory is not created either.
        let missing = dir.0.join("missing");
        assert_eq!(existing_key(&missing, || Ok(None)).unwrap(), None);
        assert!(!missing.exists());
    }

    #[test]
    fn destroy_removes_the_key_file_and_leaves_the_keychain_alone() {
        let dir = Dir::new("destroy-file");
        dir.write_key(HEX, 0o600);
        assert!(destroy_stored_key(&dir.0, || panic!(
            "keychain must not be touched"
        )));
        assert!(!dir.key().exists());
        // A symlink in its place is removed, not followed.
        let target = dir.0.join("target");
        std::fs::write(&target, HEX).unwrap();
        std::os::unix::fs::symlink(&target, dir.key()).unwrap();
        assert!(destroy_stored_key(&dir.0, || panic!(
            "keychain must not be touched"
        )));
        assert!(target.exists());
        assert!(std::fs::symlink_metadata(dir.key()).is_err());
    }

    #[test]
    fn destroy_without_a_key_file_uses_the_keychain() {
        let dir = Dir::new("destroy-keychain");
        assert!(destroy_stored_key(&dir.0, || true));
        assert!(!destroy_stored_key(&dir.0, || false));
    }

    #[test]
    fn linux_split_brain_error_names_key_file_not_keychain() {
        let dir = Dir::new("linux-split");
        std::fs::write(dir.0.join("sweep-1.journal"), b"SWEEPJ1\0sealed").unwrap();
        let err = stored_key(
            &dir.0,
            || Err(KeepError::Keychain(String::new())),
            no_notice,
        )
        .unwrap_err();
        let text = err.to_string();
        assert!(!text.to_lowercase().contains("keychain"), "{text}");
        assert!(text.contains(KEY_FILE), "{text}");
        assert!(text.contains("readable only by you"), "{text}");
        assert!(text.contains("ETUDE_JOURNAL_KEY"), "{text}");
        assert!(!dir.key().exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_key_lifecycle_mints_reads_and_destroys_without_keychain() {
        let _env = STATE_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let dir = Dir::new("linux-lifecycle");
        let prior_state = std::env::var_os("ETUDE_STATE_DIR");
        let prior_key = std::env::var_os("ETUDE_JOURNAL_KEY");
        unsafe {
            std::env::set_var("ETUDE_STATE_DIR", &dir.0);
            std::env::remove_var("ETUDE_JOURNAL_KEY");
        }
        // Read-only lookup on a fresh Linux machine returns Ok(None), not a keychain error.
        assert_eq!(key_if_present().expect("read-only lookup"), None);
        assert!(!dir.key().exists());

        // First journalled run mints 0600 journal.key.
        let mut created_path = None;
        let k = key_noting(|p| created_path = Some(p.to_path_buf())).expect("mint key");
        assert_eq!(created_path, Some(dir.key()));
        let mode = std::fs::symlink_metadata(dir.key()).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o600);

        // Subsequent read-only lookup reads that exact key.
        assert_eq!(key_if_present().expect("read back"), Some(k));

        // Destroying removes it and returns true; destroying again when absent also returns true.
        assert!(destroy_key());
        assert!(!dir.key().exists());
        assert!(destroy_key());
        assert_eq!(key_if_present().expect("after destroy"), None);

        match prior_state {
            Some(v) => unsafe { std::env::set_var("ETUDE_STATE_DIR", v) },
            None => unsafe { std::env::remove_var("ETUDE_STATE_DIR") },
        }
        match prior_key {
            Some(v) => unsafe { std::env::set_var("ETUDE_JOURNAL_KEY", v) },
            None => unsafe { std::env::remove_var("ETUDE_JOURNAL_KEY") },
        }
    }
}
