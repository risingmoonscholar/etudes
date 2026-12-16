//! `--reason`, bytes and age in `status`/`list`, restore by file name, and
//! opt-in `--ttl` with `stash gc`.
#[path = "../../etude-cli-support/test-support/test_tool.rs"]
mod test_tool;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "stash-ergonomics-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("tree")).unwrap();
        fs::create_dir_all(root.join("other")).unwrap();
        fs::create_dir_all(root.join("holding")).unwrap();
        Self(root.canonicalize().unwrap())
    }
    fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }
    fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }
    fn run(&self, args: &[&str]) -> Output {
        self.run_with_key(&"3c".repeat(32), args)
    }
    fn run_with_key(&self, key: &str, args: &[&str]) -> Output {
        test_tool::keyed_tool(env!("CARGO_BIN_EXE_stash"))
            .env("ETUDE_STATE_DIR", self.0.join("state"))
            .env("ETUDE_JOURNAL_KEY", key)
            .current_dir(&self.0)
            .stdin(Stdio::null())
            .args(args)
            .output()
            .unwrap()
    }
    fn stash(&self, folder: &str, extra: &[&str]) -> String {
        let folder = self.path(folder);
        let mut args = vec![folder.to_str().unwrap(), "--json"];
        args.extend_from_slice(extra);
        let out = self.run(&args);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        query(&out, "value['details']['stash_id']")
    }
    fn journals(&self) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = fs::read_dir(self.0.join("state"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "journal"))
            .collect();
        found.sort();
        found
    }
    /// Every path under the fixture, with its kind and file bytes.
    fn snapshot(&self) -> String {
        let out = Command::new("python3")
            .args([
                "-c",
                "import os,sys,hashlib,json\n\
                 root=sys.argv[1]; rows=[]\n\
                 for d,ds,fs in os.walk(root):\n\
                 \x20 for n in sorted(ds+fs):\n\
                 \x20  p=os.path.join(d,n); r=os.path.relpath(p,root)\n\
                 \x20  if os.path.islink(p): rows.append((r,'link',os.readlink(p)))\n\
                 \x20  elif os.path.isfile(p): rows.append((r,'file',hashlib.sha256(open(p,'rb').read()).hexdigest(),os.stat(p).st_mtime_ns))\n\
                 \x20  else: rows.append((r,'dir'))\n\
                 print(json.dumps(sorted(rows)))",
            ])
            .arg(&self.0)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out.stderr));
        text(&out.stdout)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn query(output: &Output, expression: &str) -> String {
    let mut child = Command::new("python3")
        .args([
            "-c",
            "import json,sys; value=json.load(sys.stdin); print(eval(sys.argv[1]))",
            expression,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&output.stdout)
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{expression}: {}\non {}",
        text(&out.stderr),
        text(&output.stdout)
    );
    text(&out.stdout).trim().to_owned()
}

fn holding(folder: &Path) -> PathBuf {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".stash-")
        })
        .expect("a holding folder")
}

#[test]
fn status_and_list_report_reason_bytes_and_age_and_change_nothing() {
    let f = Fixture::new();
    f.write("tree/five.txt", b"12345");
    f.write("tree/folder/inner/seven.bin", b"1234567");
    // A link is held as a link: the big file it points at is not counted.
    f.write("other/big.bin", &[0u8; 4096]);
    std::os::unix::fs::symlink(f.path("other/big.bin"), f.path("tree/link")).unwrap();
    let id = f.stash("tree", &["--reason", "screen share at 3"]);

    let before = f.snapshot();
    for command in [
        &["status", "--all", "--json"][..],
        &["list", "--all", "--json"],
    ] {
        let out = f.run(command);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert_eq!(
            query(
                &out,
                "[(r['id'], r['reason'], r['bytes'], r['bytes_complete'], r['expires_at'], r['expired']) for r in value['details']['stashes']]"
            ),
            format!("[('{id}', 'screen share at 3', 12, True, None, False)]")
        );
        assert_eq!(
            query(
                &out,
                "type(value['details']['stashes'][0]['age_seconds']).__name__"
            ),
            "int"
        );
    }
    let out = f.run(&["status", f.path("tree").to_str().unwrap(), "--json"]);
    assert_eq!(query(&out, "value['details']['bytes']"), "12");
    assert_eq!(
        query(&out, "value['details']['stashes'][0]['reason']"),
        "screen share at 3"
    );
    let human = f.run(&["list", "--all"]);
    let said = text(&human.stdout);
    assert!(
        said.contains(&format!("{id}: 12 bytes held, stashed ")),
        "{said}"
    );
    assert!(said.contains("reason: screen share at 3"), "{said}");
    let here = f.run(&["status", f.path("tree").to_str().unwrap()]);
    assert!(text(&here.stdout).contains("12 bytes held"));
    assert!(text(&here.stdout).contains(&format!("restore with stash pop --id {id}")));
    assert_eq!(f.snapshot(), before, "status or list changed something");
}

#[test]
fn a_stash_without_a_reason_lists_null_and_bad_reasons_or_ttls_move_nothing() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"a");
    let before = f.snapshot();
    let long = "x".repeat(257);
    for bad in [
        &["--reason", ""][..],
        &["--reason", "   "],
        &["--reason", "tab\there"],
        &["--reason", long.as_str()],
        &["--ttl", "soon"],
        &["--ttl"],
        &["--reason", "r", "--no-journal"],
        &["--ttl", "1d", "--no-journal"],
    ] {
        let mut args = vec![f.path("tree").to_str().unwrap().to_owned(), "--json".into()];
        args.extend(bad.iter().map(|s| s.to_string()));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = f.run(&args);
        assert_eq!(out.status.code(), Some(2), "{bad:?}: {}", text(&out.stderr));
        assert_eq!(f.snapshot(), before, "{bad:?} moved something");
    }
    let select = f.run(&[
        "select",
        f.path("tree/a.txt").to_str().unwrap(),
        "--reason",
        "\u{7}",
    ]);
    assert_eq!(select.status.code(), Some(2));
    assert_eq!(f.snapshot(), before);

    f.stash("tree", &[]);
    let out = f.run(&["status", "--all", "--json"]);
    assert_eq!(
        query(
            &out,
            "[(r['reason'], r['expires_at']) for r in value['details']['stashes']]"
        ),
        "[(None, None)]"
    );
}

