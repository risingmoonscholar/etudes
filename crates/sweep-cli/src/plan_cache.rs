//! Sweep's private plan cache: `$STATE_DIR/plans/`.
//!
//! `sweep PATH --plan` saves the bound plan here under a short opaque id, so
//! a caller can apply exactly that plan with `sweep apply --plan-id ID --yes`
//! without choosing a file name or carrying a digest. The id is the first 16
//! hex digits of the plan's SHA-256 digest; the full digest is kept beside the
//! plan and checked again when it loads, together with every file identity
//! the plan observed. The folder is mode 0700 and every file in it 0600.
//!
//! Storage stays bounded: each save removes plans older than 24 hours and
//! keeps at most 64. A clean apply removes the plan it applied.
//!
//! Each plan has a small text record (`ID.meta`): its digest, when it was
//! saved, the intent it was planned with, and the saved preferences a
//! proposal taught (applied only with `--remember`). A proposal exported to a
//! file of the caller's choosing leaves only this record, so `--remember`
//! works for it too.

use etude_core::plan::{BoundPlan, MemoryRule};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
pub const MAX_PLANS: usize = 64;
const HEADER: &str = "etudes-sweep-plan 1";
const MAX_META_BYTES: u64 = 4 * 1024 * 1024;

/// What a cached plan carries besides the plan itself.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Meta {
    pub digest: String,
    pub created: u64,
    pub intent: Option<String>,
    pub rules: Vec<MemoryRule>,
}

