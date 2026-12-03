//! The archive bytes: a deterministic tar stream, compressed by
//! a trusted system `gzip -n -6 -c` (resolved from `/usr/bin` then `/bin`,
//! never `$PATH`) or not at all, hashed as it is written.
//!
//! Files are read on the command thread, so the read receipt counts them.
//! For `.tar.gz` a second thread copies gzip's output to the file and hashes
//! it; gzip runs with an empty environment (`GZIP` in it would change the
//! level) and `-n`, so no name or time reaches the gzip header. Both GNU/BSD
//! gzip and BusyBox gzip (verified in BusyBox 1.36.1 `archival/gzip.c`) accept
//! `-n -6 -c` and omit filenames and timestamps (`mtime = 0`).

use crate::tar;
use crate::walk::{Item, Kind};
use etude_core::sha256::Sha256;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::process::{Command, Stdio};

use etude_cli_support::system_tool::{self, SystemTool};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    TarGz,
    Tar,
}

impl Format {
    /// The format an output name asks for, by suffix, without regard to case.
    pub fn of(name: &str) -> Option<Format> {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
            Some(Format::TarGz)
        } else if lower.ends_with(".tar") {
            Some(Format::Tar)
        } else {
            None
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Format::TarGz => "tar.gz",
            Format::Tar => "tar",
        }
    }
}

/// One packed file, for the manifest.
#[derive(Debug, Clone)]
pub struct FileRecord {
    pub path: String,
    pub size: u64,
    pub mode: u32,
    pub sha256: String,
}

/// What was written.
#[derive(Debug)]
pub struct Written {
    pub files: Vec<FileRecord>,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug)]
pub enum WriteError {
    /// A file changed between the walk and its read.
    Changed(String),
    /// A file could not be read.
    Read(String, std::io::Error),
    /// The archive could not be written.
    Output(std::io::Error),
    /// gzip could not run or failed.
    Compressor(String),
}

/// Counts and hashes what passes through.
pub struct Hashing<W> {
    inner: W,
    hasher: Sha256,
    bytes: u64,
}

impl<W: Write> Hashing<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            bytes: 0,
        }
    }

    pub fn finish(self) -> (String, u64) {
        (self.hasher.hex(), self.bytes)
    }
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.hasher.update(&buf[..written]);
        self.bytes += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// The whole tar stream for `items` into `out`. Errors writing `out` are
/// `Output`; errors reading a file are `Read` or `Changed`.
pub fn write_tar<W: Write>(items: &[Item], out: &mut W) -> Result<Vec<FileRecord>, WriteError> {
    let mut records = Vec::new();
    let mut buffer = vec![0u8; 256 * 1024];
    for item in items {
        let kind = match item.kind {
            Kind::File => tar::Kind::File,
            Kind::Directory => tar::Kind::Directory,
        };
        let mode = tar::normalized_mode(kind, item.executable);
        if item.kind == Kind::Directory {
            out.write_all(&tar::entry_header(&item.path, kind, mode, 0))
                .map_err(WriteError::Output)?;
            continue;
        }
        let read_error = |error| WriteError::Read(item.path.clone(), error);
        let mut file = etude_core::scan::observe_read(
            "selected_tree_bytes",
            std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(crate::publish::nofollow())
                .open(&item.absolute),
        )
        .map_err(read_error)?;
        let meta = file.metadata().map_err(read_error)?;
        if !meta.is_file()
            || meta.dev() != item.device
            || meta.ino() != item.inode
            || meta.len() != item.size
        {
            return Err(WriteError::Changed(item.path.clone()));
        }
        out.write_all(&tar::entry_header(&item.path, kind, mode, item.size))
            .map_err(WriteError::Output)?;
        let mut hasher = Sha256::new();
        let mut left = item.size;
        while left > 0 {
            let want = buffer
                .len()
                .min(usize::try_from(left).unwrap_or(usize::MAX));
            let got = match file.read(&mut buffer[..want]) {
                Ok(0) => return Err(WriteError::Changed(item.path.clone())),
                Ok(got) => got,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(read_error(error)),
            };
            hasher.update(&buffer[..got]);
            out.write_all(&buffer[..got]).map_err(WriteError::Output)?;
            left -= got as u64;
        }
        // One more byte would mean the file grew after its size was taken.
        match file.read(&mut buffer[..1]) {
            Ok(0) => {}
            Ok(_) => return Err(WriteError::Changed(item.path.clone())),
            Err(error) => return Err(read_error(error)),
        }
        out.write_all(&vec![0u8; tar::padding(item.size)])
            .map_err(WriteError::Output)?;
        records.push(FileRecord {
            path: item.path.clone(),
            size: item.size,
            mode,
            sha256: hasher.hex(),
        });
    }
    out.write_all(&tar::TRAILER).map_err(WriteError::Output)?;
    Ok(records)
}