/// macOS answers which accent form is which; elsewhere a name is its bytes.
#[cfg(target_os = "macos")]
#[test]
fn restore_one_item_typed_with_a_composed_accent_when_it_is_stored_decomposed() {
    let f = Fixture::new();
    let stored = "Cafe\u{301} menu.txt";
    let typed = "Caf\u{e9} menu.txt";
    f.write(&format!("tree/{stored}"), b"menu");
    f.write("tree/b.txt", b"bravo");
    let id = f.stash("tree", &[]);
    let out = f.run(&["pop", &id, typed, "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(fs::read(f.path("tree").join(stored)).unwrap(), b"menu");
    assert!(!f.path("tree/b.txt").exists());
}

#[test]
fn restore_one_item_by_name_or_with_file_and_refuse_an_unknown_name() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"alpha");
    f.write("tree/b.txt", b"bravo");
    f.write("tree/c.txt", b"charlie");
    let id = f.stash("tree", &[]);
    let tree = f.path("tree");

    let out = f.run(&["restore", &id, "a.txt"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(fs::read(tree.join("a.txt")).unwrap(), b"alpha");
    assert!(!tree.join("b.txt").exists());

    let out = f.run(&["pop", "--id", &id, "--file", "./b.txt", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(query(&out, "value['details']['remaining_held']"), "1");
    assert_eq!(fs::read(tree.join("b.txt")).unwrap(), b"bravo");

    let held = f.snapshot();
    let out = f.run(&["pop", &id, "nope.txt", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(query(&out, "value['reason']['code']"), "unknown_item");
    let out = f.run(&["restore", &id, "../c.txt"]);
    assert_eq!(out.status.code(), Some(2));
    let out = f.run(&["pop", "--file", "c.txt"]);
    assert_eq!(out.status.code(), Some(2), "--file needs --id");
    let out = f.run(&["pop", "--id", &id, "--file", "c.txt", "--item", "item-0"]);
    assert_eq!(out.status.code(), Some(2), "--file and --item together");
    assert_eq!(f.snapshot(), held, "a refused restore moved something");

    // Already restored: nothing to do.
    let out = f.run(&["restore", &id, "a.txt"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stdout));
    // The existing --item form still works.
    let inspect = f.run(&["inspect", "--id", &id, "--json"]);
    let item = query(
        &inspect,
        "[i['id'] for i in value['details']['items'] if i['held']][0]",
    );
    let out = f.run(&["pop", "--id", &id, "--item", &item]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(fs::read(tree.join("c.txt")).unwrap(), b"charlie");
}

#[test]
fn two_held_items_with_one_basename_are_refused_until_the_path_says_which() {
    let f = Fixture::new();
    let x = f.write("tree/x/same.txt", b"from x");
    let y = f.write("tree/y/same.txt", b"from y");
    let out = f.run(&[
        "select",
        x.to_str().unwrap(),
        y.to_str().unwrap(),
        "--into",
        f.path("holding").to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let id = query(&out, "value['details']['stash_id']");

    let before = f.snapshot();
    let out = f.run(&["restore", &id, "same.txt", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(query(&out, "value['reason']['code']"), "invalid_arguments");
    assert_eq!(query(&out, "value['details']['matches']"), "2");
    let said = text(&out.stderr);
    assert!(said.contains("2 items in this stash match"), "{said}");
    assert!(said.contains("--item item-"), "{said}");
    assert_eq!(f.snapshot(), before, "an ambiguous restore moved something");

    let out = f.run(&["restore", &id, "y/same.txt"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(fs::read(&y).unwrap(), b"from y");
    assert!(!x.exists());
    // With one of them home, the bare name is unique among held items.
    let out = f.run(&["restore", &id, "same.txt"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(fs::read(&x).unwrap(), b"from x");
}

#[test]
fn gc_purges_only_expired_ttl_batches_and_dry_run_touches_nothing() {
    let f = Fixture::new();
    f.write("tree/doomed.txt", b"0123456789");
    f.write("tree/dir/inner.txt", b"abc");
    f.write("other/kept.txt", b"keep");
    let expired = f.stash("tree", &["--ttl", "0m", "--reason", "scratch"]);
    // Overdue, but --for is only a reminder and this has no --ttl.
    // --no-gc: this test is about the explicit command, so the purge that
    // ends a stash is switched off for the stashes made after the expired one.
    let kept = f.stash("other", &["--for", "0m", "--no-gc"]);
    // Expires later: not yet.
    f.write("later/soon.txt", b"soon");
    let later = f.stash("later", &["--ttl", "1w", "--no-gc"]);
    let held_tree = holding(&f.path("tree"));
    let held_other = holding(&f.path("other"));
    assert_eq!(f.journals().len(), 3);

    let before = f.snapshot();
    let dry = f.run(&["gc", "--dry-run", "--json"]);
    assert_eq!(dry.status.code(), Some(0), "{}", text(&dry.stderr));
    assert_eq!(
        query(
            &dry,
            "(value['details']['dry_run'], value['details']['purged_batches'], value['details']['purged_items'], value['details']['freed_bytes'], [b['id'] for b in value['details']['batches']])"
        ),
        format!("(True, 1, 2, 13, ['{expired}'])")
    );
    assert_eq!(f.snapshot(), before, "a dry run changed something");
    let human = f.run(&["gc", "--dry-run"]);
    assert!(text(&human.stdout).contains("Would delete 2 items (13 bytes) from 1 expired stash."));
    assert_eq!(f.snapshot(), before);

    let out = f.run(&["gc", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        query(
            &out,
            "(value['status'], value['details']['purged_batches'], value['details']['purged_items'], value['details']['freed_bytes'])"
        ),
        "('done', 1, 2, 13)"
    );
    assert!(
        !held_tree.exists(),
        "the expired holding folder is still there"
    );
    assert_eq!(fs::read_dir(f.path("tree")).unwrap().count(), 0);
    assert!(
        !f.journals()
            .iter()
            .any(|path| path.to_string_lossy().contains(&expired)),
        "the purged batch's journal is still there"
    );
    // The untagged batch and the unexpired one are exactly as they were.
    assert_eq!(fs::read(held_other.join("kept.txt")).unwrap(), b"keep");
    assert_eq!(f.journals().len(), 2);
    let status = f.run(&["status", "--all", "--json"]);
    assert_eq!(
        query(
            &status,
            "' '.join(sorted(r['id'] for r in value['details']['stashes']))"
        ),
        {
            let mut ids = [kept.clone(), later.clone()];
            ids.sort();
            ids.join(" ")
        }
    );

    let again = f.run(&["gc", "--json"]);
    assert_eq!(again.status.code(), Some(1));
    assert_eq!(query(&again, "value['status']"), "nothing_to_do");
    assert_eq!(query(&again, "value['details']['purged_items']"), "0");
    // What gc left is still restorable.
    let out = f.run(&["pop", "--id", &kept]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(fs::read(f.path("other/kept.txt")).unwrap(), b"keep");
}

#[test]
fn gc_purges_an_expired_selection_and_its_private_root() {
    let f = Fixture::new();
    let a = f.write("tree/a.txt", b"aaaa");
    let out = f.run(&[
        "select",
        a.to_str().unwrap(),
        "--into",
        f.path("holding").to_str().unwrap(),
        "--ttl",
        "0m",
        "--reason",
        "picked",
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(query(&out, "value['details']['reason']"), "picked");
    assert_eq!(
        query(&out, "type(value['details']['expires_at']).__name__"),
        "int"
    );
    assert_eq!(fs::read_dir(f.path("holding")).unwrap().count(), 1);
    let out = f.run(&["gc", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(query(&out, "value['details']['freed_bytes']"), "4");
    assert_eq!(fs::read_dir(f.path("holding")).unwrap().count(), 0);
    assert!(f.journals().is_empty());
}

#[test]
fn gc_and_auto_purge_keep_a_replacement_folder_and_the_journal() {
    let f = Fixture::new();
    f.write("tree/note", b"original");
    f.stash("tree", &["--ttl", "0m"]);
    let journal = f.journals().pop().unwrap();
    let record = fs::read(&journal).unwrap();
    let held = holding(&f.path("tree"));
    fs::rename(&held, f.path("retained")).unwrap();
    fs::create_dir(&held).unwrap();
    let replacement = held.join("note");
    let content = b"abcdefghijklmnopqrstuvwxyz";
    fs::write(&replacement, content).unwrap();
    let gc = f.run(&["gc", "--json"]);
    assert_eq!(gc.status.code(), Some(2));
    assert_eq!(query(&gc, "value['details']['freed_bytes']"), "0");
    f.write("other/new", b"new");
    let auto = f.run(&[f.path("other").to_str().unwrap(), "--json"]);
    assert!(auto.status.success());
    assert_eq!(
        query(&auto, "value['details']['purged_expired']['skipped']"),
        "1"
    );
    assert_eq!(fs::read(replacement).unwrap(), content);
    assert_eq!(fs::read(f.path("retained/note")).unwrap(), b"original");
    assert_eq!(fs::read(journal).unwrap(), record);
}

#[test]
fn pop_requires_a_writable_journal_lock_before_moving_any_item() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    f.write("tree/note", b"held");
    let id = f.stash("tree", &[]);
    let record = f.journals().pop().unwrap();
    fs::set_permissions(record, fs::Permissions::from_mode(0o400)).unwrap();
    let out = f.run(&["pop", "--id", &id, "--json"]);
    assert_eq!(out.status.code(), Some(3));
    let said = text(&out.stderr);
    assert!(
        said.contains("could not open the undo record in "),
        "{said}"
    );
    assert!(
        said.contains(": permission denied. Nothing was restored."),
        "{said}"
    );
    assert!(said.contains("run the same command again."), "{said}");
    assert_eq!(
        fs::read(holding(&f.path("tree")).join("note")).unwrap(),
        b"held"
    );
}

#[test]
fn gc_keeps_replaced_items_inside_the_original_holding_folder() {
    let f = Fixture::new();
    f.write("tree/item", b"old");
    f.write("tree/folder/item", b"old");
    f.write("tree/unchanged", b"old");
    f.stash("tree", &["--ttl", "0m"]);
    let held = holding(&f.path("tree"));
    for name in ["item", "folder"] {
        fs::rename(held.join(name), f.path(name)).unwrap();
    }
    fs::write(held.join("item"), b"new").unwrap();
    fs::create_dir(held.join("folder")).unwrap();
    fs::write(held.join("folder/item"), b"new").unwrap();
    for args in [vec!["gc", "--dry-run", "--json"], vec!["gc", "--json"]] {
        let out = f.run(&args);
        assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
        assert_eq!(query(&out, "value['details']['purged_items']"), "1");
        assert_eq!(
            query(&out, "len(value['details']['batches'][0]['changed_items'])"),
            "2"
        );
        assert!(text(&out.stderr).contains("changed"));
        assert_eq!(fs::read(held.join("item")).unwrap(), b"new");
        assert_eq!(fs::read(held.join("folder/item")).unwrap(), b"new");
        assert_eq!(f.journals().len(), 1);
    }
    assert!(!held.join("unchanged").exists());
}

#[test]
fn gc_never_follows_a_holding_folder_swapped_for_a_link() {
    let f = Fixture::new();
    f.write("tree/victim.txt", b"precious");
    f.stash("tree", &["--ttl", "0m"]);
    let held = holding(&f.path("tree"));
    // Someone moves the holding folder away and leaves a link in its place.
    let elsewhere = f.path("elsewhere");
    fs::rename(&held, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &held).unwrap();
    let before = f.snapshot();
    let out = f.run(&["gc", "--json"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert_eq!(query(&out, "value['reason']['code']"), "unsafe_input");
    assert_eq!(query(&out, "len(value['details']['skipped'])"), "1");
    assert_eq!(fs::read(elsewhere.join("victim.txt")).unwrap(), b"precious");
    assert_eq!(f.snapshot(), before, "gc deleted through a link");
}

#[test]
fn gc_never_follows_a_holding_folder_link_to_a_stash_shaped_folder() {
    // The link points at a folder that passes every later check: it sits in
    // the stash's own folder and its name starts with `.stash-`. Only the
    // refusal of a linked holding folder stands between gc and its contents.
    let f = Fixture::new();
    f.write("tree/victim.txt", b"precious");
    f.stash("tree", &["--ttl", "0m"]);
    let held = holding(&f.path("tree"));
    let lookalike = f.path("tree/.stash-lookalike");
    fs::rename(&held, &lookalike).unwrap();
    std::os::unix::fs::symlink(&lookalike, &held).unwrap();
    let before = f.snapshot();
    let out = f.run(&["gc", "--json"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert_eq!(query(&out, "value['reason']['code']"), "unsafe_input");
    assert_eq!(query(&out, "len(value['details']['skipped'])"), "1");
    assert_eq!(fs::read(lookalike.join("victim.txt")).unwrap(), b"precious");
    assert_eq!(f.snapshot(), before, "gc deleted through a link");
}

#[test]
fn gc_takes_no_folder_and_reason_ttl_are_refused_with_plans() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"a");
    let out = f.run(&["gc", f.path("tree").to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2));
    let out = f.run(&["gc", "--force"]);
    assert_eq!(out.status.code(), Some(2));
    let plan = f.path("plan.bin");
    let out = f.run(&[
        f.path("tree").to_str().unwrap(),
        "--export-plan",
        plan.to_str().unwrap(),
        "--reason",
        "x",
    ]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(!plan.exists());
    let out = f.run(&["gc"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stdout).contains("Nothing has expired"));
}

#[test]
fn a_stash_ends_by_purging_expired_ttl_batches_and_only_those() {
    let f = Fixture::new();
    f.write("tree/doomed.txt", b"0123456789");
    f.write("tree/dir/inner.txt", b"abc");
    f.write("other/kept.txt", b"keep");
    f.write("later/soon.txt", b"soon");
    f.write("fresh/new.txt", b"new");
    f.write("picked/one.txt", b"one");

    // The run that makes an already-expired batch does not purge it.
    let out = f.run(&[f.path("tree").to_str().unwrap(), "--ttl", "0m", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let expired = query(&out, "value['details']['stash_id']");
    assert_eq!(
        query(&out, "value['details']['purged_expired']"),
        "{'ran': True, 'batches': 0, 'items': 0, 'freed_bytes': 0, 'skipped': 0}"
    );
    let held_tree = holding(&f.path("tree"));
    assert_eq!(
        fs::read(held_tree.join("doomed.txt")).unwrap(),
        b"0123456789"
    );

    // --no-gc: the next stash leaves it for an explicit gc. Overdue --for and
    // an unexpired --ttl are never candidates.
    let kept = f.stash("other", &["--for", "0m", "--no-gc"]);
    let later = f.stash("later", &["--ttl", "1w", "--no-gc"]);
    assert!(held_tree.join("doomed.txt").exists());
    assert_eq!(f.journals().len(), 3);

    // status and list are read-only: they purge nothing.
    let before = f.snapshot();
    for args in [
        &["status", "--all", "--json"][..],
        &["list", "--all"],
        &["status", "--all", "--show-origins", "--json"],
    ] {
        assert_eq!(f.run(args).status.code(), Some(0), "{args:?}");
        assert_eq!(f.snapshot(), before, "{args:?} changed something");
    }

    // A stash with the default: the expired batch goes, and only it.
    let out = f.run(&[f.path("fresh").to_str().unwrap(), "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        query(&out, "value['details']['purged_expired']"),
        "{'ran': True, 'batches': 1, 'items': 2, 'freed_bytes': 13, 'skipped': 0}"
    );
    assert!(
        text(&out.stderr).contains("also deleted 2 items (13 bytes) from 1 expired stash"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(
        query(
            &out,
            "sorted((c['name'], c['count']) for c in value['effects']['counters'] if c['name'] in ('batches_purged', 'items_deleted'))"
        ),
        "[('batches_purged', 1), ('items_deleted', 2)]"
    );
    assert!(
        !held_tree.exists(),
        "the expired holding folder is still there"
    );
    assert_eq!(fs::read_dir(f.path("tree")).unwrap().count(), 0);
    assert!(
        !f.journals()
            .iter()
            .any(|path| path.to_string_lossy().contains(&expired))
    );
    assert_eq!(
        fs::read(holding(&f.path("other")).join("kept.txt")).unwrap(),
        b"keep"
    );
    assert_eq!(
        fs::read(holding(&f.path("later")).join("soon.txt")).unwrap(),
        b"soon"
    );
    assert_eq!(
        fs::read(holding(&f.path("fresh")).join("new.txt")).unwrap(),
        b"new"
    );

    // `stash select` ends the same way, and a refusal purges nothing.
    f.write("again/gone.txt", b"gone!");
    let second = f.stash("again", &["--ttl", "0m", "--no-gc"]);
    let refused = f.run(&["select", f.path("no-such-item").to_str().unwrap(), "--json"]);
    assert_ne!(refused.status.code(), Some(0));
    assert!(holding(&f.path("again")).join("gone.txt").exists());
    let out = f.run(&[
        "select",
        f.path("picked/one.txt").to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        query(&out, "value['details']['purged_expired']"),
        "{'ran': True, 'batches': 1, 'items': 1, 'freed_bytes': 5, 'skipped': 0}"
    );
    assert!(
        !f.journals()
            .iter()
            .any(|path| path.to_string_lossy().contains(&second))
    );
    // What was never tagged, and what has not expired, still pops.
    for id in [&kept, &later] {
        let out = f.run(&["pop", "--id", id, "--json"]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    }
    assert_eq!(fs::read(f.path("other/kept.txt")).unwrap(), b"keep");
    assert_eq!(fs::read(f.path("later/soon.txt")).unwrap(), b"soon");
}

#[test]
fn the_purge_after_a_stash_never_follows_a_holding_folder_link() {
    let f = Fixture::new();
    f.write("tree/doomed.txt", b"0123456789");
    f.write("victim/precious.txt", b"not stashed by this batch");
    f.write("next/a.txt", b"a");
    f.stash("tree", &["--ttl", "0m"]);
    // Swap the holding folder for a link to a stash-shaped folder elsewhere.
    let held = holding(&f.path("tree"));
    let name = held.file_name().unwrap().to_owned();
    let decoy = f.path("victim").join(&name);
    fs::create_dir_all(&decoy).unwrap();
    fs::write(decoy.join("doomed.txt"), b"precious bytes").unwrap();
    fs::rename(&held, f.path("moved-away")).unwrap();
    std::os::unix::fs::symlink(&decoy, &held).unwrap();

    let out = f.run(&[f.path("next").to_str().unwrap(), "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        query(&out, "value['details']['purged_expired']"),
        "{'ran': True, 'batches': 0, 'items': 0, 'freed_bytes': 0, 'skipped': 1}"
    );
    assert_eq!(
        fs::read(decoy.join("doomed.txt")).unwrap(),
        b"precious bytes"
    );
    assert_eq!(
        fs::read(f.path("moved-away/doomed.txt")).unwrap(),
        b"0123456789"
    );
    assert_eq!(f.journals().len(), 2, "a skipped batch lost its record");
}

#[test]
fn origins_are_shown_only_to_a_caller_that_asks_and_never_name_an_item() {
    let f = Fixture::new();
    f.write("tree/five.txt", b"12345");
    f.write("other/a/deep.txt", b"d");
    f.write("other/b/deep.txt", b"e");
    let folder = f.stash("tree", &["--no-gc"]);
    let out = f.run(&[
        "select",
        f.path("other/a/deep.txt").to_str().unwrap(),
        f.path("other/b/deep.txt").to_str().unwrap(),
        "--into",
        f.path("holding").to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let selected = query(&out, "value['details']['stash_id']");
    let root = f.0.to_str().unwrap().to_owned();

    // Default, and --paths from something that is not a terminal: no path.
    let plain = f.run(&["status", "--all", "--json"]);
    assert_eq!(plain.status.code(), Some(0));
    assert_eq!(
        query(
            &plain,
            "(sorted(set(r['root'] for r in value['details']['stashes'])), any('origins' in r for r in value['details']['stashes']), value['details']['paths_shown'], value['details']['origins_shown'])"
        ),
        "(['<redacted>'], False, False, False)"
    );
    assert!(!text(&plain.stdout).contains(&root), "a path leaked");
    assert_eq!(
        f.run(&["status", "--all", "--paths", "--json"])
            .status
            .code(),
        Some(2),
        "--paths must still answer only to a terminal"
    );

    // Asked for in so many words: folders, never an item's name.
    let shown = f.run(&["list", "--all", "--show-origins", "--json"]);
    assert_eq!(shown.status.code(), Some(0), "{}", text(&shown.stderr));
    assert_eq!(
        query(
            &shown,
            &format!(
                "(value['details']['origins_shown'], [r['origins'] for r in value['details']['stashes'] if r['id'] == '{folder}'], [r['origins'] for r in value['details']['stashes'] if r['id'] == '{selected}'])"
            )
        ),
        format!("(True, [['{root}/tree']], [['{root}/other/a', '{root}/other/b']])")
    );
    assert_eq!(
        query(
            &shown,
            &format!("[r['root'] for r in value['details']['stashes'] if r['id'] == '{folder}']")
        ),
        format!("['{root}/tree']")
    );
    for name in ["five.txt", "deep.txt"] {
        assert!(
            !text(&shown.stdout).contains(name),
            "--show-origins named {name}"
        );
    }
    let human = f.run(&["status", "--all", "--show-origins"]);
    assert!(text(&human.stdout).contains(&format!("from: {root}/other/a")));
    assert!(!text(&human.stdout).contains("deep.txt"));
    // For one folder too.
    let one = f.run(&[
        "status",
        f.path("tree").to_str().unwrap(),
        "--show-origins",
        "--json",
    ]);
    assert_eq!(one.status.code(), Some(0), "{}", text(&one.stderr));
    assert!(text(&one.stdout).contains(&format!("{root}/tree")));
}

fn truncate_to_base_frame(journal_path: &Path) {
    let raw = fs::read(journal_path).unwrap();
    let base_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    fs::write(journal_path, &raw[..4 + base_len]).unwrap();
}

fn drop_last_frame(journal_path: &Path) {
    let raw = fs::read(journal_path).unwrap();
    let mut pos = 0usize;
    let mut ends = Vec::new();
    while pos + 4 <= raw.len() {
        let len = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4 + len;
        ends.push(pos);
    }
    assert_eq!(pos, raw.len());
    assert!(
        ends.len() >= 2,
        "expected base and progress frames, got {}",
        ends.len()
    );
    fs::write(journal_path, &raw[..ends[ends.len() - 2]]).unwrap();
}

#[test]
fn pop_by_file_reports_other_unrecorded_move_without_blaming_selected_item() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"aaa");
    f.write("tree/b.txt", b"bbb");
    let id = f.stash("tree", &["--no-gc"]);
    let held = holding(&f.path("tree"));
    truncate_to_base_frame(&f.journals()[0]);
    fs::rename(held.join("a.txt"), f.path("tree/a.txt")).unwrap();

    let out = f.run(&["pop", "--id", &id, "--file", "a.txt"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    let stderr = text(&out.stderr);
    assert!(
        !stdout.contains("That item changed while stashed"),
        "stdout falsely blamed a.txt: {stdout}"
    );
    assert!(
        stdout.contains("Another item in this stash has an unrecorded move"),
        "stdout missed unrecorded move explanation: {stdout}\nstderr: {stderr}"
    );

    let f_json = Fixture::new();
    f_json.write("tree/a.txt", b"aaa");
    f_json.write("tree/b.txt", b"bbb");
    let id_json = f_json.stash("tree", &["--no-gc"]);
    let held_json = holding(&f_json.path("tree"));
    truncate_to_base_frame(&f_json.journals()[0]);
    fs::rename(held_json.join("a.txt"), f_json.path("tree/a.txt")).unwrap();
    let out_json = f_json.run(&["pop", "--id", &id_json, "--file", "a.txt", "--json"]);
    assert_eq!(
        out_json.status.code(),
        Some(2),
        "{}",
        text(&out_json.stderr)
    );
    assert_eq!(query(&out_json, "value['details']['skipped_changed']"), "0");
    assert_eq!(
        query(&out_json, "value['details']['skipped_unrecorded']"),
        "1"
    );
}

#[test]
fn pop_with_occupied_mismatched_unrecorded_moves_warns_without_into_dot() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"aaa");
    f.write("tree/b.txt", b"bbb");
    let id = f.stash("tree", &["--no-gc"]);
    let held = holding(&f.path("tree"));
    truncate_to_base_frame(&f.journals()[0]);
    f.write("tree/a.txt", b"occ-a");
    f.write("tree/b.txt", b"occ-b");
    fs::write(held.join("a.txt"), b"chg-a").unwrap();
    fs::write(held.join("b.txt"), b"chg-b").unwrap();

    let out = f.run(&["pop", "--id", &id]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    let stderr = text(&out.stderr);
    assert!(!stderr.contains("into ."), "{stderr}");
    assert!(!stderr.contains("move them back by hand into"), "{stderr}");
    assert!(
        stderr.contains("Inspect the files in both folders by hand"),
        "{stderr}"
    );
    assert!(stderr.contains(".stash-"), "{stderr}");
    assert!(stderr.contains("tree"), "{stderr}");
}

#[test]
fn pop_if_due_no_deadline_does_not_claim_restored_on_refused_pop() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"aaa");
    let id = f.stash("tree", &["--no-gc"]);
    f.write("tree/a.txt", b"occupant");

    let out = f.run(&["pop", "--id", &id, "--if-due"]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        !stdout.contains("This stash had no deadline, so it was restored."),
        "{stdout}"
    );
    assert_eq!(
        fs::read(holding(&f.path("tree")).join("a.txt")).unwrap(),
        b"aaa"
    );
}

#[cfg(unix)]
#[test]
fn gc_refuses_truncated_ttl_stash_with_unreadable_holding_or_stage_file() {
    use std::os::unix::fs::PermissionsExt;

    // 1. Unreadable holding folder with an unrecorded move in a truncated --ttl 0m stash.
    let f = Fixture::new();
    f.write("tree/precious.txt", b"precious");
    let _id = f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let journal = f.journals().pop().unwrap();
    drop_last_frame(&journal);
    let held = holding(&f.path("tree"));
    let perm = fs::metadata(&held).unwrap().permissions();
    fs::set_permissions(&held, fs::Permissions::from_mode(0o000)).unwrap();
    let privileged = held.join("precious.txt").symlink_metadata().is_ok();
    if !privileged {
        let out = f.run(&["gc", "--json"]);
        fs::set_permissions(&held, perm).unwrap();
        assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
        assert_eq!(query(&out, "value['details']['purged_batches']"), "0");
        assert_eq!(query(&out, "len(value['details']['skipped'])"), "1");
        assert!(
            journal.exists(),
            "gc deleted journal for unreadable holding"
        );
        assert_eq!(fs::read(held.join("precious.txt")).unwrap(), b"precious");
    } else {
        fs::set_permissions(&held, perm).unwrap();
    }

    // 2. Interrupted stage file inside a searchable holding folder on a truncated --ttl 0m stash.
    let f = Fixture::new();
    f.write("tree/precious.txt", b"precious");
    let id = f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let journal = f.journals().pop().unwrap();
    drop_last_frame(&journal);
    let held = holding(&f.path("tree"));
    fs::remove_file(held.join("precious.txt")).unwrap();
    let stage = held.join(format!(".etude-stage-{id}-0"));
    fs::write(&stage, b"staged bytes").unwrap();
    let out = f.run(&["gc", "--json"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert_eq!(query(&out, "value['details']['purged_batches']"), "0");
    assert_eq!(query(&out, "len(value['details']['skipped'])"), "1");
    assert!(
        journal.exists(),
        "gc deleted journal with interrupted stage"
    );
    assert_eq!(fs::read(&stage).unwrap(), b"staged bytes");
}

#[test]
fn pop_id_and_if_due_and_file_on_all_held_stash_do_not_claim_already_popped_or_not_due() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"aaa");
    let id = f.stash("tree", &["--for", "7d", "--no-gc"]);
    let held = holding(&f.path("tree"));
    truncate_to_base_frame(&f.journals()[0]);
    fs::rename(held.join("a.txt"), f.path("tree/a.txt")).unwrap();
    fs::remove_dir(&held).unwrap();
    // Settling the open entry at its origin marks it Held, leaving a non-empty all-Held stash.
    let settle = f.run(&["pop", "--id", &id, "--json"]);
    assert_eq!(settle.status.code(), Some(0), "{}", text(&settle.stderr));

    let pop_text = f.run(&["pop", "--id", &id]);
    assert_eq!(
        pop_text.status.code(),
        Some(1),
        "{}",
        text(&pop_text.stderr)
    );
    assert!(
        text(&pop_text.stdout).contains("That `stash` moved nothing."),
        "{}",
        text(&pop_text.stdout)
    );
    assert!(
        !text(&pop_text.stdout).contains("already popped"),
        "{}",
        text(&pop_text.stdout)
    );

    let pop = f.run(&["pop", "--id", &id, "--json"]);
    assert_eq!(pop.status.code(), Some(1), "{}", text(&pop.stderr));
    assert_eq!(query(&pop, "value['reason']['code']"), "nothing_to_do");

    let if_due_text = f.run(&["pop", "--id", &id, "--if-due"]);
    assert_eq!(
        if_due_text.status.code(),
        Some(1),
        "{}",
        text(&if_due_text.stderr)
    );
    assert!(
        text(&if_due_text.stdout).contains("That `stash` moved nothing."),
        "{}",
        text(&if_due_text.stdout)
    );

    let if_due = f.run(&["pop", "--id", &id, "--if-due", "--json"]);
    assert_eq!(if_due.status.code(), Some(1), "{}", text(&if_due.stderr));
    assert_eq!(query(&if_due, "value['reason']['code']"), "nothing_to_do");

    let item = f.run(&["pop", "--id", &id, "--file", "a.txt", "--json"]);
    assert_eq!(item.status.code(), Some(2), "{}", text(&item.stderr));
    assert_eq!(query(&item, "value['reason']['code']"), "unknown_item");
}

#[cfg(unix)]
#[test]
fn pop_with_parked_holding_and_occupied_origin_keeps_aged_record_and_recovers() {
    use std::time::{Duration, SystemTime};
    let f = Fixture::new();
    f.write("tree/a.txt", b"precious");
    let id = f.stash("tree", &["--no-gc"]);
    let held = holding(&f.path("tree"));
    let journal = f.journals().pop().unwrap();
    truncate_to_base_frame(&journal);

    let parked = f.path("holding/parked");
    fs::rename(&held, &parked).unwrap();
    let gone_status = f.run(&["status", "--id", &id]);
    assert_eq!(
        gone_status.status.code(),
        Some(0),
        "{}",
        text(&gone_status.stderr)
    );
    let gone_out = text(&gone_status.stdout);
    assert!(
        !gone_out.contains("files with its items' names"),
        "{gone_out}"
    );
    assert!(
        gone_out.contains("Its holding folder is gone and its items are not back in their folder"),
        "{gone_out}"
    );
    f.write("tree/a.txt", b"replacement");

    let old_time = SystemTime::now() - Duration::from_secs(31 * 86_400);
    fs::File::options()
        .write(true)
        .open(&journal)
        .unwrap()
        .set_modified(old_time)
        .unwrap();

    let status = f.run(&["status", "--id", &id]);
    assert_eq!(status.status.code(), Some(0), "{}", text(&status.stderr));
    assert!(
        !text(&status.stdout).contains("files with its items' names"),
        "{}",
        text(&status.stdout)
    );

    let pop = f.run(&["pop", "--id", &id]);
    assert_eq!(pop.status.code(), Some(3), "{}", text(&pop.stderr));
    assert!(
        !text(&pop.stdout).contains("already popped"),
        "{}",
        text(&pop.stdout)
    );
    assert!(journal.exists(), "aged live journal was pruned");

    fs::remove_file(f.path("tree/a.txt")).unwrap();
    fs::rename(&parked, &held).unwrap();
    let recover = f.run(&["pop", "--id", &id]);
    assert_eq!(recover.status.code(), Some(0), "{}", text(&recover.stderr));
    assert_eq!(fs::read(f.path("tree/a.txt")).unwrap(), b"precious");
}

#[test]
fn incomplete_pop_keeps_holding_directory_so_retry_succeeds() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"precious");
    let id = f.stash("tree", &["--no-gc"]);
    let held = holding(&f.path("tree"));
    let aside = f.path("holding/a.txt");
    fs::rename(held.join("a.txt"), &aside).unwrap();

    let first = f.run(&["pop", "--id", &id]);
    assert_eq!(first.status.code(), Some(3), "{}", text(&first.stderr));
    assert!(
        held.is_dir(),
        "incomplete pop removed the holding folder needed for retry"
    );

    fs::rename(&aside, held.join("a.txt")).unwrap();
    let retry = f.run(&["pop", "--id", &id]);
    assert_eq!(retry.status.code(), Some(0), "{}", text(&retry.stderr));
    assert_eq!(fs::read(f.path("tree/a.txt")).unwrap(), b"precious");
}

#[test]
fn select_pop_reconciliation_does_not_delete_replacement_selection_directories() {
    // 1. Replacement directories under former selection root paths must never be removed.
    let f = Fixture::new();
    let src = f.write("other/a.txt", b"select-bytes");
    let out = f.run(&[
        "select",
        "--into",
        f.path("holding").to_str().unwrap(),
        src.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let id = query(&out, "value['details']['stash_id']");
    let sel_root = fs::read_dir(f.path("holding"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".stash-selection-")
        })
        .unwrap();
    let held = holding(&sel_root);
    let slot = held.join("00000000");

    fs::rename(slot.join("a.txt"), &src).unwrap();
    let parked = f.path("other/parked-selection");
    fs::rename(&sel_root, &parked).unwrap();
    fs::create_dir_all(&slot).unwrap();

    let pop = f.run(&["pop", "--id", &id, "--json"]);
    assert_eq!(pop.status.code(), Some(0), "{}", text(&pop.stderr));
    assert!(
        slot.is_dir() && held.is_dir() && sel_root.is_dir(),
        "selection cleanup deleted replacement directories"
    );

    // 2. Real selection directories are still cleaned up after normal pop.
    let f2 = Fixture::new();
    let src2 = f2.write("other/a.txt", b"select-bytes");
    let out2 = f2.run(&["select", src2.to_str().unwrap(), "--json"]);
    assert_eq!(out2.status.code(), Some(0), "{}", text(&out2.stderr));
    let id2 = query(&out2, "value['details']['stash_id']");
    let pop2 = f2.run(&["pop", "--id", &id2]);
    assert_eq!(pop2.status.code(), Some(0), "{}", text(&pop2.stderr));
    assert_eq!(fs::read(&src2).unwrap(), b"select-bytes");
    assert!(
        !fs::read_dir(f2.path("other")).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".stash-selection-")
        }),
        "real selection root was left behind after normal pop"
    );
}

#[test]
fn select_pop_refuses_manual_restore_into_replaced_origin_dir() {
    let f = Fixture::new();
    let a = f.write("other/src/a.txt", b"aaa");
    let b = f.write("other/src/b.txt", b"bbb");
    let out = f.run(&[
        "select",
        "--into",
        f.path("holding").to_str().unwrap(),
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let id = query(&out, "value['details']['stash_id']");
    truncate_to_base_frame(&f.journals()[0]);

    let origin_dir = f.path("other/src");
    let aside = f.path("other/src-aside");
    fs::rename(&origin_dir, &aside).unwrap();
    fs::create_dir(&origin_dir).unwrap();

    let pop = f.run(&["pop", "--id", &id]);
    assert_eq!(pop.status.code(), Some(3), "{}", text(&pop.stderr));
    let stderr = text(&pop.stderr);
    assert!(
        !stderr.contains("move them back by hand into"),
        "advised manual restore into replaced origin dir: {stderr}"
    );
    assert!(
        stderr.contains("Inspect the files in both folders by hand"),
        "{stderr}"
    );
}

#[test]
fn gc_with_stray_file_refuses_in_dry_run_and_real_without_deleting_recorded_file() {
    let f = Fixture::new();
    f.write("tree/precious.txt", b"precious");
    let id = f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held = holding(&f.path("tree"));
    let stray = held.join("stray.txt");
    fs::write(&stray, b"stray").unwrap();

    let dry = f.run(&["gc", "--dry-run", "--json"]);
    assert_eq!(dry.status.code(), Some(2), "{}", text(&dry.stderr));
    assert_eq!(query(&dry, "value['reason']['code']"), "unsafe_input");
    assert_eq!(query(&dry, "value['details']['purged_batches']"), "0");
    assert_eq!(query(&dry, "len(value['details']['skipped'])"), "1");

    let real = f.run(&["gc", "--json"]);
    assert_eq!(real.status.code(), Some(2), "{}", text(&real.stderr));
    assert_eq!(query(&real, "value['reason']['code']"), "unsafe_input");
    assert_eq!(query(&real, "value['details']['purged_batches']"), "0");
    assert_eq!(query(&real, "len(value['details']['skipped'])"), "1");
    assert_eq!(fs::read(held.join("precious.txt")).unwrap(), b"precious");
    assert_eq!(fs::read(&stray).unwrap(), b"stray");
    assert_eq!(f.journals().len(), 1);

    let pop = f.run(&["pop", "--id", &id]);
    assert_eq!(pop.status.code(), Some(0), "{}", text(&pop.stderr));
    assert_eq!(fs::read(f.path("tree/precious.txt")).unwrap(), b"precious");
    assert_eq!(fs::read(&stray).unwrap(), b"stray");
}

#[test]
fn pop_file_reconciliation_succeeds_and_if_due_handles_already_popped_and_partial_no_deadline() {
    // 1. Selected pop reconciliation returns 0 and subsequent retry says already restored.
    let f = Fixture::new();
    f.write("tree/a.txt", b"aaa");
    f.write("tree/b.txt", b"bbb");
    let id = f.stash("tree", &["--no-gc"]);
    let held = holding(&f.path("tree"));
    fs::rename(held.join("a.txt"), f.path("tree/a.txt")).unwrap();

    let rec = f.run(&["pop", "--id", &id, "--file", "a.txt"]);
    assert_eq!(rec.status.code(), Some(0), "{}", text(&rec.stderr));
    assert!(
        text(&rec.stdout).contains("already back in place"),
        "{}",
        text(&rec.stdout)
    );
    let again = f.run(&["pop", "--id", &id, "--file", "a.txt"]);
    assert_eq!(again.status.code(), Some(1), "{}", text(&again.stderr));
    assert!(
        text(&again.stdout).contains("That item is already restored."),
        "{}",
        text(&again.stdout)
    );

    // 2. Two-item no-deadline stash: partial --file a.txt --if-due does not say whole stash restored.
    let f2 = Fixture::new();
    f2.write("tree/a.txt", b"aaa");
    f2.write("tree/b.txt", b"bbb");
    let id2 = f2.stash("tree", &["--no-gc"]);
    let part = f2.run(&["pop", "--id", &id2, "--file", "a.txt", "--if-due"]);
    assert_eq!(part.status.code(), Some(0), "{}", text(&part.stderr));
    let part_out = text(&part.stdout);
    assert!(part_out.contains("1 item remains held"), "{part_out}");
    assert!(
        part_out.contains("This stash had no deadline, so that item was restored."),
        "{part_out}"
    );
    assert!(!part_out.contains("so it was restored."), "{part_out}");
    assert!(holding(&f2.path("tree")).join("b.txt").is_file());

    // 3. Fully popped --for 7d stash with --if-due says already popped (exit 1), not not_due_yet (2).
    let f3 = Fixture::new();
    f3.write("tree/a.txt", b"aaa");
    let id3 = f3.stash("tree", &["--for", "7d", "--no-gc"]);
    let full = f3.run(&["pop", "--id", &id3]);
    assert_eq!(full.status.code(), Some(0), "{}", text(&full.stderr));

    let if_due_popped = f3.run(&["pop", "--id", &id3, "--if-due"]);
    assert_eq!(
        if_due_popped.status.code(),
        Some(1),
        "{}",
        text(&if_due_popped.stderr)
    );
    assert!(
        text(&if_due_popped.stdout).contains("already popped"),
        "{}",
        text(&if_due_popped.stdout)
    );
    let if_due_item = f3.run(&["pop", "--id", &id3, "--file", "a.txt", "--if-due"]);
    assert_eq!(
        if_due_item.status.code(),
        Some(1),
        "{}",
        text(&if_due_item.stderr)
    );
    assert!(
        text(&if_due_item.stdout).contains("That item is already restored."),
        "{}",
        text(&if_due_item.stdout)
    );
}

#[test]
fn select_pop_preserves_slot_needed_by_another_live_selection_stash() {
    let f = Fixture::new();
    let src = f.write("other/a.txt", b"from-a");
    let out_a = f.run(&[
        "select",
        "--into",
        f.path("holding").to_str().unwrap(),
        src.to_str().unwrap(),
        "--no-gc",
        "--json",
    ]);
    assert_eq!(out_a.status.code(), Some(0), "{}", text(&out_a.stderr));
    let id_a = query(&out_a, "value['details']['stash_id']");
    let sel_root = fs::read_dir(f.path("holding"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".stash-selection-")
        })
        .unwrap();
    let slot_a = holding(&sel_root).join("00000000");

    // Stash B selects a file directly from stash A's numbered slot.
    let from_slot = slot_a.join("sibling.txt");
    fs::write(&from_slot, b"from-slot").unwrap();
    let dest_b = f.path("other/dest-b");
    fs::create_dir_all(&dest_b).unwrap();
    let out_b = f.run(&[
        "select",
        "--into",
        dest_b.to_str().unwrap(),
        from_slot.to_str().unwrap(),
        "--no-gc",
        "--json",
    ]);
    assert_eq!(out_b.status.code(), Some(0), "{}", text(&out_b.stderr));
    let id_b = query(&out_b, "value['details']['stash_id']");

    // Popping A succeeds, but leaves A's slot and selection root intact for B.
    let pop_a = f.run(&["pop", "--id", &id_a]);
    assert_eq!(pop_a.status.code(), Some(0), "{}", text(&pop_a.stderr));
    assert_eq!(fs::read(&src).unwrap(), b"from-a");
    assert!(slot_a.is_dir(), "popping A deleted B's origin slot");

    // Popping B succeeds because A preserved `slot_a`.
    let pop_b = f.run(&["pop", "--id", &id_b]);
    assert_eq!(pop_b.status.code(), Some(0), "{}", text(&pop_b.stderr));
    assert_eq!(fs::read(&from_slot).unwrap(), b"from-slot");
}

#[test]
fn pop_unrecorded_messages_name_sole_item_and_all_multi_origin_pairs() {
    // 1. Selecting the sole unrecorded item blames "That item", not "Another item".
    let f = Fixture::new();
    f.write("tree/a.txt", b"aaa");
    f.write("tree/b.txt", b"bbb");
    let id = f.stash("tree", &["--no-gc"]);
    let held = holding(&f.path("tree"));
    truncate_to_base_frame(&f.journals()[0]);
    fs::rename(held.join("a.txt"), f.path("tree/a.txt")).unwrap();

    let single = f.run(&["pop", "--id", &id, "--file", "b.txt"]);
    assert_eq!(single.status.code(), Some(2), "{}", text(&single.stderr));
    let single_out = text(&single.stdout);
    assert!(
        single_out.contains("That item has an unrecorded move in "),
        "{single_out}"
    );
    assert!(!single_out.contains("Another item"), "{single_out}");

    // 2. Multi-origin unrecorded refusal with identical basenames lists all exact pairs without truncation.
    let f2 = Fixture::new();
    let mut files = Vec::new();
    for i in 1..=4 {
        files.push(f2.write(
            &format!("other/dir{i}/report.txt"),
            format!("r{i}").as_bytes(),
        ));
    }
    let hold2 = f2.path("holding");
    let mut args = vec!["select", "--into", hold2.to_str().unwrap()];
    let strs: Vec<String> = files
        .iter()
        .map(|p| p.to_str().unwrap().to_owned())
        .collect();
    args.extend(strs.iter().map(String::as_str));
    args.extend(["--no-gc", "--json"]);
    let stashed = f2.run(&args);
    assert_eq!(stashed.status.code(), Some(0), "{}", text(&stashed.stderr));
    let id2 = query(&stashed, "value['details']['stash_id']");
    truncate_to_base_frame(&f2.journals()[0]);

    let pop = f2.run(&["pop", "--id", &id2]);
    assert_eq!(pop.status.code(), Some(3), "{}", text(&pop.stderr));
    let stderr = text(&pop.stderr);
    assert!(!stderr.contains("more folder"), "{stderr}");
    for i in 1..=4 {
        let orig = format!("dir{i}/report.txt");
        assert!(
            stderr.contains(&orig) && stderr.contains(" -> "),
            "missing pair for {orig}: {stderr}"
        );
    }
}

#[test]
fn gc_refuses_when_expired_held_folder_contains_another_stash() {
    let f = Fixture::new();
    f.write("tree/project/nested/keep.txt", b"precious-inner");
    let id_outer = f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held_outer = holding(&f.path("tree"));
    let inner_dir = held_outer.join("project/nested");
    assert!(inner_dir.is_dir());

    // Create a second non-expiring stash directly inside the held nested directory.
    let inner_stash = f.run(&["--no-gc", "--json", inner_dir.to_str().unwrap()]);
    assert_eq!(
        inner_stash.status.code(),
        Some(0),
        "{}",
        text(&inner_stash.stderr)
    );
    let id_inner = query(&inner_stash, "value['details']['stash_id']");

    for args in [vec!["gc", "--dry-run", "--json"], vec!["gc", "--json"]] {
        let gc = f.run(&args);
        assert_eq!(gc.status.code(), Some(2), "{}", text(&gc.stderr));
        assert_eq!(query(&gc, "value['reason']['code']"), "unsafe_input");
        assert_eq!(query(&gc, "value['details']['purged_batches']"), "0");
        assert_eq!(query(&gc, "value['details']['purged_items']"), "0");
        assert_eq!(query(&gc, "len(value['details']['skipped'])"), "1");
    }

    let pop_inner = f.run(&["pop", "--id", &id_inner]);
    assert_eq!(
        pop_inner.status.code(),
        Some(0),
        "{}",
        text(&pop_inner.stderr)
    );
    assert_eq!(
        fs::read(inner_dir.join("keep.txt")).unwrap(),
        b"precious-inner"
    );

    let pop_outer = f.run(&["pop", "--id", &id_outer]);
    assert_eq!(
        pop_outer.status.code(),
        Some(0),
        "{}",
        text(&pop_outer.stderr)
    );
    assert_eq!(
        fs::read(f.path("tree/project/nested/keep.txt")).unwrap(),
        b"precious-inner"
    );
}

#[cfg(unix)]
#[test]
fn status_id_rejects_different_inode_replacement_with_matching_size_and_mtime() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"precious");
    let id = f.stash("tree", &["--no-gc"]);
    let held = holding(&f.path("tree"));
    truncate_to_base_frame(&f.journals()[0]);

    let held_file = held.join("a.txt");
    let mtime = fs::symlink_metadata(&held_file)
        .unwrap()
        .modified()
        .unwrap();
    let parked = f.path("holding/parked");
    fs::rename(&held, &parked).unwrap();

    // Same 8-byte size and exact same mtime at origin, but a brand new inode.
    let replacement = f.write("tree/a.txt", b"REPLACED");
    fs::File::options()
        .write(true)
        .open(&replacement)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(mtime))
        .unwrap();

    let status_json = f.run(&["status", "--id", &id, "--json"]);
    assert_eq!(
        status_json.status.code(),
        Some(0),
        "{}",
        text(&status_json.stderr)
    );
    assert_eq!(
        query(&status_json, "value['details']['resume_or_undo']"),
        "None"
    );

    let status_text = f.run(&["status", "--id", &id]);
    assert!(!text(&status_text.stdout).contains("stash pop --id"));
}

#[test]
fn if_due_partial_pop_does_not_claim_whole_stash_restored_while_missing_item_remains() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"aaa");
    f.write("tree/b.txt", b"bbb");
    let id = f.stash("tree", &["--no-gc"]);
    let held = holding(&f.path("tree"));
    let parked_b = f.path("holding/parked-b");
    fs::rename(held.join("b.txt"), &parked_b).unwrap();

    let part = f.run(&["pop", "--id", &id, "--file", "a.txt", "--if-due"]);
    assert_eq!(part.status.code(), Some(0), "{}", text(&part.stderr));
    let out = text(&part.stdout);
    assert!(
        out.contains("This stash had no deadline, so that item was restored."),
        "{out}"
    );
    assert!(!out.contains("so it was restored."), "{out}");
    assert!(!out.contains("0 items remain held"), "{out}");
    assert!(out.contains("unresolved in the undo record"), "{out}");

    let rest = f.run(&["pop", "--id", &id]);
    assert_eq!(rest.status.code(), Some(3), "{}", text(&rest.stderr));
}

#[test]
fn partial_gc_records_purged_items_so_later_pop_restores_remaining_items() {
    let f = Fixture::new();
    f.write("tree/unchanged.txt", b"gone-after-gc");
    f.write("tree/replaced.txt", b"original-bytes");
    let id = f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held = holding(&f.path("tree"));
    let orig_aside = f.path("holding/replaced-orig");
    fs::rename(held.join("replaced.txt"), &orig_aside).unwrap();
    fs::write(held.join("replaced.txt"), b"different").unwrap();

    let gc = f.run(&["gc", "--json"]);
    assert_eq!(gc.status.code(), Some(3), "{}", text(&gc.stderr));
    assert_eq!(query(&gc, "value['details']['purged_items']"), "1");
    assert!(!held.join("unchanged.txt").exists());
    assert_eq!(f.journals().len(), 1);

    let inspect = f.run(&["inspect", "--id", &id, "--json"]);
    assert_eq!(inspect.status.code(), Some(0), "{}", text(&inspect.stderr));
    assert_eq!(
        query(
            &inspect,
            "sorted(i['state'] for i in value['details']['items'])"
        ),
        "['held', 'purged']"
    );

    let pop_purged = f.run(&["pop", "--id", &id, "--file", "unchanged.txt"]);
    assert_eq!(pop_purged.status.code(), Some(1));
    assert!(
        text(&pop_purged.stdout).contains("permanently deleted by stash gc"),
        "{}",
        text(&pop_purged.stdout)
    );

    // Return the original file for the replaced entry and pop the whole stash.
    fs::remove_file(held.join("replaced.txt")).unwrap();
    fs::rename(&orig_aside, held.join("replaced.txt")).unwrap();
    let pop = f.run(&["pop", "--id", &id]);
    assert_eq!(pop.status.code(), Some(0), "{}", text(&pop.stderr));
    assert_eq!(
        fs::read(f.path("tree/replaced.txt")).unwrap(),
        b"original-bytes"
    );
    assert!(!held.exists());
}

#[test]
fn gc_refuses_when_held_item_is_missing_and_keeps_journal_for_recovery() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"precious");
    let id = f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held = holding(&f.path("tree"));
    let parked = f.path("holding/parked-a.txt");
    fs::rename(held.join("a.txt"), &parked).unwrap();

    for args in [vec!["gc", "--dry-run", "--json"], vec!["gc", "--json"]] {
        let gc = f.run(&args);
        assert_eq!(gc.status.code(), Some(2), "{}", text(&gc.stderr));
        assert_eq!(query(&gc, "value['reason']['code']"), "unsafe_input");
        assert_eq!(query(&gc, "value['details']['purged_batches']"), "0");
        assert_eq!(query(&gc, "value['details']['purged_items']"), "0");
        assert_eq!(query(&gc, "len(value['details']['skipped'])"), "1");
        assert_eq!(f.journals().len(), 1);
    }

    fs::rename(&parked, held.join("a.txt")).unwrap();
    let pop = f.run(&["pop", "--id", &id]);
    assert_eq!(pop.status.code(), Some(0), "{}", text(&pop.stderr));
    assert_eq!(fs::read(f.path("tree/a.txt")).unwrap(), b"precious");
}

#[test]
fn gc_exits_3_incomplete_whenever_any_record_is_unreadable() {
    // 1. One unreadable record alone exits 3 without printing "Nothing has expired".
    let f = Fixture::new();
    f.write("tree/a.txt", b"precious");
    f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let wrong_key = "4d".repeat(32);

    let alone_text = f.run_with_key(&wrong_key, &["gc"]);
    assert_eq!(
        alone_text.status.code(),
        Some(3),
        "{}",
        text(&alone_text.stderr)
    );
    assert!(
        !text(&alone_text.stdout).contains("Nothing has expired"),
        "{}",
        text(&alone_text.stdout)
    );
    let alone_json = f.run_with_key(&wrong_key, &["gc", "--json"]);
    assert_eq!(
        alone_json.status.code(),
        Some(3),
        "{}",
        text(&alone_json.stderr)
    );
    assert_eq!(query(&alone_json, "value['status']"), "incomplete");
    assert_eq!(
        query(&alone_json, "value['reason']['code']"),
        "journal_unreadable"
    );
    assert_eq!(
        query(&alone_json, "len(value['details']['unreadable'])"),
        "1"
    );

    // 2. One unreadable record plus one readable expired record conservatively
    //    leaves the readable batch intact (gc cannot prove it is independent)
    //    and exits 3 incomplete.
    let unreadable = f.path("state/stash-other-unreadable.journal");
    fs::write(&unreadable, b"not-sealed-with-main-key").unwrap();
    let held = holding(&f.path("tree"));
    let mixed = f.run(&["gc", "--json"]);
    assert_eq!(mixed.status.code(), Some(3), "{}", text(&mixed.stderr));
    assert_eq!(query(&mixed, "value['status']"), "incomplete");
    assert_eq!(
        query(&mixed, "value['reason']['code']"),
        "operation_incomplete"
    );
    assert_eq!(query(&mixed, "value['details']['purged_batches']"), "0");
    assert_eq!(query(&mixed, "len(value['details']['unreadable'])"), "1");
    assert_eq!(query(&mixed, "len(value['details']['skipped'])"), "1");
    assert_eq!(fs::read(held.join("a.txt")).unwrap(), b"precious");

    // Once the unreadable record is resolved, gc purges the readable expired batch cleanly.
    fs::remove_file(&unreadable).unwrap();
    let clean = f.run(&["gc", "--json"]);
    assert_eq!(clean.status.code(), Some(0), "{}", text(&clean.stderr));
    assert_eq!(query(&clean, "value['status']"), "done");
    assert_eq!(query(&clean, "value['details']['purged_batches']"), "1");
    assert!(!held.exists());
}

#[cfg(unix)]
#[test]
fn gc_refuses_read_only_journal_without_deleting_items() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new();
    f.write("tree/one.txt", b"first");
    f.write("tree/two.txt", b"second");
    let id = f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held = holding(&f.path("tree"));
    let journals = f.journals();
    assert_eq!(journals.len(), 1);
    let journal_path = &journals[0];

    let original_mode = fs::metadata(journal_path).unwrap().permissions().mode();
    fs::set_permissions(journal_path, fs::Permissions::from_mode(0o444)).unwrap();
    let dry_ro = f.run(&["gc", "--dry-run"]);
    let gc = f.run(&["gc"]);
    fs::set_permissions(journal_path, fs::Permissions::from_mode(original_mode)).unwrap();

    assert_eq!(dry_ro.status.code(), Some(3), "{}", text(&dry_ro.stderr));
    assert!(
        text(&dry_ro.stdout).contains("Nothing would be deleted."),
        "{}",
        text(&dry_ro.stdout)
    );
    assert_eq!(gc.status.code(), Some(3), "{}", text(&gc.stderr));
    assert!(
        text(&gc.stdout).contains("Nothing was deleted."),
        "{}",
        text(&gc.stdout)
    );
    assert_eq!(fs::read(held.join("one.txt")).unwrap(), b"first");
    assert_eq!(fs::read(held.join("two.txt")).unwrap(), b"second");

    #[cfg(target_os = "macos")]
    {
        let who = Command::new("id").arg("-un").output().unwrap();
        assert!(who.status.success());
        let user = text(&who.stdout).trim().to_owned();
        let acl_rule = format!("{user} deny append");
        let applied = Command::new("chmod")
            .args(["+a", &acl_rule, journal_path.to_str().unwrap()])
            .status()
            .unwrap();
        assert!(applied.success());
        let dry_acl = f.run(&["gc", "--dry-run"]);
        let real_acl = f.run(&["gc"]);
        let cleared = Command::new("chmod")
            .args(["-N", journal_path.to_str().unwrap()])
            .status()
            .unwrap();
        assert!(cleared.success());

        assert_eq!(dry_acl.status.code(), Some(3), "{}", text(&dry_acl.stderr));
        assert!(
            text(&dry_acl.stdout).contains("Nothing would be deleted."),
            "{}",
            text(&dry_acl.stdout)
        );
        assert_eq!(
            real_acl.status.code(),
            Some(3),
            "{}",
            text(&real_acl.stderr)
        );
        assert!(
            text(&real_acl.stdout).contains("Nothing was deleted."),
            "{}",
            text(&real_acl.stdout)
        );
        assert_eq!(fs::read(held.join("one.txt")).unwrap(), b"first");
        assert_eq!(fs::read(held.join("two.txt")).unwrap(), b"second");
    }

    let pop = f.run(&["pop", "--id", &id]);
    assert_eq!(pop.status.code(), Some(0), "{}", text(&pop.stderr));
    assert_eq!(fs::read(f.path("tree/one.txt")).unwrap(), b"first");
    assert_eq!(fs::read(f.path("tree/two.txt")).unwrap(), b"second");
}

#[test]
fn partial_gc_pop_if_due_and_second_pop_report_purged_items_honestly() {
    // 1. Single-item pop `--if-due --file` followed by whole-stash pop after partial GC.
    let f = Fixture::new();
    f.write("tree/unchanged.txt", b"gone-after-gc");
    f.write("tree/replaced.txt", b"original-bytes");
    let id = f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held = holding(&f.path("tree"));
    let orig_aside = f.path("holding/replaced-orig");
    fs::rename(held.join("replaced.txt"), &orig_aside).unwrap();
    fs::write(held.join("replaced.txt"), b"different").unwrap();

    let gc = f.run(&["gc", "--json"]);
    assert_eq!(gc.status.code(), Some(3), "{}", text(&gc.stderr));
    assert_eq!(query(&gc, "value['details']['purged_items']"), "1");

    fs::remove_file(held.join("replaced.txt")).unwrap();
    fs::rename(&orig_aside, held.join("replaced.txt")).unwrap();

    let pop_one = f.run(&["pop", "--id", &id, "--if-due", "--file", "replaced.txt"]);
    assert_eq!(pop_one.status.code(), Some(0), "{}", text(&pop_one.stderr));
    let one_out = text(&pop_one.stdout);
    assert!(
        one_out.contains("This stash had no deadline, so that item was restored."),
        "{one_out}"
    );
    assert!(
        one_out.contains("permanently deleted earlier by stash gc"),
        "{one_out}"
    );
    assert!(
        !one_out.contains("This stash had no deadline, so it was restored."),
        "{one_out}"
    );
    assert_eq!(
        fs::read(f.path("tree/replaced.txt")).unwrap(),
        b"original-bytes"
    );

    let pop_again = f.run(&["pop", "--id", &id]);
    assert_eq!(
        pop_again.status.code(),
        Some(1),
        "{}",
        text(&pop_again.stderr)
    );
    let again_out = text(&pop_again.stdout);
    assert!(again_out.contains("permanently purged"), "{again_out}");
    assert!(
        !again_out.contains("This stash was already popped."),
        "{again_out}"
    );

    // 2. Whole-stash pop `--if-due` after partial GC on another fixture.
    let g = Fixture::new();
    g.write("tree/unchanged.txt", b"gone-after-gc");
    g.write("tree/replaced.txt", b"original-bytes");
    let id2 = g.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held2 = holding(&g.path("tree"));
    let orig_aside2 = g.path("holding/replaced-orig");
    fs::rename(held2.join("replaced.txt"), &orig_aside2).unwrap();
    fs::write(held2.join("replaced.txt"), b"different").unwrap();

    let gc2 = g.run(&["gc", "--json"]);
    assert_eq!(gc2.status.code(), Some(3), "{}", text(&gc2.stderr));
    assert_eq!(query(&gc2, "value['details']['purged_items']"), "1");

    fs::remove_file(held2.join("replaced.txt")).unwrap();
    fs::rename(&orig_aside2, held2.join("replaced.txt")).unwrap();

    let pop_whole = g.run(&["pop", "--id", &id2, "--if-due"]);
    assert_eq!(
        pop_whole.status.code(),
        Some(0),
        "{}",
        text(&pop_whole.stderr)
    );
    let whole_out = text(&pop_whole.stdout);
    assert!(
        whole_out.contains("its remaining item was restored."),
        "{whole_out}"
    );
    assert!(
        whole_out.contains("permanently deleted earlier by stash gc"),
        "{whole_out}"
    );
    assert!(
        !whole_out.contains("This stash had no deadline, so it was restored."),
        "{whole_out}"
    );
    assert_eq!(
        fs::read(g.path("tree/replaced.txt")).unwrap(),
        b"original-bytes"
    );
}

#[test]
fn lazy_gc_partial_purge_reports_touched_batch_and_not_left_alone() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"unchanged");
    f.write("tree/b.txt", b"original");
    let _expired = f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held = holding(&f.path("tree"));
    fs::write(held.join("b.txt"), b"edited").unwrap();

    f.write("other/fresh.txt", b"fresh");
    let trigger = f.run(&[f.path("other").to_str().unwrap()]);
    assert_eq!(trigger.status.code(), Some(0), "{}", text(&trigger.stderr));
    let stderr = text(&trigger.stderr);
    assert!(stderr.contains("from 1 expired stash"), "{stderr}");
    assert!(stderr.contains("only partly purged"), "{stderr}");
    assert!(!stderr.contains("from 0 expired stashes"), "{stderr}");
    assert!(!stderr.contains("left alone"), "{stderr}");
    assert!(!held.join("a.txt").exists());
    assert_eq!(fs::read(held.join("b.txt")).unwrap(), b"edited");
}

#[test]
fn gc_refuses_held_directory_with_post_stash_file_added_in_subdir() {
    // 1. Deleting a sibling (`aaa.txt`) inside the same GC run must not raise the cutoff.
    let f = Fixture::new();
    f.write("tree/aaa.txt", b"sibling");
    f.write("tree/zzz/sub/orig.txt", b"original");
    let _id = f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held_zzz = holding(&f.path("tree")).join("zzz");
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(held_zzz.join("sub/new.txt"), b"added-after-stash").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::set_permissions(&held_zzz, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let dry = f.run(&["gc", "--dry-run", "--json"]);
    assert_eq!(dry.status.code(), Some(3), "{}", text(&dry.stderr));
    assert_eq!(query(&dry, "value['details']['purged_batches']"), "0");
    assert_eq!(
        query(&dry, "len(value['details']['batches'][0]['changed_items'])"),
        "1"
    );

    let gc = f.run(&["gc", "--json"]);
    assert_eq!(gc.status.code(), Some(3), "{}", text(&gc.stderr));
    assert_eq!(query(&gc, "value['details']['purged_batches']"), "0");
    assert_eq!(
        query(&gc, "len(value['details']['batches'][0]['changed_items'])"),
        "1"
    );
    assert_eq!(
        fs::read(held_zzz.join("sub/orig.txt")).unwrap(),
        b"original"
    );
    assert_eq!(
        fs::read(held_zzz.join("sub/new.txt")).unwrap(),
        b"added-after-stash"
    );

    // 2. Popping a sibling across commands updates `holding` mtime but still keeps the cutoff.
    let g = Fixture::new();
    g.write("tree/aaa.txt", b"sibling");
    g.write("tree/zzz/sub/orig.txt", b"original");
    let id2 = g.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held_zzz2 = holding(&g.path("tree")).join("zzz");
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(held_zzz2.join("sub/new.txt"), b"added-after-stash").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::thread::sleep(std::time::Duration::from_millis(10));
        fs::set_permissions(&held_zzz2, fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(10));
    let pop_one = g.run(&["pop", "--id", &id2, "--file", "aaa.txt", "--json"]);
    assert_eq!(pop_one.status.code(), Some(0), "{}", text(&pop_one.stderr));

    for args in [vec!["gc", "--dry-run", "--json"], vec!["gc", "--json"]] {
        let gc2 = g.run(&args);
        assert_eq!(gc2.status.code(), Some(3), "{}", text(&gc2.stderr));
        assert_eq!(query(&gc2, "value['details']['purged_items']"), "0");
        assert_eq!(
            query(&gc2, "len(value['details']['batches'][0]['changed_items'])"),
            "1"
        );
    }
    assert_eq!(
        fs::read(held_zzz2.join("sub/orig.txt")).unwrap(),
        b"original"
    );
    assert_eq!(
        fs::read(held_zzz2.join("sub/new.txt")).unwrap(),
        b"added-after-stash"
    );
}

#[cfg(unix)]
#[test]
fn gc_refuses_read_only_holding_folder_without_partial_deletion() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new();
    f.write("tree/project/only.txt", b"precious");
    let id = f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held = holding(&f.path("tree"));
    let mode = fs::metadata(&held).unwrap().permissions().mode();
    fs::set_permissions(&held, fs::Permissions::from_mode(0o555)).unwrap();

    let dry = f.run(&["gc", "--dry-run"]);
    let real = f.run(&["gc", "--json"]);
    fs::set_permissions(&held, fs::Permissions::from_mode(mode)).unwrap();

    assert_eq!(dry.status.code(), Some(3), "{}", text(&dry.stderr));
    assert!(
        text(&dry.stdout).contains("Nothing would be deleted."),
        "{}",
        text(&dry.stdout)
    );
    assert!(
        text(&dry.stderr).contains("holding folder is read-only"),
        "{}",
        text(&dry.stderr)
    );

    assert_eq!(real.status.code(), Some(3), "{}", text(&real.stderr));
    assert_eq!(query(&real, "value['details']['purged_items']"), "0");
    assert_eq!(query(&real, "value['details']['freed_bytes']"), "0");
    assert_eq!(query(&real, "value['details']['partial_batches']"), "0");
    assert_eq!(
        query(&real, "value['details']['batches'][0]['partial_delete']"),
        "False"
    );
    assert!(
        text(&real.stderr).contains("holding folder is read-only"),
        "{}",
        text(&real.stderr)
    );
    assert_eq!(
        fs::read(held.join("project/only.txt")).unwrap(),
        b"precious"
    );

    let pop = f.run(&["pop", "--id", &id, "--json"]);
    assert_eq!(pop.status.code(), Some(0), "{}", text(&pop.stderr));
    assert_eq!(
        fs::read(f.path("tree/project/only.txt")).unwrap(),
        b"precious"
    );

    // Lazy GC behaves identically when the holding folder is read-only.
    let g = Fixture::new();
    g.write("tree/project/only.txt", b"lazy-keep");
    let id2 = g.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held2 = holding(&g.path("tree"));
    let mode2 = fs::metadata(&held2).unwrap().permissions().mode();
    g.write("other/fresh.txt", b"fresh");
    fs::set_permissions(&held2, fs::Permissions::from_mode(0o555)).unwrap();

    let trigger = g.run(&[g.path("other").to_str().unwrap(), "--json"]);
    fs::set_permissions(&held2, fs::Permissions::from_mode(mode2)).unwrap();

    assert_eq!(trigger.status.code(), Some(0), "{}", text(&trigger.stderr));
    let err = text(&trigger.stderr);
    assert!(err.contains("left alone"), "{err}");
    assert!(!err.contains("only partly purged"), "{err}");
    assert_eq!(
        query(&trigger, "value['details']['purged_expired']"),
        "{'ran': True, 'batches': 0, 'items': 0, 'freed_bytes': 0, 'skipped': 1}"
    );
    assert_eq!(
        fs::read(held2.join("project/only.txt")).unwrap(),
        b"lazy-keep"
    );

    let pop2 = g.run(&["pop", "--id", &id2, "--json"]);
    assert_eq!(pop2.status.code(), Some(0), "{}", text(&pop2.stderr));
    assert_eq!(
        fs::read(g.path("tree/project/only.txt")).unwrap(),
        b"lazy-keep"
    );

    #[cfg(target_os = "macos")]
    {
        let user = std::env::var("USER").unwrap_or_else(|_| "staff".into());
        for lazy in [false, true] {
            let m = Fixture::new();
            m.write("tree/project/inner/report", b"acl-protected");
            let mid = m.stash("tree", &["--ttl", "0m", "--no-gc"]);
            let proj = holding(&m.path("tree")).join("project");
            let inner = proj.join("inner");
            let acl_child = Command::new("chmod")
                .args([
                    "+a",
                    &format!("{user} deny delete_child"),
                    proj.to_str().unwrap(),
                ])
                .output()
                .unwrap();
            assert!(acl_child.status.success(), "{}", text(&acl_child.stderr));
            let acl_del = Command::new("chmod")
                .args([
                    "+a",
                    &format!("{user} deny delete"),
                    inner.to_str().unwrap(),
                ])
                .output()
                .unwrap();
            assert!(acl_del.status.success(), "{}", text(&acl_del.stderr));

            if lazy {
                m.write("other/fresh.txt", b"fresh");
                let trig = m.run(&[m.path("other").to_str().unwrap(), "--json"]);
                let _ = Command::new("chmod")
                    .args(["-N", inner.to_str().unwrap()])
                    .output();
                let _ = Command::new("chmod")
                    .args(["-N", proj.to_str().unwrap()])
                    .output();
                assert_eq!(trig.status.code(), Some(0), "{}", text(&trig.stderr));
                assert_eq!(
                    query(&trig, "value['details']['purged_expired']"),
                    "{'ran': True, 'batches': 0, 'items': 0, 'freed_bytes': 0, 'skipped': 1}"
                );
                assert!(
                    text(&trig.stderr).contains("left alone"),
                    "{}",
                    text(&trig.stderr)
                );
            } else {
                let mdry = m.run(&["gc", "--dry-run"]);
                let mgc = m.run(&["gc", "--json"]);
                let _ = Command::new("chmod")
                    .args(["-N", inner.to_str().unwrap()])
                    .output();
                let _ = Command::new("chmod")
                    .args(["-N", proj.to_str().unwrap()])
                    .output();
                assert_eq!(mdry.status.code(), Some(3), "{}", text(&mdry.stderr));
                assert!(text(&mdry.stdout).contains("Nothing would be deleted."));
                assert_eq!(mgc.status.code(), Some(3), "{}", text(&mgc.stderr));
                assert_eq!(query(&mgc, "value['details']['purged_items']"), "0");
                assert_eq!(query(&mgc, "value['details']['freed_bytes']"), "0");
                assert_eq!(query(&mgc, "value['details']['partial_batches']"), "0");
            }
            assert_eq!(fs::read(inner.join("report")).unwrap(), b"acl-protected");
            let mpop = m.run(&["pop", "--id", &mid, "--json"]);
            assert_eq!(mpop.status.code(), Some(0), "{}", text(&mpop.stderr));
            assert_eq!(
                fs::read(m.path("tree/project/inner/report")).unwrap(),
                b"acl-protected"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn gc_reports_partial_dir_deletion_and_cleanup_only_failure_honestly() {
    use std::os::unix::fs::PermissionsExt;

    // Part A1: both `gc --dry-run` and real `gc` refuse a pre-existing 0o555 subdir upfront.
    let f = Fixture::new();
    f.write("tree/dir/a.txt", b"a");
    f.write("tree/dir/locked/b.txt", b"b");
    fs::set_permissions(f.path("tree/dir/locked"), fs::Permissions::from_mode(0o555)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(10));
    let _id = f.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held_dir = holding(&f.path("tree")).join("dir");
    let locked = held_dir.join("locked");

    let gc_dry = f.run(&["gc", "--dry-run"]);
    let gc = f.run(&["gc"]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(gc_dry.status.code(), Some(3), "{}", text(&gc_dry.stderr));
    let gc_dry_out = text(&gc_dry.stdout);
    let gc_dry_err = text(&gc_dry.stderr);
    assert!(
        gc_dry_out.contains("Nothing would be deleted."),
        "{gc_dry_out}"
    );
    assert!(gc_dry_err.contains("read-only directory"), "{gc_dry_err}");

    assert_eq!(gc.status.code(), Some(3), "{}", text(&gc.stderr));
    let gc_out = text(&gc.stdout);
    let gc_err = text(&gc.stderr);
    assert!(gc_out.contains("Nothing was deleted."), "{gc_out}");
    assert!(gc_err.contains("read-only directory"), "{gc_err}");
    assert_eq!(fs::read(held_dir.join("a.txt")).unwrap(), b"a");
    assert_eq!(fs::read(locked.join("b.txt")).unwrap(), b"b");

    // Part A2: lazy GC also leaves a pre-existing 0o555 subdir untouched and says "left alone".
    let g = Fixture::new();
    g.write("tree/dir/a.txt", b"a");
    g.write("tree/dir/locked/b.txt", b"b");
    fs::set_permissions(g.path("tree/dir/locked"), fs::Permissions::from_mode(0o555)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(10));
    let _id2 = g.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held_dir2 = holding(&g.path("tree")).join("dir");
    let locked2 = held_dir2.join("locked");
    g.write("other/fresh.txt", b"fresh");

    let trigger = g.run(&[g.path("other").to_str().unwrap()]);
    fs::set_permissions(&locked2, fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(trigger.status.code(), Some(0), "{}", text(&trigger.stderr));
    let trigger_err = text(&trigger.stderr);
    assert!(trigger_err.contains("left alone"), "{trigger_err}");
    assert!(!trigger_err.contains("only partly purged"), "{trigger_err}");
    assert_eq!(fs::read(held_dir2.join("a.txt")).unwrap(), b"a");
    assert_eq!(fs::read(locked2.join("b.txt")).unwrap(), b"b");

    // Part B: every item is purged and recorded, and only state-dir unlink (`forget()`) fails.
    let h = Fixture::new();
    h.write("tree/only.txt", b"payload");
    let _id3 = h.stash("tree", &["--ttl", "0m", "--no-gc"]);
    let held3 = holding(&h.path("tree"));
    let state_dir = h.path("state");

    let state_mode = fs::metadata(&state_dir).unwrap().permissions().mode();
    fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o555)).unwrap();
    let cleanup_gc = h.run(&["gc"]);
    fs::set_permissions(&state_dir, fs::Permissions::from_mode(state_mode)).unwrap();

    assert_eq!(
        cleanup_gc.status.code(),
        Some(3),
        "{}",
        text(&cleanup_gc.stderr)
    );
    let cleanup_out = text(&cleanup_gc.stdout);
    assert!(cleanup_out.contains("cleanup failed"), "{cleanup_out}");
    assert!(
        !cleanup_out.contains("remaining items kept"),
        "{cleanup_out}"
    );
    assert!(!held3.join("only.txt").exists());
}

#[cfg(unix)]
#[test]
fn pop_latest_when_concurrent_gc_removes_newest_journal_does_not_target_older_stash() {
    use std::io::{BufRead, BufReader, Read};

    let f = Fixture::new();
    f.write("older/first.txt", b"first");
    let id1 = f.stash("older", &[]);
    std::thread::sleep(std::time::Duration::from_millis(5));
    f.write("newer/second.txt", b"second");
    let id2 = f.stash("newer", &["--ttl", "0m", "--no-gc"]);

    let journal1 = f.path("state").join(format!("stash-{id1}.journal"));
    let journal2 = f.path("state").join(format!("stash-{id2}.journal"));
    assert!(journal1.exists());
    assert!(journal2.exists());

    let locked = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&journal2)
        .unwrap();
    locked.lock().unwrap();

    let mut child = test_tool::keyed_tool(env!("CARGO_BIN_EXE_stash"))
        .env("ETUDE_STATE_DIR", f.path("state"))
        .env("ETUDE_JOURNAL_KEY", "3c".repeat(32))
        .current_dir(&f.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args(["pop", "--latest"])
        .spawn()
        .unwrap();

    let stderr = child.stderr.take().unwrap();
    let mut reader = BufReader::new(stderr);
    let mut err_buf = String::new();
    let mut saw_waiting = false;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 {
            break;
        }
        err_buf.push_str(&line);
        if line.contains("Waiting for it to finish.") {
            saw_waiting = true;
            break;
        }
    }
    assert!(
        saw_waiting,
        "pop did not wait on newest journal:\n{err_buf}"
    );

    fs::remove_file(&journal2).unwrap();
    drop(locked);

    let mut rest_err = String::new();
    reader.read_to_string(&mut rest_err).unwrap();
    err_buf.push_str(&rest_err);
    let mut out_buf = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out_buf)
        .unwrap();
    let status = child.wait().unwrap();

    assert_eq!(
        status.code(),
        Some(1),
        "stderr:\n{err_buf}\nstdout:\n{out_buf}"
    );
    assert!(
        out_buf.contains("was removed while this pop waited"),
        "{out_buf}"
    );
    assert!(
        out_buf.contains("Other live stashes were left alone"),
        "{out_buf}"
    );
    assert!(!f.path("older/first.txt").exists());
    assert!(holding(&f.path("older")).join("first.txt").exists());
    assert!(journal1.exists());
}

#[cfg(unix)]
#[test]
fn pop_folder_restores_requested_stash_when_unrelated_journal_vanishes() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    for _ in 0..4 {
        let f = Fixture::new();
        f.write("requested/keep.txt", b"keep-me");
        f.write("other/temp.txt", b"unrelated");
        let _id1 = f.stash("requested", &[]);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let id2 = f.stash("other", &[]);
        let journal2 = f.path("state").join(format!("stash-{id2}.journal"));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let j2_bg = journal2.clone();
        let bg = std::thread::spawn(move || {
            for _ in 0..40 {
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(file) = fs::OpenOptions::new().write(true).open(&j2_bg) {
                    let _ = file.set_modified(std::time::SystemTime::now());
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let _ = fs::remove_file(&j2_bg);
        });

        let out = f.run(&["pop", f.path("requested").to_str().unwrap(), "--json"]);
        stop.store(true, Ordering::Relaxed);
        bg.join().unwrap();

        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert_eq!(fs::read(f.path("requested/keep.txt")).unwrap(), b"keep-me");
    }
}

#[test]
fn a_project_folder_left_in_place_is_counted_and_the_folder_is_not_clear() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"a");
    f.write("tree/proj/Cargo.toml", b"[package]\n");
    let tree = f.path("tree");
    let out = f.run(&[tree.to_str().unwrap(), "--json"]);
    // Leaving a project is stash's rule, not a failure: done, and not clear.
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(query(&out, "value['status']"), "done");
    assert_eq!(query(&out, "value['details']['moved']"), "1");
    assert_eq!(query(&out, "value['details']['clear']"), "False");
    assert_eq!(query(&out, "value['details']['projects_skipped']"), "1");
    // The report changed, not what moves: the project stays where it was.
    assert_eq!(
        fs::read(f.path("tree/proj/Cargo.toml")).unwrap(),
        b"[package]\n"
    );
    assert!(!f.path("tree/a.txt").exists());

    f.write("other/b.txt", b"b");
    f.write("other/proj/Cargo.toml", b"[package]\n");
    let other = f.path("other");
    let out = f.run(&[other.to_str().unwrap()]);
    let said = text(&out.stdout);
    assert!(
        said.contains(
            "1 folder holds a project file and stays in place. The selected folder is NOT clear."
        ),
        "{said}"
    );
    assert!(!said.contains("The selected folder is clear"), "{said}");

    // Only a project left: nothing moves, and the folder is not called clear.
    let only = f.path("holding");
    f.write("holding/proj/Cargo.toml", b"[package]\n");
    let out = f.run(&[only.to_str().unwrap()]);
    let said = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("NOT clear"), "{said}");
    assert!(!said.contains("already clear"), "{said}");
    let out = f.run(&[only.to_str().unwrap(), "--json"]);
    assert_eq!(query(&out, "value['details']['projects_skipped']"), "1");
}

#[test]
fn a_folder_stash_never_moves_is_counted_and_the_folder_is_not_clear() {
    let f = Fixture::new();
    f.write("tree/a.txt", b"a");
    f.write("tree/node_modules/pkg/index.js", b"x");
    let tree = f.path("tree");
    let out = f.run(&[tree.to_str().unwrap(), "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(query(&out, "value['details']['clear']"), "False");
    assert_eq!(query(&out, "value['details']['system_skipped']"), "1");
    assert!(f.path("tree/node_modules/pkg/index.js").exists());

    f.write("only/node_modules/pkg/index.js", b"x");
    let only = f.path("only");
    let out = f.run(&[only.to_str().unwrap()]);
    let said = text(&out.stdout);
    assert!(said.contains("NOT clear"), "{said}");
    assert!(!said.contains("already clear"), "{said}");
}

#[test]
fn a_pop_after_one_item_was_restored_does_not_claim_a_run_failed() {
    let f = Fixture::new();
    for name in ["f1.txt", "f2.txt", "f3.txt"] {
        f.write(&format!("tree/{name}"), name.as_bytes());
    }
    let id = f.stash("tree", &[]);
    let out = f.run(&["pop", &id, "f1.txt"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let out = f.run(&["pop", "--id", &id]);
    let said = format!("{}{}", text(&out.stdout), text(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert!(said.contains("Restored 2 items."), "{said}");
    assert!(
        said.contains("1 item was already restored before this run."),
        "{said}"
    );
    assert!(!said.contains("did not finish"), "{said}");
    for name in ["f1.txt", "f2.txt", "f3.txt"] {
        assert_eq!(
            fs::read(f.path(&format!("tree/{name}"))).unwrap(),
            name.as_bytes()
        );
    }
}
