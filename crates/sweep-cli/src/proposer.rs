//! `--proposer EXECUTABLE`: an explicit, opt-in hook that asks another
//! program where eligible files should go.
//!
//! Sweep runs the executable directly (never through a shell), writes one
//! bounded JSON request to its standard input, and reads at most
//! `MAX_PROPOSAL_BYTES` of standard output. What comes back is an ordinary
//! proposal and is checked by `etude_core::proposal::propose` against the
//! plan sweep just made, exactly as `sweep propose` checks a file: an item
//! that is not in the plan's eligible list, which no personal record, project
//! file, download in progress, recent file, symlink or hidden item ever is,
//! refuses the whole answer. A proposer that exits with an error, says
//! nothing, says too much, takes too long or answers with anything that is
//! not a valid proposal is refused too, and nothing is moved or saved.
//!
//! The request names the files the plan may move (with their sizes and the
//! group sweep chose), the plan root's visible folders, the saved
//! preferences and the caller's intent. It never carries file contents.

use etude_core::json as j;
use etude_core::proposal::MAX_PROPOSAL_BYTES;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const SCHEMA_VERSION: u32 = 1;
/// A request larger than this is not sent.
pub const MAX_REQUEST_BYTES: usize = 8 * 1024 * 1024;
/// How long a proposer may take before it is stopped.
pub const TIMEOUT: Duration = Duration::from_secs(120);

/// Why the proposer's answer could not be had. Its proposal, once read, is
/// judged by `proposal::propose`, not here.
#[derive(Debug)]
pub enum Failure {
    /// The executable could not be started.
    Spawn(String),
    /// The request would be larger than `MAX_REQUEST_BYTES`.
    RequestTooLarge,
    /// It exited with an error, or was stopped by a signal.
    Exit(String),
    /// It wrote more than `MAX_PROPOSAL_BYTES`.
    TooMuch,
    /// It did not finish within `TIMEOUT`.
    TimedOut,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(why) => write!(f, "the proposer could not be started: {why}"),
            Self::RequestTooLarge => f.write_str("the plan is too large to send to a proposer"),
            Self::Exit(how) => write!(f, "the proposer {how}"),
            Self::TooMuch => f.write_str("the proposer wrote more than 1 MiB"),
            Self::TimedOut => write!(
                f,
                "the proposer did not answer within {} seconds and was stopped",
                TIMEOUT.as_secs()
            ),
        }
    }
}

/// The request one proposer gets.
pub fn request(
    digest: &str,
    intent: Option<&str>,
    folders: &[String],
    items_json: &str,
    preferences_json: &str,
) -> String {
    j::obj(&[
        ("schema_version", j::num(SCHEMA_VERSION)),
        ("plan_digest", j::str(digest)),
        (
            "intent",
            intent.map(j::str).unwrap_or_else(|| "null".into()),
        ),
        (
            "existing_folders",
            j::arr(folders.iter().map(|folder| j::str(folder))),
        ),
        ("items", items_json.to_owned()),
        ("preferences", preferences_json.to_owned()),
    ])
}

/// The visible real folders directly under `root` that can take a file,
/// sorted. A package or a project folder is one item, not a place to file
/// things, so it is not offered. Metadata and folder listings only.
pub fn existing_folders(root: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(root)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| !name.starts_with('.'))
                .filter(|name| !etude_core::scan::is_whole_unit(&root.join(name)))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// Run `executable` with `request` on its standard input and return what it
/// wrote to standard output.
pub fn run(executable: &Path, request: &str) -> Result<Vec<u8>, Failure> {
    if request.len() > MAX_REQUEST_BYTES {
        return Err(Failure::RequestTooLarge);
    }
    let mut child = Command::new(executable)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| Failure::Spawn(etude_cli_support::plain_io_error(&e)))?;
    let mut stdin = child.stdin.take().expect("piped");
    let body = request.as_bytes().to_vec();
    // Written from its own thread: a proposer that answers before it has read
    // everything must not leave both sides waiting on a full pipe.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&body);
        drop(stdin);
    });
    let mut stdout = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = (&mut stdout)
            .take(MAX_PROPOSAL_BYTES + 1)
            .read_to_end(&mut bytes);
        (result, bytes)
    });
    let deadline = Instant::now() + TIMEOUT;
    let mut reader = Some(reader);
    let mut read_back = None;
    let status = loop {
        // Its output is complete, or past the limit: either way nothing more
        // is read, so a proposer still writing is stopped rather than awaited.
        if reader.as_ref().is_some_and(|r| r.is_finished()) {
            let done = reader.take().expect("checked").join();
            let done = done.unwrap_or((Ok(0), Vec::new()));
            if done.1.len() as u64 > MAX_PROPOSAL_BYTES {
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer.join();
                return Err(Failure::TooMuch);
            }
            read_back = Some(done);
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(Failure::TimedOut);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(Failure::Exit(format!(
                    "could not be waited for: {}",
                    etude_cli_support::plain_io_error(&e)
                )));
            }
        }
    };
    let _ = writer.join();
    let status = status?;
    let (read, bytes) = match (read_back, reader) {
        (Some(done), _) => done,
        (None, Some(reader)) => reader.join().unwrap_or((Ok(0), Vec::new())),
        (None, None) => (Ok(0), Vec::new()),
    };
    if bytes.len() as u64 > MAX_PROPOSAL_BYTES {
        return Err(Failure::TooMuch);
    }
    if !status.success() {
        return Err(Failure::Exit(match status.code() {
            Some(code) => format!("exited with status {code}"),
            None => "was stopped by a signal".into(),
        }));
    }
    read.map_err(|e| {
        Failure::Exit(format!(
            "could not be read: {}",
            etude_cli_support::plain_io_error(&e)
        ))
    })?;
    Ok(bytes)
}
