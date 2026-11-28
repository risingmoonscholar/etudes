//! `etudes history` and `etudes undo`: one log across sweep and stash, read
//! without creating anything, and undo handed to the tool that wrote the record.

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
        &["history", "--tool", "unpack"][..],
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
    assert!(text(&out.stdout).contains("No sweep or stash operation is on record."));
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
    assert!(text(&unknown.stderr).contains("no sweep or stash record has that id"));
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
    assert!(text(&out.stderr).contains("No sweep or stash operation is on record"));
    assert!(!base.state().exists());
}
