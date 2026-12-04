//! `etudes history` and `etudes undo`: one log across sweep, stash, unpack
//! and pack, read without creating anything. Undo hands a sweep or stash
//! record to the tool that wrote it, and removes what an unpack or pack
//! record made only while that is unchanged.

mod common;

use common::{Base, KEY_A, KEY_B, files_in, query, text};
use std::collections::BTreeMap;
use std::path::Path;

fn swept(folder: &Path) -> bool {
    !folder.join("secretname_1.pdf").exists()
}

/// Every file under the state directory with its bytes and modified time.
fn snapshot(dir: &Path) -> BTreeMap<String, (Vec<u8>, std::time::SystemTime)> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (
                e.file_name().to_string_lossy().into_owned(),
                (
                    std::fs::read(e.path()).unwrap(),
                    e.metadata().unwrap().modified().unwrap(),
                ),
            )
        })
        .collect()
}

#[test]
fn history_lists_both_tools_newest_first_and_names_no_file() {
    let base = Base::new("history-both");
    let folder = base.sweepable("desk");
    let item = base.stashable("share");
    base.sweep_apply(Some(KEY_A), &folder);
    base.stash_select(Some(KEY_A), &item);

    let human = base.run(Some(KEY_A), &["history"]);
    assert_eq!(human.status.code(), Some(0), "{}", text(&human.stderr));
    let stdout = text(&human.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{stdout}");
    assert!(lines[0].contains(" stash "), "newest first: {stdout}");
    assert!(lines[1].contains(" sweep "), "{stdout}");
    assert!(lines.iter().all(|l| l.contains("reversible")), "{stdout}");
    for private in [
        "secretname",
        "privatenote",
        "desk",
        "share",
        base.dir.to_str().unwrap(),
    ] {
        assert!(
            !stdout.contains(private),
            "history named {private}: {stdout}"
        );
    }

    let json = base.run(Some(KEY_A), &["history", "--json"]);
    assert_eq!(json.status.code(), Some(0));
    let json = text(&json.stdout);
    assert_eq!(query(&json, "value['schema']"), "etudes.history/1");
    assert_eq!(
        query(&json, "[o['tool'] for o in value['operations']]"),
        "['stash', 'sweep']"
    );
    assert_eq!(
        query(
            &json,
            "[(o['state'], o['moved'], o['planned'], o['reversed'], o['reversible'], o['created_from']) for o in value['operations']]"
        ),
        "[('completed', 1, 0, 0, True, 'id'), ('completed', 3, 0, 0, True, 'id')]"
    );
    assert_eq!(
        query(
            &json,
            "sorted(value['operations'][0].keys()) == sorted(['id','tool','state','planned','moved','reversed','reversible','created','created_unix','created_from','age_seconds'])"
        ),
        "True"
    );
    assert_eq!(
        query(&json, "value['unreadable']"),
        "{'count': 0, 'records': []}"
    );
    for private in ["secretname", "privatenote", base.dir.to_str().unwrap()] {
        assert!(!json.contains(private), "history --json named {private}");
    }

    let sweep_only = text(
        &base
            .run(Some(KEY_A), &["history", "--json", "--tool", "sweep"])
            .stdout,
    );
    assert_eq!(
        query(&sweep_only, "[o['tool'] for o in value['operations']]"),
        "['sweep']"
    );
    let one = text(
        &base
            .run(Some(KEY_A), &["history", "--json", "--limit", "1"])
            .stdout,
    );
    assert_eq!(
        query(
            &one,
            "(len(value['operations']), value['operations'][0]['tool'], value['total'])"
        ),
        "(1, 'stash', 2)"
    );
    let one_human = text(&base.run(Some(KEY_A), &["history", "--limit", "1"]).stdout);
    assert!(one_human.contains("1 older not shown"), "{one_human}");

    for bad in [
        &["history", "--tool", "zip"][..],
        &["history", "--limit", "x"],
        &["history", "--limit"],
        &["history", "extra"],
    ] {
        let out = base.run(Some(KEY_A), bad);
        assert_eq!(out.status.code(), Some(2), "{bad:?}");
        assert!(out.stdout.is_empty(), "{bad:?}");
    }
}

#[test]
fn history_with_no_records_reads_no_key_and_makes_nothing() {
    let base = Base::new("history-empty");
    for args in [&["history"][..], &["history", "--json"]] {
        let out = base.run(None, args);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert!(
            !base.state().exists(),
            "history created the state directory"
        );
    }
    let out = base.run(None, &["history"]);
    assert!(text(&out.stdout).contains("No sweep, stash, unpack or pack operation is on record."));
    let json = text(&base.run(None, &["history", "--json"]).stdout);
    assert_eq!(
        query(&json, "(value['operations'], value['total'])"),
        "([], 0)"
    );
}

#[test]
fn history_changes_no_record_and_mints_no_key() {
    let base = Base::new("history-readonly");
    // A local key file, so nothing here needs a keychain.
    std::fs::create_dir_all(base.state()).unwrap();
    let key_file = base.state().join("journal.key");
    std::fs::write(&key_file, format!("{KEY_A}\n")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(base.state(), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let folder = base.sweepable("desk");
    base.sweep_apply(None, &folder);
    let before = snapshot(&base.state());

    let out = base.run(None, &["history", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        query(
            &text(&out.stdout),
            "[o['tool'] for o in value['operations']]"
        ),
        "['sweep']"
    );
    assert_eq!(
        snapshot(&base.state()),
        before,
        "history changed the state directory"
    );
}

#[test]
fn a_record_history_cannot_open_is_reported_beside_the_ones_it_can() {
    let base = Base::new("history-unreadable");
    base.sweep_apply(Some(KEY_A), &base.sweepable("desk"));
    base.stash_select(Some(KEY_B), &base.stashable("share"));

    let out = base.run(Some(KEY_A), &["history", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "an unreadable record is not a clean answer"
    );
    let json = text(&out.stdout);
    assert_eq!(
        query(&json, "[o['tool'] for o in value['operations']]"),
        "['sweep']"
    );
    assert_eq!(
        query(
            &json,
            "(value['unreadable']['count'], value['unreadable']['records'][0]['tool'])"
        ),
        "(1, 'stash')"
    );
    let human = text(&base.run(Some(KEY_A), &["history"]).stdout);
    assert!(human.contains(" sweep "), "{human}");
    assert!(human.contains("1 record could not be read"), "{human}");
}

fn ids(base: &Base) -> (String, String) {
    let json = text(&base.run(Some(KEY_A), &["history", "--json"]).stdout);
    (
        query(
            &json,
            "[o['id'] for o in value['operations'] if o['tool']=='sweep'][0]",
        ),
        query(
            &json,
            "[o['id'] for o in value['operations'] if o['tool']=='stash'][0]",
        ),
    )
}

#[test]
fn undo_by_id_goes_to_the_tool_that_wrote_the_record() {
    let base = Base::new("undo-id");
    let folder = base.sweepable("desk");
    let item = base.stashable("share");
    base.sweep_apply(Some(KEY_A), &folder);
    base.stash_select(Some(KEY_A), &item);
    let (sweep_id, stash_id) = ids(&base);
    assert!(swept(&folder) && !item.exists());

    // The older one first: an id names exactly one record, whatever is newer.
    let out = base.run(Some(KEY_A), &["undo", &sweep_id, "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(query(&text(&out.stdout), "value['scope']['tool']"), "sweep");
    assert!(!swept(&folder), "sweep's files are back");
    assert!(!item.exists(), "the stash was left alone");

    let out = base.run(Some(KEY_A), &["undo", "--id", &stash_id]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(item.exists());
    assert_eq!(
        files_in(item.parent().unwrap()),
        ["other.txt", "privatenote.txt"]
    );

    let unknown = base.run(Some(KEY_A), &["undo", "1-2-3-abc"]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(text(&unknown.stderr).contains("no sweep, stash, unpack or pack record has that id"));
    let unknown = base.run(Some(KEY_A), &["undo", "1-2-3-abc", "--json"]);
    assert_eq!(
        query(&text(&unknown.stdout), "(value['status'], value['reason'])"),
        "('nothing_to_do', 'unknown_operation')"
    );
    let bad = base.run(Some(KEY_A), &["undo", "../x"]);
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn undo_without_an_id_reverses_the_newest_reversible_operation_of_either_tool() {
    let base = Base::new("undo-latest");
    let folder = base.sweepable("desk");
    let item = base.stashable("share");
    base.sweep_apply(Some(KEY_A), &folder);
    base.stash_select(Some(KEY_A), &item);

    let first = base.run(Some(KEY_A), &["undo", "--json"]);
    assert_eq!(first.status.code(), Some(0), "{}", text(&first.stderr));
    assert_eq!(
        query(&text(&first.stdout), "value['scope']['tool']"),
        "stash"
    );
    assert!(item.exists(), "the newer stash came back first");
    assert!(swept(&folder), "the older sweep is untouched");

    let second = base.run(Some(KEY_A), &["undo"]);
    assert_eq!(second.status.code(), Some(0), "{}", text(&second.stderr));
    assert!(!swept(&folder), "then the sweep");

    let third = base.run(Some(KEY_A), &["undo"]);
    assert_eq!(third.status.code(), Some(1));
    assert!(text(&third.stderr).contains("nothing to undo"));
    let json = text(&base.run(Some(KEY_A), &["history", "--json"]).stdout);
    assert_eq!(
        query(
            &json,
            "[(o['state'], o['reversible']) for o in value['operations']]"
        ),
        "[('reversed', False), ('reversed', False)]"
    );
}

#[test]
fn undo_without_an_id_refuses_past_a_newer_record_it_cannot_read() {
    let base = Base::new("undo-barrier");
    let folder = base.sweepable("desk");
    base.sweep_apply(Some(KEY_A), &folder);
    base.stash_select(Some(KEY_B), &base.stashable("share"));

    let out = base.run(Some(KEY_A), &["undo", "--json"]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    assert_eq!(
        query(&text(&out.stdout), "value['reason']"),
        "journal_unreadable"
    );
    assert!(swept(&folder), "nothing was reversed past the barrier");
}

#[test]
fn undo_with_nothing_on_record_says_so() {
    let base = Base::new("undo-empty");
    let out = base.run(None, &["undo"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("No sweep, stash, unpack or pack operation is on record"));
    assert!(!base.state().exists());
}

/// A folder to pack, holding a file a `.gitignore` leaves out.
fn project(base: &Base, name: &str) -> std::path::PathBuf {
    let folder = base.dir.join(name);
    std::fs::create_dir_all(folder.join("src")).unwrap();
    std::fs::write(folder.join("src/secretname.rs"), "fn main() {}\n").unwrap();
    std::fs::write(folder.join("README.md"), "private readme\n").unwrap();
    folder
}

/// Every path under `dir` with a file's bytes, sorted.
fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let name = path.strip_prefix(root).unwrap().display().to_string();
            if meta.is_dir() {
                out.push((name, Vec::new()));
                walk(root, &path, out);
            } else {
                out.push((name, std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn undo_id(json: &str) -> String {
    assert_eq!(query(json, "value['details']['undo']['recorded']"), "True");
    let id = query(json, "value['details']['undo']['id']");
    assert_eq!(query(json, "value['recovery']['operation']"), id);
    assert_eq!(
        query(json, "value['details']['undo']['command']"),
        format!("etudes undo {id}")
    );
    id
}

fn packed(base: &Base, source: &Path, archive: &Path, extra: &[&str]) -> String {
    let mut args = vec![
        "pack",
        source.to_str().unwrap(),
        "-o",
        archive.to_str().unwrap(),
        "--json",
    ];
    args.extend_from_slice(extra);
    let out = base.run(Some(KEY_A), &args);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    text(&out.stdout)
}

fn unpacked(base: &Base, archive: &Path, dest: &Path, extra: &[&str]) -> String {
    let mut args = vec![
        "unpack",
        archive.to_str().unwrap(),
        "--into",
        dest.to_str().unwrap(),
        "--json",
    ];
    args.extend_from_slice(extra);
    let out = base.run(Some(KEY_A), &args);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    text(&out.stdout)
}

#[test]
fn history_lists_all_four_tools_in_order_and_filters_by_tool() {
    let base = Base::new("history-four");
    let folder = base.sweepable("desk");
    let item = base.stashable("share");
    let source = project(&base, "proj");
    let archive = base.dir.join("proj.tar.gz");
    base.sweep_apply(Some(KEY_A), &folder);
    base.stash_select(Some(KEY_A), &item);
    let pack_id = undo_id(&packed(&base, &source, &archive, &[]));
    let unpack_id = undo_id(&unpacked(&base, &archive, &base.dir.join("out"), &[]));

    let json = text(&base.run(Some(KEY_A), &["history", "--json"]).stdout);
    assert_eq!(
        query(&json, "[o['tool'] for o in value['operations']]"),
        "['unpack', 'pack', 'stash', 'sweep']"
    );
    assert_eq!(
        query(
            &json,
            "[(o['id'], o['state'], o['reversible']) for o in value['operations'][:2]]"
        ),
        format!("[('{unpack_id}', 'completed', True), ('{pack_id}', 'completed', True)]")
    );
    // unpack made one folder, `src`, and two files; pack made one archive.
    assert_eq!(
        query(&json, "[o['moved'] for o in value['operations'][:2]]"),
        "[4, 1]"
    );
    let human = text(&base.run(Some(KEY_A), &["history"]).stdout);
    for private in ["secretname", "README", "proj", "out", "tar.gz"] {
        assert!(!human.contains(private), "history named {private}: {human}");
        assert!(!json.contains(private), "history named {private}: {json}");
    }
    for (tool, id) in [("unpack", &unpack_id), ("pack", &pack_id)] {
        let only = text(
            &base
                .run(Some(KEY_A), &["history", "--json", "--tool", tool])
                .stdout,
        );
        assert_eq!(
            query(&only, "[(o['tool'], o['id']) for o in value['operations']]"),
            format!("[('{tool}', '{id}')]")
        );
    }
    // The records are sealed: no path is readable in the state folder.
    for (name, (bytes, _)) in snapshot(&base.state()) {
        for private in ["secretname", "proj", "README"] {
            assert!(
                !String::from_utf8_lossy(&bytes).contains(private),
                "{name} holds {private} in the clear"
            );
        }
    }
}

#[test]
fn undo_removes_an_unchanged_extraction_and_leaves_the_archive() {
    let base = Base::new("undo-unpack");
    let source = project(&base, "proj");
    let archive = base.dir.join("proj.tar.gz");
    packed(&base, &source, &archive, &["--no-journal"]);
    let archive_bytes = std::fs::read(&archive).unwrap();
    let dest = base.dir.join("out");
    let id = undo_id(&unpacked(&base, &archive, &dest, &[]));
    assert!(dest.join("src/secretname.rs").exists());

    let out = base.run(Some(KEY_A), &["undo", &id, "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        query(
            &text(&out.stdout),
            "(value['schema'], value['status'], value['tool'], value['removed_files'], value['removed_directories'])"
        ),
        "('etudes.undo/1', 'done', 'unpack', 2, 2)"
    );
    assert!(!dest.exists(), "the extracted folder is still there");
    assert_eq!(std::fs::read(&archive).unwrap(), archive_bytes);
    assert!(source.join("src/secretname.rs").exists());

    let history = text(&base.run(Some(KEY_A), &["history", "--json"]).stdout);
    assert_eq!(
        query(
            &history,
            "[(o['state'], o['reversible'], o['reversed']) for o in value['operations']]"
        ),
        "[('reversed', False, 4)]"
    );
    let again = base.run(Some(KEY_A), &["undo", &id, "--json"]);
    assert_eq!(again.status.code(), Some(1));
    assert_eq!(
        query(&text(&again.stdout), "value['reason']"),
        "nothing_to_do"
    );
    let newest = base.run(Some(KEY_A), &["undo"]);
    assert_eq!(newest.status.code(), Some(1), "{}", text(&newest.stderr));
}

#[test]
fn undo_refuses_an_extraction_that_was_edited_or_added_to_and_removes_nothing() {
    for change in ["edit", "add", "replace"] {
        let base = Base::new("undo-unpack-changed");
        let source = project(&base, "proj");
        let archive = base.dir.join("proj.tar.gz");
        packed(&base, &source, &archive, &["--no-journal"]);
        let dest = base.dir.join("out");
        let id = undo_id(&unpacked(&base, &archive, &dest, &[]));
        match change {
            "edit" => std::fs::write(dest.join("README.md"), "my own edits\n").unwrap(),
            "add" => std::fs::write(dest.join("src/mine.txt"), "my new file\n").unwrap(),
            _ => {
                // Same bytes, new inode: written beside it and renamed over,
                // so ext4 cannot reuse the old inode number for it.
                std::fs::write(dest.join("README.md.copy"), "private readme\n").unwrap();
                std::fs::rename(dest.join("README.md.copy"), dest.join("README.md")).unwrap();
            }
        }
        let before = tree(&dest);
        let state = snapshot(&base.state());
        for args in [&["undo", id.as_str(), "--json"][..], &["undo", "--json"]] {
            let out = base.run(Some(KEY_A), args);
            assert_eq!(
                out.status.code(),
                Some(3),
                "{change}: {}",
                text(&out.stderr)
            );
            assert_eq!(
                query(
                    &text(&out.stdout),
                    "(value['status'], value['reason'], value['removed_files'], value['removed_directories'])"
                ),
                "('refused', 'output_changed', 0, 0)",
                "{change}"
            );
            assert_eq!(
                query(&text(&out.stdout), "value['modified'] + value['added']"),
                "1",
                "{change}"
            );
            assert!(
                text(&out.stderr).contains("Nothing was removed"),
                "{change}: {}",
                text(&out.stderr)
            );
            assert_eq!(
                tree(&dest),
                before,
                "{change}: a refused undo removed something"
            );
            assert_eq!(
                snapshot(&base.state()),
                state,
                "{change}: a refused undo changed its record"
            );
        }
        // Still on record as reversible: put right, it can be undone.
        let history = text(&base.run(Some(KEY_A), &["history", "--json"]).stdout);
        assert_eq!(
            query(&history, "value['operations'][0]['reversible']"),
            "True"
        );
    }
}

#[test]
fn undo_removes_an_unchanged_archive_and_refuses_a_changed_one() {
    let base = Base::new("undo-pack");
    let source = project(&base, "proj");
    let source_before = tree(&source);
    let archive = base.dir.join("proj.tar.gz");
    let manifest = base.dir.join("proj.manifest.json");
    let json = packed(
        &base,
        &source,
        &archive,
        &["--manifest", manifest.to_str().unwrap()],
    );
    let id = undo_id(&json);
    let sha = query(&json, "value['details']['sha256']");

    // Appended to: not the archive pack made.
    let original = std::fs::read(&archive).unwrap();
    let mut longer = original.clone();
    longer.extend_from_slice(b"trailing bytes");
    std::fs::write(&archive, &longer).unwrap();
    let refused = base.run(Some(KEY_A), &["undo", &id, "--json"]);
    assert_eq!(refused.status.code(), Some(3), "{}", text(&refused.stderr));
    assert_eq!(
        query(
            &text(&refused.stdout),
            "(value['reason'], value['modified'])"
        ),
        "('output_changed', 1)"
    );
    assert_eq!(std::fs::read(&archive).unwrap(), longer);
    assert!(manifest.exists(), "a refused undo removed the manifest");

    // A copy with the right bytes under the same name is a different file.
    // It is written while the original still exists and renamed over it, so
    // it gets a new inode: ext4 can hand a freed inode number straight back,
    // and a byte-identical file on the same inode in the same second cannot
    // be told apart (see `a_replaced_file_or_folder_refuses` in etude-core).
    let copy = base.dir.join("proj.tar.gz.copy");
    std::fs::write(&copy, &original).unwrap();
    std::fs::rename(&copy, &archive).unwrap();
    let refused = base.run(Some(KEY_A), &["undo", &id, "--json"]);
    assert_eq!(refused.status.code(), Some(3));
    assert!(archive.exists() && manifest.exists());
    let _ = sha;

    // A fresh pack, left alone, is removed with its manifest.
    std::fs::remove_file(&archive).unwrap();
    std::fs::remove_file(&manifest).unwrap();
    let json = packed(
        &base,
        &source,
        &archive,
        &["--manifest", manifest.to_str().unwrap()],
    );
    let fresh = undo_id(&json);
    let out = base.run(Some(KEY_A), &["undo", &fresh]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("removed 2 files and 0 folders"));
    assert!(!archive.exists() && !manifest.exists());
    assert_eq!(tree(&source), source_before, "undo touched the source");
}

#[test]
fn no_journal_and_dry_runs_leave_no_record_and_another_key_cannot_undo() {
    let base = Base::new("undo-none");
    let source = project(&base, "proj");
    let archive = base.dir.join("proj.tar");
    let json = packed(&base, &source, &archive, &["--no-journal"]);
    assert_eq!(
        query(
            &json,
            "(value['details']['undo'], value['recovery']['operation'])"
        ),
        "({'recorded': False, 'reason': 'no_journal'}, '')"
    );
    let json = unpacked(&base, &archive, &base.dir.join("out"), &["--no-journal"]);
    assert_eq!(
        query(&json, "value['details']['undo']"),
        "{'recorded': False, 'reason': 'no_journal'}"
    );
    for args in [
        &["pack", source.to_str().unwrap(), "--dry-run", "--json"][..],
        &["unpack", archive.to_str().unwrap(), "--list", "--json"],
    ] {
        let out = base.run(Some(KEY_A), args);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    }
    assert!(
        !base.state().exists(),
        "a run that keeps no record made a state folder"
    );
    assert_eq!(base.run(Some(KEY_A), &["undo"]).status.code(), Some(1));

    // Recorded under one key; another key cannot read it, and removes nothing.
    let recorded = base.dir.join("kept.tar");
    let id = undo_id(&packed(&base, &source, &recorded, &[]));
    let other = base.run(Some(KEY_B), &["undo", &id, "--json"]);
    assert_eq!(other.status.code(), Some(3), "{}", text(&other.stderr));
    assert_eq!(
        query(&text(&other.stdout), "value['reason']"),
        "journal_unreadable"
    );
    assert!(recorded.exists());
}

/// Exit 0 means `etudes undo` can take it back. A key that cannot be used is
/// found before anything is written, so pack and unpack refuse as stash does.
#[test]
fn an_unusable_key_refuses_pack_and_unpack_before_anything_is_written() {
    let base = Base::new("undo-nokey");
    let source = project(&base, "proj");
    let archive = base.dir.join("proj.tar");
    let before = tree(&base.dir);
    let out = base.run(
        Some("not-a-key"),
        &[
            "pack",
            source.to_str().unwrap(),
            "-o",
            archive.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert_eq!(
        query(
            &text(&out.stdout),
            "(value['status'], value['reason']['code'], value['reason']['retry'], value['reason']['subject']['kind'])"
        ),
        "('refused', 'journal_key_unavailable', 'after_change', 'journal')"
    );
    assert_eq!(tree(&base.dir), before, "a refused pack wrote something");
    let stderr = text(&out.stderr);
    assert!(stderr.contains("Nothing was changed."), "{stderr}");
    assert!(stderr.contains("--no-journal"), "{stderr}");
    assert!(!stderr.contains("not-a-key"));

    // An archive to extract, made with a key that works.
    packed(&base, &source, &archive, &[]);
    let before = tree(&base.dir);
    let out_dir = base.dir.join("out");
    let extract = [
        "unpack",
        archive.to_str().unwrap(),
        "--into",
        out_dir.to_str().unwrap(),
        "--json",
    ];
    let out = base.run(Some("not-a-key"), &extract);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert_eq!(
        query(
            &text(&out.stdout),
            "(value['status'], value['reason']['code'])"
        ),
        "('refused', 'journal_key_unavailable')"
    );
    assert_eq!(tree(&base.dir), before, "a refused unpack wrote something");
    assert!(text(&out.stderr).contains("Nothing was changed."));

    // --no-journal is the one way to work without undo, and it needs no key.
    let mut unrecorded = extract.to_vec();
    unrecorded.push("--no-journal");
    let out = base.run(Some("not-a-key"), &unrecorded);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(out_dir.join("README.md").exists());
    assert_eq!(
        query(&text(&out.stdout), "value['details']['undo']"),
        "{'recorded': False, 'reason': 'no_journal'}"
    );
    let second = base.dir.join("second.tar");
    let out = base.run(
        Some("not-a-key"),
        &[
            "pack",
            source.to_str().unwrap(),
            "-o",
            second.to_str().unwrap(),
            "--no-journal",
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(second.exists());
    // A dry run writes nothing, so it asks for no key.
    let out = base.run(
        Some("not-a-key"),
        &["pack", source.to_str().unwrap(), "--dry-run", "--json"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
}

/// The record goes in the state folder. A state folder that cannot be written
/// is found before the work, like the key, so nothing is extracted or packed.
#[test]
fn a_store_that_cannot_be_written_refuses_before_anything_is_written() {
    let base = Base::new("undo-nostore");
    let source = project(&base, "proj");
    let archive = base.dir.join("proj.tar");
    packed(&base, &source, &archive, &[]);
    // A file where the journal store belongs: the key is fine, the store is not.
    let blocked = base.dir.join("state-file");
    std::fs::write(&blocked, b"not a folder").unwrap();
    let before = tree(&base.dir);
    let run = |args: &[&str]| {
        base.command(Some(KEY_A))
            .env("ETUDE_STATE_DIR", &blocked)
            .args(args)
            .output()
            .unwrap()
    };
    let second = base.dir.join("second.tar");
    let out_dir = base.dir.join("out");
    for args in [
        &[
            "pack",
            source.to_str().unwrap(),
            "-o",
            second.to_str().unwrap(),
            "--json",
        ][..],
        &[
            "unpack",
            archive.to_str().unwrap(),
            "--into",
            out_dir.to_str().unwrap(),
            "--json",
        ],
    ] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
        assert_eq!(
            query(
                &text(&out.stdout),
                "(value['status'], value['reason']['code'], value['reason']['subject']['kind'])"
            ),
            "('refused', 'journal_write_failed', 'journal')"
        );
        let stderr = text(&out.stderr);
        assert!(stderr.contains("Nothing was changed."), "{stderr}");
        assert!(stderr.contains("--no-journal"), "{stderr}");
        assert_eq!(tree(&base.dir), before, "{args:?} wrote something");
    }
    // --no-journal needs no store.
    let out = run(&[
        "unpack",
        archive.to_str().unwrap(),
        "--into",
        out_dir.to_str().unwrap(),
        "--no-journal",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(out_dir.join("README.md").exists());
}

/// Run `etudes ARGS` with a file size limit smaller than one undo record. A
/// write past the limit fails as a write to a full disk does; the small
/// output and the piped result are not affected.
fn run_with_small_file_limit(base: &Base, args: &[&str]) -> std::process::Output {
    let etudes = common::etudes_path();
    let mut shell = std::process::Command::new("/bin/sh");
    common::test_tool::with_test_key(&mut shell)
        // 1536 or 3072 bytes, as the shell counts blocks; a record is over 4096.
        .args(["-c", "ulimit -f 3; trap '' XFSZ; exec \"$@\"", "sh"])
        .arg(etudes)
        .args(args)
        .env("ETUDE_STATE_DIR", base.state())
        .env("ETUDE_JOURNAL_KEY", KEY_A)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

/// The record is written after the output is published, because it holds the
/// output's identity. The key and the store were checked first, and the write
/// can still fail, as when the disk fills. The output stays, and the run is
/// not a success: an agent that reads only the exit code is not told it has
/// an undo it does not have. A failed save leaves no partial record behind.
#[test]
fn a_record_that_cannot_be_written_leaves_the_output_and_exits_incomplete() {
    let base = Base::new("undo-norecord");
    let incomplete = "(value['status'], value['reason']['code'], value['reason']['subject']['kind'], value['details']['undo'], value['recovery']['operation'])";
    let expected = "('incomplete', 'journal_write_failed', 'journal', {'recorded': False, 'reason': 'record_not_saved'}, '')";

    let archive = base.dir.join("small.zip");
    let made = std::process::Command::new("python3")
        .args([
            "-c",
            "import stat, sys, zipfile\n\
             with zipfile.ZipFile(sys.argv[1], 'w') as z:\n\
             \x20   info = zipfile.ZipInfo('a.txt'); info.create_system = 3\n\
             \x20   info.external_attr = (stat.S_IFREG | 0o644) << 16\n\
             \x20   z.writestr(info, 'abc')\n",
            archive.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(made.success());
    let out_dir = base.dir.join("out");
    let extract = [
        "unpack",
        archive.to_str().unwrap(),
        "--into",
        out_dir.to_str().unwrap(),
    ];
    let mut with_json = extract.to_vec();
    with_json.push("--json");
    let out = run_with_small_file_limit(&base, &with_json);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    assert_eq!(std::fs::read(out_dir.join("a.txt")).unwrap(), b"abc");
    assert_eq!(query(&text(&out.stdout), incomplete), expected);
    assert!(text(&out.stderr).contains("no undo record was saved"));
    assert_eq!(files_in(&base.state()), Vec::<String>::new());

    // Without --json the exit code says the same, and no undo step is offered.
    let plain_dir = base.dir.join("plain");
    let mut plain = extract.to_vec();
    plain[3] = plain_dir.to_str().unwrap();
    let out = run_with_small_file_limit(&base, &plain);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    assert!(plain_dir.join("a.txt").exists());
    assert!(!text(&out.stdout).contains("etudes undo"));

    let source = project(&base, "proj");
    let packed_to = base.dir.join("proj.tar.gz");
    let out = run_with_small_file_limit(
        &base,
        &[
            "pack",
            source.to_str().unwrap(),
            "-o",
            packed_to.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    assert!(
        packed_to.symlink_metadata().is_ok(),
        "the published archive was taken away"
    );
    assert_eq!(query(&text(&out.stdout), incomplete), expected);
    assert!(text(&out.stderr).contains("no undo record was saved"));
    assert_eq!(files_in(&base.state()), Vec::<String>::new());
}

/// An archive can hold a file whose mode lets nobody read it, even its owner.
/// It is still recorded and still undoable, and its mode is left as archived.
#[test]
fn a_file_nobody_can_read_is_still_recorded_and_undone() {
    use std::os::unix::fs::PermissionsExt;
    let base = Base::new("undo-unreadable");
    let probe = base.dir.join("probe");
    std::fs::write(&probe, b"x").unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&probe).is_ok() {
        // The superuser reads through mode bits; the condition cannot be set up.
        return;
    }
    let archive = base.dir.join("locked.tar");
    let made = std::process::Command::new("python3")
        .args([
            "-c",
            "import io, sys, tarfile\n\
             with tarfile.open(sys.argv[1], 'w') as t:\n\
             \x20   for name, mode in (('a.txt', 0o644), ('locked.txt', 0o000)):\n\
             \x20       info = tarfile.TarInfo(name); info.size = 3; info.mode = mode\n\
             \x20       t.addfile(info, io.BytesIO(b'abc'))\n",
            archive.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(made.success());
    let out_dir = base.dir.join("out");
    let result = unpacked(&base, &archive, &out_dir, &[]);
    let id = query(&result, "value['details']['undo']['id']");
    let locked = out_dir.join("locked.txt");
    assert_eq!(
        locked.symlink_metadata().unwrap().permissions().mode() & 0o7777,
        0o000
    );
    let out = base.run(Some(KEY_A), &["undo", &id, "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(out_dir.symlink_metadata().is_err(), "undo left the folder");
}

#[test]
fn sweep_forget_removes_unpack_and_pack_records_and_what_they_made_stays() {
    let base = Base::new("forget-outputs");
    let source = project(&base, "proj");
    let archive = base.dir.join("proj.tar");
    packed(&base, &source, &archive, &[]);
    unpacked(&base, &archive, &base.dir.join("out"), &[]);
    let item = base.stashable("share");
    base.stash_select(Some(KEY_A), &item);
    assert_eq!(snapshot(&base.state()).len(), 3);

    let out = base.run(Some(KEY_A), &["sweep", "forget", "--yes"]);
    assert!(
        text(&out.stdout).contains("Removed 2 journals"),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    let left: Vec<String> = snapshot(&base.state()).into_keys().collect();
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].starts_with("stash-"), "{left:?}");
    assert!(archive.exists() && base.dir.join("out/README.md").exists());
    let history = text(&base.run(Some(KEY_A), &["history", "--json"]).stdout);
    assert_eq!(
        query(&history, "[o['tool'] for o in value['operations']]"),
        "['stash']"
    );
}

#[cfg(unix)]
#[test]
fn undo_unpack_leaves_extracted_directory_needed_by_another_live_stash() {
    use std::os::unix::fs::MetadataExt;
    let base = Base::new("undo-unpack-stash-parent");
    let source = project(&base, "proj");
    let archive = base.dir.join("proj.tar.gz");
    packed(&base, &source, &archive, &["--no-journal"]);
    let dest = base.dir.join("out");
    let unpack_id = undo_id(&unpacked(&base, &archive, &dest, &[]));
    let target = dest.join("src/secretname.rs");
    let parent = dest.join("src");
    let parent_meta = std::fs::symlink_metadata(&parent).unwrap();
    let dest_meta = std::fs::symlink_metadata(&dest).unwrap();

    let stash_hold = base.dir.join("stash-hold");
    std::fs::create_dir_all(&stash_hold).unwrap();
    let stash_out = base.run(
        Some(KEY_A),
        &[
            "stash",
            "select",
            "--into",
            stash_hold.to_str().unwrap(),
            target.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(
        stash_out.status.code(),
        Some(0),
        "{}",
        text(&stash_out.stderr)
    );
    let stash_id = query(&text(&stash_out.stdout), "value['details']['stash_id']");
    assert!(!target.exists());

    // `etudes undo` on the unpack record must not delete `dest/src` (or `dest`)
    // while `stash_id` needs `dest/src` intact as its authenticated origin parent.
    let undo_out = base.run(Some(KEY_A), &["undo", &unpack_id, "--json"]);
    assert_eq!(
        undo_out.status.code(),
        Some(3),
        "{}",
        text(&undo_out.stderr)
    );
    let after_parent = std::fs::symlink_metadata(&parent).unwrap();
    let after_dest = std::fs::symlink_metadata(&dest).unwrap();
    assert_eq!(
        (after_parent.dev(), after_parent.ino()),
        (parent_meta.dev(), parent_meta.ino())
    );
    assert_eq!(
        (after_dest.dev(), after_dest.ino()),
        (dest_meta.dev(), dest_meta.ino())
    );
    assert!(dest.join("README.md").exists());

    // Popping the stash restores `src/secretname.rs` into the preserved parent.
    let pop_out = base.run(Some(KEY_A), &["stash", "pop", "--id", &stash_id, "--json"]);
    assert_eq!(pop_out.status.code(), Some(0), "{}", text(&pop_out.stderr));
    assert_eq!(std::fs::read(&target).unwrap(), b"fn main() {}\n");

    // Once the stash is no longer live, undoing the unpack succeeds cleanly.
    let retry_undo = base.run(Some(KEY_A), &["undo", &unpack_id, "--json"]);
    assert_eq!(
        retry_undo.status.code(),
        Some(0),
        "{}",
        text(&retry_undo.stderr)
    );
    assert!(!dest.exists());
}

#[test]
fn output_provenance_from_pack_or_nested_unpack_does_not_block_undo() {
    // 1. `unpack` -> `pack` the extracted folder (with journaling on) must not block `etudes undo`.
    let base = Base::new("output-provenance");
    let source = project(&base, "proj");
    let archive = base.dir.join("proj.tar.gz");
    packed(&base, &source, &archive, &["--no-journal"]);
    let out = base.dir.join("out");
    let unpack_id = undo_id(&unpacked(&base, &archive, &out, &[]));
    let backup = base.dir.join("backup.tar.gz");
    packed(&base, &out, &backup, &[]);

    let undo_out = base.run(Some(KEY_A), &["undo", &unpack_id, "--json"]);
    assert_eq!(
        undo_out.status.code(),
        Some(0),
        "{}",
        text(&undo_out.stderr)
    );
    assert!(!out.exists(), "unpack folder was left behind after pack");
    assert!(backup.exists(), "packed backup vanished");

    // 2. `unpack` outer archive containing `inner.tar.gz` -> `unpack` `outer_out/inner.tar.gz`
    //    must not block `etudes undo` on the outer extraction.
    let inner_src = project(&base, "inner-src");
    let outer_src = base.dir.join("outer-src");
    std::fs::create_dir_all(&outer_src).unwrap();
    std::fs::write(outer_src.join("outer.txt"), b"outer").unwrap();
    packed(
        &base,
        &inner_src,
        &outer_src.join("inner.tar.gz"),
        &["--no-journal"],
    );
    let outer_archive = base.dir.join("outer.tar.gz");
    packed(&base, &outer_src, &outer_archive, &["--no-journal"]);

    let outer_out = base.dir.join("outer-out");
    let outer_id = undo_id(&unpacked(&base, &outer_archive, &outer_out, &[]));
    let inner_out = base.dir.join("inner-out");
    unpacked(&base, &outer_out.join("inner.tar.gz"), &inner_out, &[]);

    let undo_outer = base.run(Some(KEY_A), &["undo", &outer_id, "--json"]);
    assert_eq!(
        undo_outer.status.code(),
        Some(0),
        "{}",
        text(&undo_outer.stderr)
    );
    assert!(!outer_out.exists(), "outer extraction stayed behind");
    assert!(inner_out.join("src/secretname.rs").exists());

    // 3. `sweep apply` -> `pack` the created Documents folder must not hold Documents empty on `sweep undo`.
    let sweep_dir = base.sweepable("sweep-tree");
    base.sweep_apply(Some(KEY_A), &sweep_dir);
    assert!(sweep_dir.join("Documents").is_dir());
    let docs_archive = base.dir.join("docs.tar.gz");
    packed(&base, &sweep_dir.join("Documents"), &docs_archive, &[]);

    let undo_sweep = base.run(
        Some(KEY_A),
        &["sweep", "undo", sweep_dir.to_str().unwrap(), "--json"],
    );
    assert_eq!(
        undo_sweep.status.code(),
        Some(0),
        "{}",
        text(&undo_sweep.stderr)
    );
    assert_eq!(
        query(
            &text(&undo_sweep.stdout),
            "value['details']['directories_left_for_journals']"
        ),
        "0"
    );
    assert!(!sweep_dir.join("Documents").exists());
    assert!(docs_archive.exists());
}

#[test]
fn undo_pack_refuses_while_live_stash_holds_archive_and_succeeds_after_pop() {
    let base = Base::new("undo-pack-stash-file");
    let source = project(&base, "proj");
    let holder = base.dir.join("holder");
    std::fs::create_dir_all(&holder).unwrap();
    let archive = holder.join("proj.tar.gz");
    let pack_id = undo_id(&packed(&base, &source, &archive, &[]));

    let stash_out = base.run(Some(KEY_A), &["stash", holder.to_str().unwrap(), "--json"]);
    assert_eq!(
        stash_out.status.code(),
        Some(0),
        "{}",
        text(&stash_out.stderr)
    );
    let stash_id = query(&text(&stash_out.stdout), "value['details']['stash_id']");
    assert!(!archive.exists());

    // Undoing the pack while the live stash holds the archive must refuse incomplete
    // without marking the pack record reversed or consuming it.
    let blocked = base.run(Some(KEY_A), &["undo", &pack_id, "--json"]);
    assert_eq!(blocked.status.code(), Some(3), "{}", text(&blocked.stderr));
    assert_eq!(
        query(
            &text(&blocked.stdout),
            "(value['status'], value['removed_files'], value['already_gone'])"
        ),
        "('incomplete', 0, 0)"
    );

    let pop = base.run(Some(KEY_A), &["stash", "pop", "--id", &stash_id, "--json"]);
    assert_eq!(pop.status.code(), Some(0), "{}", text(&pop.stderr));
    assert!(archive.exists());

    let redo = base.run(Some(KEY_A), &["undo", &pack_id, "--json"]);
    assert_eq!(redo.status.code(), Some(0), "{}", text(&redo.stderr));
    assert_eq!(query(&text(&redo.stdout), "value['removed_files']"), "1");
    assert!(!archive.exists());
}

#[test]
fn undo_pack_refuses_while_live_sweep_depends_on_archive() {
    // 1. Cross-platform: sweep moves the packed archive alongside 2 peer archives into Archives/.
    let base = Base::new("undo-pack-sweep-move");
    let source = project(&base, "proj");
    let sweep_dir = base.dir.join("sweep-dir");
    std::fs::create_dir_all(&sweep_dir).unwrap();
    std::fs::write(sweep_dir.join("peer-1.tar.gz"), b"peer1").unwrap();
    std::fs::write(sweep_dir.join("peer-2.tar.gz"), b"peer2").unwrap();
    let archive = sweep_dir.join("proj.tar.gz");
    let pack_id = undo_id(&packed(&base, &source, &archive, &[]));

    base.sweep_apply(Some(KEY_A), &sweep_dir);
    let moved_archive = sweep_dir.join("Archives/proj.tar.gz");
    assert!(moved_archive.exists());

    let blocked = base.run(Some(KEY_A), &["undo", &pack_id, "--json"]);
    assert_eq!(blocked.status.code(), Some(3), "{}", text(&blocked.stderr));
    assert_eq!(
        query(
            &text(&blocked.stdout),
            "(value['status'], value['removed_files'], value['already_gone'])"
        ),
        "('incomplete', 0, 0)"
    );
    assert!(moved_archive.exists());

    let sweep_undo = base.run(
        Some(KEY_A),
        &["sweep", "undo", sweep_dir.to_str().unwrap(), "--json"],
    );
    assert_eq!(
        sweep_undo.status.code(),
        Some(0),
        "{}",
        text(&sweep_undo.stderr)
    );
    assert!(archive.exists());

    let finish_pack = base.run(Some(KEY_A), &["undo", &pack_id, "--json"]);
    assert_eq!(
        finish_pack.status.code(),
        Some(0),
        "{}",
        text(&finish_pack.stderr)
    );
    assert_eq!(
        query(&text(&finish_pack.stdout), "value['removed_files']"),
        "1"
    );
    assert!(!archive.exists());

    // 2. macOS Finder-tags: sweep --scheme tags attaches a tag to the packed archive in place.
    #[cfg(target_os = "macos")]
    {
        let tag_base = Base::new("undo-pack-sweep-tags");
        let tag_source = project(&tag_base, "proj");
        let tag_dir = tag_base.dir.join("tag-dir");
        std::fs::create_dir_all(&tag_dir).unwrap();
        std::fs::write(tag_dir.join("peer-1.tar"), b"peer1").unwrap();
        std::fs::write(tag_dir.join("peer-2.tar"), b"peer2").unwrap();
        let tar_archive = tag_dir.join("proj.tar");
        let tar_pack_id = undo_id(&packed(&tag_base, &tag_source, &tar_archive, &[]));

        let plan_path = tag_base.dir.join("tags.plan");
        let export = tag_base.run(
            Some(KEY_A),
            &[
                "sweep",
                tag_dir.to_str().unwrap(),
                "--scheme",
                "tags",
                "--since",
                "0",
                "--map",
                "tar=Blue",
                "--export-plan",
                plan_path.to_str().unwrap(),
                "--json",
            ],
        );
        assert_eq!(export.status.code(), Some(0), "{}", text(&export.stderr));
        let digest = query(
            &text(&export.stdout),
            "value['details']['binding']['plan_digest']",
        );

        let apply_tags = tag_base.run(
            Some(KEY_A),
            &[
                "sweep",
                "apply",
                "--plan",
                plan_path.to_str().unwrap(),
                "--plan-digest",
                &digest,
                "--yes",
                "--json",
            ],
        );
        assert_eq!(
            apply_tags.status.code(),
            Some(0),
            "{}",
            text(&apply_tags.stderr)
        );

        let blocked_tags = tag_base.run(Some(KEY_A), &["undo", &tar_pack_id, "--json"]);
        assert_eq!(
            blocked_tags.status.code(),
            Some(3),
            "{}",
            text(&blocked_tags.stderr)
        );
        assert_eq!(
            query(
                &text(&blocked_tags.stdout),
                "(value['status'], value['removed_files'], value['already_gone'])"
            ),
            "('incomplete', 0, 0)"
        );
        assert!(tar_archive.exists());

        let undo_tags = tag_base.run(
            Some(KEY_A),
            &["sweep", "undo", tag_dir.to_str().unwrap(), "--json"],
        );
        assert_eq!(
            undo_tags.status.code(),
            Some(0),
            "{}",
            text(&undo_tags.stderr)
        );
        assert!(tar_archive.exists());

        let finish_tagged_pack = tag_base.run(Some(KEY_A), &["undo", &tar_pack_id, "--json"]);
        assert_eq!(
            finish_tagged_pack.status.code(),
            Some(0),
            "{}",
            text(&finish_tagged_pack.stderr)
        );
        assert_eq!(
            query(&text(&finish_tagged_pack.stdout), "value['removed_files']"),
            "1"
        );
        assert!(!tar_archive.exists());
    }
}

#[test]
fn repacking_a_stashed_pathname_allows_undoing_second_pack_then_popping_stash() {
    let base = Base::new("repack-stashed-path");
    let source1 = project(&base, "proj1");
    let source2 = project(&base, "proj2");
    std::fs::write(source2.join("extra.txt"), b"second archive content").unwrap();

    let holder = base.dir.join("holder");
    std::fs::create_dir_all(&holder).unwrap();
    let archive = holder.join("arc.tar.gz");
    let pack1_id = undo_id(&packed(&base, &source1, &archive, &[]));
    let orig_bytes = std::fs::read(&archive).unwrap();

    let stash_out = base.run(Some(KEY_A), &["stash", holder.to_str().unwrap(), "--json"]);
    assert_eq!(
        stash_out.status.code(),
        Some(0),
        "{}",
        text(&stash_out.stderr)
    );
    let stash_id = query(&text(&stash_out.stdout), "value['details']['stash_id']");
    assert!(!archive.exists());

    // Pack new content to the vacated pathname while the stash holds the first archive.
    let pack2_id = undo_id(&packed(&base, &source2, &archive, &[]));
    assert_ne!(std::fs::read(&archive).unwrap(), orig_bytes);

    let undo2 = base.run(Some(KEY_A), &["undo", &pack2_id, "--json"]);
    assert_eq!(undo2.status.code(), Some(0), "{}", text(&undo2.stderr));
    assert_eq!(query(&text(&undo2.stdout), "value['removed_files']"), "1");
    assert!(!archive.exists());

    let pop = base.run(Some(KEY_A), &["stash", "pop", "--id", &stash_id, "--json"]);
    assert_eq!(pop.status.code(), Some(0), "{}", text(&pop.stderr));
    assert_eq!(std::fs::read(&archive).unwrap(), orig_bytes);

    let undo1 = base.run(Some(KEY_A), &["undo", &pack1_id, "--json"]);
    assert_eq!(undo1.status.code(), Some(0), "{}", text(&undo1.stderr));
    assert_eq!(query(&text(&undo1.stdout), "value['removed_files']"), "1");
    assert!(!archive.exists());
}

#[test]
fn stash_gc_refuses_to_delete_files_owned_by_live_sweep_journal() {
    let base = Base::new("gc-live-sweep-files");
    let sweep_dir = base.sweepable("desk");
    base.sweep_apply(Some(KEY_A), &sweep_dir);
    let docs = sweep_dir.join("Documents");
    for i in 1..=3 {
        assert!(docs.join(format!("secretname_{i}.pdf")).exists());
    }

    let stash_out = base.run(
        Some(KEY_A),
        &[
            "stash",
            docs.to_str().unwrap(),
            "--ttl",
            "0m",
            "--no-gc",
            "--json",
        ],
    );
    assert_eq!(
        stash_out.status.code(),
        Some(0),
        "{}",
        text(&stash_out.stderr)
    );
    let stash_id = query(&text(&stash_out.stdout), "value['details']['stash_id']");

    for args in [
        vec!["stash", "gc", "--dry-run", "--json"],
        vec!["stash", "gc", "--json"],
    ] {
        let gc = base.run(Some(KEY_A), &args);
        assert_eq!(gc.status.code(), Some(2), "{}", text(&gc.stderr));
        assert_eq!(
            query(&text(&gc.stdout), "value['reason']['code']"),
            "unsafe_input"
        );
        assert_eq!(
            query(&text(&gc.stdout), "value['details']['purged_items']"),
            "0"
        );
    }

    let pop = base.run(Some(KEY_A), &["stash", "pop", "--id", &stash_id, "--json"]);
    assert_eq!(pop.status.code(), Some(0), "{}", text(&pop.stderr));
    for i in 1..=3 {
        assert!(docs.join(format!("secretname_{i}.pdf")).exists());
    }

    let sweep_undo = base.run(
        Some(KEY_A),
        &["sweep", "undo", sweep_dir.to_str().unwrap(), "--json"],
    );
    assert_eq!(
        sweep_undo.status.code(),
        Some(0),
        "{}",
        text(&sweep_undo.stderr)
    );
    for i in 1..=3 {
        assert_eq!(
            std::fs::read_to_string(sweep_dir.join(format!("secretname_{i}.pdf"))).unwrap(),
            format!("document {i}")
        );
    }
}

#[test]
fn unpacking_at_a_stashed_directory_path_allows_undoing_unpack_then_popping_stash() {
    let base = Base::new("unpack-at-stashed-dir");
    let source = project(&base, "src-archive");
    std::fs::create_dir_all(source.join("nested")).unwrap();
    std::fs::write(source.join("nested/new.txt"), b"from-archive").unwrap();
    let archive = base.dir.join("payload.tar.gz");
    let _pack_id = undo_id(&packed(&base, &source, &archive, &[]));

    let holder = base.dir.join("holder");
    let sub = holder.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("old.txt"), b"original-stashed").unwrap();

    let stash_out = base.run(Some(KEY_A), &["stash", holder.to_str().unwrap(), "--json"]);
    assert_eq!(
        stash_out.status.code(),
        Some(0),
        "{}",
        text(&stash_out.stderr)
    );
    let stash_id = query(&text(&stash_out.stdout), "value['details']['stash_id']");
    assert!(!sub.exists());

    // Unpack into the vacated directory pathname while the original folder is stashed.
    let unpack_id = undo_id(&unpacked(&base, &archive, &sub, &[]));
    assert!(sub.join("src/secretname.rs").exists());
    assert_eq!(
        std::fs::read_to_string(sub.join("nested/new.txt")).unwrap(),
        "from-archive"
    );

    let undo_unpack = base.run(Some(KEY_A), &["undo", &unpack_id, "--json"]);
    assert_eq!(
        undo_unpack.status.code(),
        Some(0),
        "{}",
        text(&undo_unpack.stderr)
    );
    assert!(!sub.exists());

    let pop = base.run(Some(KEY_A), &["stash", "pop", "--id", &stash_id, "--json"]);
    assert_eq!(pop.status.code(), Some(0), "{}", text(&pop.stderr));
    assert_eq!(
        std::fs::read_to_string(sub.join("old.txt")).unwrap(),
        "original-stashed"
    );
    assert!(!sub.join("nested").exists());
}
