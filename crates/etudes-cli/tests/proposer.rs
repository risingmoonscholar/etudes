//! `etudes proposer`: the built-in proposer as a `--proposer` program.

mod common;

use common::{Base, KEY_A, etudes, etudes_path, query, text};
use std::io::Write;
use std::process::{Output, Stdio};

fn ask(args: &[&str], request: &str) -> Output {
    let mut child = etudes()
        .arg("proposer")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

const REQUEST: &str = r#"{"schema_version":1,"plan_digest":"abc123","intent":"kestrel into Birds, invoices",
"existing_folders":["Invoices"],
"items":[{"id":"i-000000","name":"kestrel-notes.md","size":3,"group":null},
         {"id":"i-000001","name":"invoice-acme.txt","size":3,"group":"Text"},
         {"id":"i-000002","name":"plain.md","size":3,"group":null},
         {"id":"i-000003","name":"photo.png","size":3,"group":"Images"}],
"preferences":[{"extension":null,"name_contains":"acme","action":"move","folder":"Clients"}]}"#;

#[test]
fn a_request_on_stdin_gets_a_proposal_on_stdout_and_nothing_else() {
    let out = ask(&[], REQUEST);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert_eq!(
        query(
            &stdout,
            "(value['schema_version'], value['plan_digest'], value['rest'])"
        ),
        "(1, 'abc123', 'leave')"
    );
    assert_eq!(
        query(
            &stdout,
            "[(d['item'], d['folder'], d['mode']) for d in value['decisions']]"
        ),
        "[('i-000000', 'Birds', 'allow_create'), ('i-000001', 'Invoices', 'require_existing'), ('i-000003', 'Images', 'allow_create')]"
    );
    // The same request, the same answer.
    assert_eq!(text(&ask(&[], REQUEST).stdout), stdout);
}

#[test]
fn a_root_lets_it_read_the_opening_text_of_files_directly_there() {
    let base = Base::new("proposer-root");
    std::fs::write(
        base.dir.join("plain.md"),
        "about the kestrel survey\nkestrel counts\n",
    )
    .unwrap();
    let plain = text(&ask(&[], REQUEST).stdout);
    assert!(!plain.contains("i-000002"), "{plain}");
    let rooted = ask(&["--root", base.dir.to_str().unwrap()], REQUEST);
    assert_eq!(rooted.status.code(), Some(0), "{}", text(&rooted.stderr));
    assert_eq!(
        query(
            &text(&rooted.stdout),
            "[d['folder'] for d in value['decisions'] if d['item'] == 'i-000002']"
        ),
        "['Birds']"
    );
    assert!(!text(&rooted.stdout).contains("survey"));
}

#[test]
fn a_bad_request_is_refused_and_proposes_nothing() {
    for (args, request) in [
        (&[][..], "not json"),
        (&[], "[]"),
        (&[], r#"{"schema_version":2,"plan_digest":"x","items":[]}"#),
        (&[], r#"{"schema_version":1,"items":[]}"#),
        (
            &[],
            r#"{"schema_version":1,"plan_digest":"x","items":[{"id":"i-000000"}]}"#,
        ),
        // Argument errors exit before reading stdin. A parent writing a
        // request races the closing read end (EPIPE).
        // https://man7.org/linux/man-pages/man7/pipe.7.html
        (&["--bogus"], ""),
        (&["--root"], ""),
    ] {
        let out = ask(args, request);
        assert_eq!(out.status.code(), Some(2), "{args:?} {request}");
        assert!(out.stdout.is_empty(), "{args:?} {request}");
    }
    let help = ask(&["--help"], "");
    assert_eq!(help.status.code(), Some(0));
    assert!(text(&help.stdout).contains("etudes proposer [--root DIR]"));
}

#[test]
fn sweep_accepts_it_as_a_proposer_through_a_symlink() {
    let base = Base::new("proposer-link");
    let folder = base.dir.join("desk");
    std::fs::create_dir_all(&folder).unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 86_400);
    for name in ["kestrel-one.dat", "kestrel-two.dat", "other.dat"] {
        let file = folder.join(name);
        std::fs::write(&file, "x").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    let link = base.dir.join("etudes-proposer");
    std::os::unix::fs::symlink(etudes_path(), &link).unwrap();
    let out = base.run(
        Some(KEY_A),
        &[
            "sweep",
            folder.to_str().unwrap(),
            "--since",
            "0",
            "--plan",
            "--intent",
            "kestrel into Birds",
            "--proposer",
            link.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert_eq!(
        query(
            &stdout,
            "(value['details']['proposer']['moves'], value['details']['proposer']['created_folders'])"
        ),
        "(2, ['Birds'])"
    );
    assert!(
        folder.join("kestrel-one.dat").is_file(),
        "planning moved a file"
    );
}