impl Meta {
    pub fn new(digest: &str, intent: Option<&str>, rules: Vec<MemoryRule>) -> Self {
        Self {
            digest: digest.to_owned(),
            created: now(),
            intent: intent.map(str::to_owned),
            rules,
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn dir() -> Result<PathBuf, etude_core::journal::MissingStateFolder> {
    Ok(etude_core::journal::state_dir()?.join("plans"))
}

/// `p-` and the first 16 hex digits of the digest.
pub fn id_for(digest: &str) -> String {
    format!("p-{}", &digest[..16.min(digest.len())])
}

pub fn valid_id(id: &str) -> bool {
    id.strip_prefix("p-").is_some_and(|hex| {
        hex.len() == 16
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<String> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
        .collect();
    String::from_utf8(bytes?).ok()
}

fn field(value: &Option<String>) -> String {
    value.as_deref().map(hex).unwrap_or_else(|| "-".into())
}

fn unfield(value: &str) -> Option<Option<String>> {
    if value == "-" {
        Some(None)
    } else {
        unhex(value).map(Some)
    }
}

pub fn encode_meta(meta: &Meta) -> String {
    let mut out = format!(
        "{HEADER}\ndigest {}\ncreated {}\nintent {}\n",
        meta.digest,
        meta.created,
        field(&meta.intent)
    );
    for rule in &meta.rules {
        out.push_str(&format!(
            "rule {} {} {}\n",
            field(&rule.extension),
            field(&rule.name_contains),
            field(&rule.folder)
        ));
    }
    out
}

pub fn decode_meta(text: &str) -> Option<Meta> {
    let mut lines = text.lines();
    if lines.next()? != HEADER {
        return None;
    }
    let digest = lines.next()?.strip_prefix("digest ")?.to_owned();
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let created = lines.next()?.strip_prefix("created ")?.parse().ok()?;
    let intent = unfield(lines.next()?.strip_prefix("intent ")?)?;
    let mut rules = Vec::new();
    for line in lines {
        let rest = line.strip_prefix("rule ")?;
        let parts: Vec<&str> = rest.split(' ').collect();
        let [ext, text, folder] = parts.as_slice() else {
            return None;
        };
        rules.push(MemoryRule {
            extension: unfield(ext)?,
            name_contains: unfield(text)?,
            folder: unfield(folder)?,
        });
    }
    Some(Meta {
        digest,
        created,
        intent,
        rules,
    })
}

#[cfg(unix)]
unsafe extern "C" {
    fn getuid() -> u32;
}

/// The cache folder, made private if it is new and refused if it is not a
/// real folder of this user.
fn ensure_dir() -> std::io::Result<PathBuf> {
    ensure_dir_at(dir()?)
}

fn ensure_dir_at(dir: PathBuf) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = std::fs::symlink_metadata(&dir)?;
    if !metadata.is_dir() || metadata.uid() != unsafe { getuid() } {
        return Err(std::io::Error::other(
            "the plan cache is not a folder owned by this user",
        ));
    }
    if metadata.permissions().mode() & 0o777 != 0o700 {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

fn temp_name(dir: &Path, id: &str, kind: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    dir.join(format!(".{id}.{}-{nanos}.{kind}.tmp", std::process::id()))
}

fn write_private(dir: &Path, id: &str, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let temp = temp_name(dir, id, "meta");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    options.custom_flags(etude_core::open_flags::O_NOFOLLOW);
    let result = options.open(&temp).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    let result = result.and_then(|_| std::fs::rename(&temp, dir.join(name)));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Save `bound` and its record. Returns the plan id.
pub fn store(bound: &BoundPlan, meta: &Meta) -> std::io::Result<String> {
    let dir = ensure_dir()?;
    let id = id_for(bound.digest());
    prune(&dir, Some(&id));
    let temp = temp_name(&dir, &id, "plan");
    if let Err(error) = bound.export(&temp) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp, dir.join(format!("{id}.plan"))) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    write_private(
        &dir,
        &id,
        &format!("{id}.meta"),
        encode_meta(meta).as_bytes(),
    )?;
    Ok(id)
}

/// Save only the record, for a plan the caller keeps in a file of its own.
pub fn store_meta(meta: &Meta) -> std::io::Result<String> {
    let dir = ensure_dir()?;
    let id = id_for(&meta.digest);
    prune(&dir, Some(&id));
    write_private(
        &dir,
        &id,
        &format!("{id}.meta"),
        encode_meta(meta).as_bytes(),
    )?;
    Ok(id)
}

fn read_meta(dir: &Path, id: &str) -> Option<Meta> {
    use std::io::Read;
    let path = dir.join(format!("{id}.meta"));
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(&path)
        .ok()?
        .take(MAX_META_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    let meta = decode_meta(&text)?;
    (id_for(&meta.digest) == id).then_some(meta)
}

/// Why a plan id did not load.
#[derive(Debug)]
pub enum Missing {
    /// No plan is saved under this id, or it expired.
    NotFound,
    /// A plan is there but its record is damaged.
    Damaged,
}

/// The plan file and record for `id`. The caller loads the plan with the
/// record's full digest, which checks the bytes and every observation.
pub fn find(id: &str) -> Result<(PathBuf, Meta), Missing> {
    use std::os::unix::fs::MetadataExt;
    let dir = dir().map_err(|_| Missing::NotFound)?;
    // Only a real folder of this user is the cache; a link is not followed.
    match std::fs::symlink_metadata(&dir) {
        Ok(meta) if meta.is_dir() && meta.uid() == unsafe { getuid() } => {}
        Ok(_) => return Err(Missing::Damaged),
        Err(_) => return Err(Missing::NotFound),
    }
    let plan = dir.join(format!("{id}.plan"));
    if std::fs::symlink_metadata(&plan).is_err() {
        return Err(Missing::NotFound);
    }
    let meta = read_meta(&dir, id).ok_or(Missing::Damaged)?;
    if now().saturating_sub(meta.created) > MAX_AGE.as_secs() {
        return Err(Missing::NotFound);
    }
    Ok((plan, meta))
}

/// The record saved for the plan with this full digest, if any.
pub fn meta_for_digest(digest: &str) -> Option<Meta> {
    meta_for_digest_in(&dir().ok()?, digest)
}

fn meta_for_digest_in(dir: &Path, digest: &str) -> Option<Meta> {
    if digest.len() != 64 {
        return None;
    }
    let meta = read_meta(dir, &id_for(digest))?;
    (meta.digest == digest).then_some(meta)
}

/// Remove a plan and its record.
pub fn remove(id: &str) {
    let Ok(dir) = dir() else {
        return;
    };
    let _ = std::fs::remove_file(dir.join(format!("{id}.plan")));
    let _ = std::fs::remove_file(dir.join(format!("{id}.meta")));
}

fn cached_id(name: &str) -> Option<&str> {
    let id = name
        .strip_suffix(".plan")
        .or_else(|| name.strip_suffix(".meta"))?;
    valid_id(id).then_some(id)
}

/// Remove plans older than `MAX_AGE`, and the oldest beyond `MAX_PLANS - 1`
/// so the one being saved fits. Leftover temporary files of a stopped save
/// older than an hour go too. Only names this cache writes are touched.
fn prune(dir: &Path, keep: Option<&str>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut ages: std::collections::BTreeMap<String, SystemTime> = Default::default();
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
        if name.starts_with(".p-") && name.ends_with(".tmp") {
            if now.duration_since(modified).unwrap_or_default() > Duration::from_secs(3600) {
                let _ = std::fs::remove_file(entry.path());
            }
            continue;
        }
        let Some(id) = cached_id(name) else { continue };
        let age = ages.entry(id.to_owned()).or_insert(modified);
        *age = (*age).min(modified);
    }
    let mut live: Vec<(SystemTime, String)> = Vec::new();
    for (id, modified) in ages {
        if Some(id.as_str()) == keep {
            continue;
        }
        if now.duration_since(modified).unwrap_or_default() > MAX_AGE {
            remove_in(dir, &id);
        } else {
            live.push((modified, id));
        }
    }
    live.sort();
    while live.len() >= MAX_PLANS {
        let (_, id) = live.remove(0);
        remove_in(dir, &id);
    }
}

fn remove_in(dir: &Path, id: &str) {
    let _ = std::fs::remove_file(dir.join(format!("{id}.plan")));
    let _ = std::fs::remove_file(dir.join(format!("{id}.meta")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_have_one_spelling() {
        let digest = "0123456789abcdef".repeat(4);
        assert_eq!(id_for(&digest), "p-0123456789abcdef");
        assert!(valid_id("p-0123456789abcdef"));
        for bad in [
            "p-0123456789ABCDEF",
            "p-0123456789abcde",
            "p-0123456789abcdef0",
            "q-0123456789abcdef",
            "p-../../etc/passwd",
            "",
        ] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn records_round_trip_and_refuse_damage() {
        let meta = Meta {
            digest: "ab".repeat(32),
            created: 42,
            intent: Some("tidy \"the\"\ninvoices".into()),
            rules: vec![
                MemoryRule {
                    extension: Some("pdf".into()),
                    name_contains: None,
                    folder: Some("In voices".into()),
                },
                MemoryRule {
                    extension: None,
                    name_contains: Some("draft".into()),
                    folder: None,
                },
            ],
        };
        let text = encode_meta(&meta);
        assert_eq!(decode_meta(&text), Some(meta));
        assert!(decode_meta(&text.replace("digest ab", "digest zz")).is_none());
        assert!(decode_meta("etudes-sweep-plan 2\n").is_none());
        assert!(decode_meta(&format!("{text}rule - -\n")).is_none());
    }

    /// A fresh private folder for one test, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "sweep-plan-cache-{label}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn id(n: usize) -> String {
        format!("p-{n:016x}")
    }

    /// Write `ID.plan` and `ID.meta`, both last modified `age` ago.
    fn plant(dir: &Path, id: &str, age: Duration) {
        let when = SystemTime::now() - age;
        for kind in ["plan", "meta"] {
            let path = dir.join(format!("{id}.{kind}"));
            std::fs::write(&path, b"synthetic").unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(when).unwrap();
        }
    }

    fn present(dir: &Path, id: &str) -> (bool, bool) {
        (
            dir.join(format!("{id}.plan")).exists(),
            dir.join(format!("{id}.meta")).exists(),
        )
    }

    #[test]
    fn prune_removes_expired_plans_and_keeps_newer_ones() {
        let scratch = Scratch::new("age");
        let dir = &scratch.0;
        let old = id(1);
        let fresh = id(2);
        let kept = id(3);
        plant(dir, &old, MAX_AGE + Duration::from_secs(600));
        plant(dir, &fresh, MAX_AGE - Duration::from_secs(600));
        plant(dir, &kept, MAX_AGE + Duration::from_secs(600));
        std::fs::write(dir.join("unrelated.plan"), b"not ours").unwrap();
        prune(dir, Some(&kept));
        assert_eq!(
            present(dir, &old),
            (false, false),
            "expired plan and record go"
        );
        assert_eq!(
            present(dir, &fresh),
            (true, true),
            "a plan under a day old stays"
        );
        assert_eq!(
            present(dir, &kept),
            (true, true),
            "the plan being saved is never pruned"
        );
        assert!(
            dir.join("unrelated.plan").exists(),
            "only names this cache writes go"
        );
    }

    #[test]
    fn prune_removes_stale_temporary_files_only() {
        let scratch = Scratch::new("temp");
        let dir = &scratch.0;
        let stale = dir.join(".p-0000000000000001.1-1.plan.tmp");
        let live = dir.join(".p-0000000000000002.1-2.plan.tmp");
        std::fs::write(&stale, b"x").unwrap();
        std::fs::write(&live, b"x").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(7200))
            .unwrap();
        prune(dir, None);
        assert!(!stale.exists());
        assert!(live.exists());
    }

    #[test]
    fn prune_caps_the_cache_so_the_new_plan_fits() {
        let scratch = Scratch::new("cap");
        let dir = &scratch.0;
        // MAX_PLANS saved plans, oldest first, all under a day old.
        for n in 0..MAX_PLANS {
            plant(
                dir,
                &id(n),
                Duration::from_secs(60 * (MAX_PLANS - n) as u64),
            );
        }
        prune(dir, Some(&id(9999)));
        assert_eq!(present(dir, &id(0)), (false, false), "the oldest plan goes");
        for n in 1..MAX_PLANS {
            assert_eq!(present(dir, &id(n)), (true, true), "plan {n} stays");
        }
        // MAX_PLANS - 1 left: the next save needs no room.
        prune(dir, Some(&id(9999)));
        for n in 1..MAX_PLANS {
            assert_eq!(present(dir, &id(n)), (true, true), "plan {n} stays");
        }
    }

    #[test]
    fn remove_in_takes_the_plan_and_its_record() {
        let scratch = Scratch::new("remove");
        let dir = &scratch.0;
        plant(dir, &id(7), Duration::ZERO);
        plant(dir, &id(8), Duration::ZERO);
        remove_in(dir, &id(7));
        assert_eq!(present(dir, &id(7)), (false, false));
        assert_eq!(present(dir, &id(8)), (true, true));
    }

    #[test]
    fn ensure_dir_makes_a_loose_folder_private_again() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("mode");
        let cache = scratch.0.join("plans");
        assert_eq!(ensure_dir_at(cache.clone()).unwrap(), cache);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&cache), 0o700, "a new cache is made 0700");
        std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o755)).unwrap();
        ensure_dir_at(cache.clone()).unwrap();
        assert_eq!(
            mode(&cache),
            0o700,
            "a loosened cache is tightened back to 0700"
        );
    }

    #[test]
    fn ensure_dir_refuses_a_file_or_a_link_in_its_place() {
        let scratch = Scratch::new("kind");
        let file = scratch.0.join("plans");
        std::fs::write(&file, b"not a folder").unwrap();
        assert!(ensure_dir_at(file).is_err());
        let real = scratch.0.join("real");
        std::fs::create_dir(&real).unwrap();
        let link = scratch.0.join("linked");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(ensure_dir_at(link).is_err());
    }

    #[test]
    fn meta_for_digest_matches_only_the_full_digest() {
        let scratch = Scratch::new("digest");
        let dir = &scratch.0;
        let digest = format!("{}{}", "0123456789abcdef", "a".repeat(48));
        let meta = Meta {
            digest: digest.clone(),
            created: 7,
            intent: Some("tidy".into()),
            rules: Vec::new(),
        };
        let id = id_for(&digest);
        std::fs::write(dir.join(format!("{id}.meta")), encode_meta(&meta)).unwrap();
        assert_eq!(meta_for_digest_in(dir, &digest), Some(meta));
        let same_prefix = format!("{}{}", "0123456789abcdef", "b".repeat(48));
        assert_eq!(
            meta_for_digest_in(dir, &same_prefix),
            None,
            "an id collision is not a match"
        );
        assert_eq!(meta_for_digest_in(dir, &digest[..63]), None);
        assert_eq!(meta_for_digest_in(dir, &format!("{digest}0")), None);
    }
}