/// Write the archive in `format` into `file`.
pub fn write(items: &[Item], format: Format, file: &mut File) -> Result<Written, WriteError> {
    match format {
        Format::Tar => {
            let mut out = Hashing::new(std::io::BufWriter::with_capacity(256 * 1024, file));
            let files = write_tar(items, &mut out)?;
            out.flush().map_err(WriteError::Output)?;
            let (sha256, bytes) = out.finish();
            Ok(Written {
                files,
                sha256,
                bytes,
            })
        }
        Format::TarGz => gzip(items, file),
    }
}

fn gzip(items: &[Item], file: &mut File) -> Result<Written, WriteError> {
    let gzip_tool = system_tool::resolve(SystemTool::Gzip)
        .map_err(|error| WriteError::Compressor(error.to_string()))?;
    let gzip_label = etude_cli_support::shown(&gzip_tool.path);
    let mut command = Command::new(&gzip_tool.path);
    // gzip gets an empty environment: it reads options from one otherwise.
    // Each variable is removed by name; the test-key check reserves the
    // one-call form for runs of this project's own tools.
    for (name, _) in std::env::vars_os() {
        command.env_remove(name);
    }
    let mut child = command
        .args(["-n", "-6", "-c"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            WriteError::Compressor(format!(
                "could not start {gzip_label}: {}",
                etude_cli_support::plain_io_error(&error)
            ))
        })?;
    let stdin = child.stdin.take().expect("stdin was piped");
    let mut stdout = child.stdout.take().expect("stdout was piped");
    std::thread::scope(|scope| {
        let copier = scope.spawn(move || {
            let mut out = Hashing::new(std::io::BufWriter::with_capacity(256 * 1024, file));
            std::io::copy(&mut stdout, &mut out)?;
            out.flush()?;
            Ok::<_, std::io::Error>(out.finish())
        });
        let mut input = std::io::BufWriter::with_capacity(256 * 1024, stdin);
        let tarred = write_tar(items, &mut input).and_then(|files| {
            input.flush().map_err(WriteError::Output)?;
            Ok(files)
        });
        drop(input);
        if tarred.is_err() {
            let _ = child.kill();
        }
        let copied = copier
            .join()
            .unwrap_or_else(|_| Err(std::io::Error::other("the copy thread stopped")));
        let status = child.wait();
        let files = match tarred {
            Ok(files) => files,
            // A write error on gzip's input usually means gzip stopped; its
            // own failure says more than the broken pipe.
            Err(WriteError::Output(_)) if !matches!(&status, Ok(s) if s.success()) => {
                return Err(WriteError::Compressor(format!(
                    "{gzip_label} stopped early"
                )));
            }
            Err(error) => return Err(error),
        };
        let (sha256, bytes) = copied.map_err(WriteError::Output)?;
        match status {
            Ok(status) if status.success() => Ok(Written {
                files,
                sha256,
                bytes,
            }),
            Ok(status) => Err(WriteError::Compressor(format!(
                "{gzip_label} failed ({status})"
            ))),
            Err(error) => Err(WriteError::Compressor(format!(
                "could not wait for {gzip_label}: {}",
                etude_cli_support::plain_io_error(&error)
            ))),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_come_from_the_suffix() {
        assert_eq!(Format::of("a.tar.gz"), Some(Format::TarGz));
        assert_eq!(Format::of("a.TGZ"), Some(Format::TarGz));
        assert_eq!(Format::of("a.tar"), Some(Format::Tar));
        assert_eq!(Format::of("a.zip"), None);
        assert_eq!(Format::of("a.gz"), None);
        assert_eq!(Format::of("tar"), None);
    }

    #[test]
    fn hashing_counts_and_hashes_what_passes() {
        let mut out = Hashing::new(Vec::new());
        out.write_all(b"ab").unwrap();
        out.write_all(b"c").unwrap();
        let (sha, bytes) = out.finish();
        assert_eq!(bytes, 3);
        assert_eq!(sha, etude_core::sha256::hex_digest(b"abc"));
    }
}
