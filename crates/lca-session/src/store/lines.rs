//! The log's line primitives (gh #564): the tip scan `append` stamps from, the
//! atomic file write `meta.json` and `index.json` both go through, and the
//! project-directory lookup a fork chain needs.
//!
//! `write_atomic` is the one place a small file is replaced (gh #267's rename
//! discipline): the whole rule lives here so a caller cannot half-write one.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::Result;

use super::Session;

/// The newest record id in a log buffer (gh #37): newest line
/// first, skipping blanks and a partial crash tail. Empty when no
/// complete line names one.
pub(super) fn last_id_in(buf: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(buf);
    for line in text.lines().rev() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if let Some(id) = value.get("id").and_then(|v| v.as_str()) {
            return Some(id.to_string());
        }
    }
    None
}

/// The newest record id in a log, reading from the end (gh #741): 16 KiB first,
/// then twice as much each time, until a complete line that names an id is found.
pub(super) fn last_id_from_end<R: Read + Seek>(file: &mut R, len: u64) -> Result<Option<String>> {
    let mut take: u64 = 16 * 1024;
    loop {
        let start = len.saturating_sub(take);
        file.seek(SeekFrom::Start(start))?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        if let Some(id) = last_id_in(&buf) {
            return Ok(Some(id));
        }
        if start == 0 {
            return Ok(None);
        }
        take = take.saturating_mul(2);
    }
}

/// The project directory a session lives under. A session directory is
/// always `<data>/sessions/<project>/<id>`, so its parent is the project
/// key; a session whose directory has no parent is a broken handle, reported
/// as an I/O error rather than a panic.
pub(crate) fn project_dir_of(session: &Session) -> Result<&Path> {
    session.dir().parent().ok_or_else(|| {
        crate::Error::Io(std::io::Error::other(format!(
            "session directory {} has no project parent",
            session.dir().display()
        )))
    })
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    lca_permissions::replace_private(path, bytes)?;
    Ok(())
}

/// Write a user-named export, keeping the process umask: an export is a copy
/// handed on, not a private store (gh #761). The temp name is unique so two
/// exports cannot clobber each other.
pub(crate) fn write_export(path: &Path, bytes: &[u8]) -> Result<()> {
    static EXPORT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sequence = EXPORT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "export".to_string());
    let temp = path.with_file_name(format!(
        ".{name}.{}.{sequence}.tmp",
        lca_protocol::instance_id()
    ));
    {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.flush()?;
    }
    if let Err(err) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(err.into());
    }
    Ok(())
}

/// The last byte of an open file, or `None` for an empty one (gh #625).
pub(super) fn last_byte(file: &mut std::fs::File, len: u64) -> Result<Option<u8>> {
    if len == 0 {
        return Ok(None);
    }
    let mut byte = [0u8; 1];
    file.seek(SeekFrom::Start(len - 1))?;
    file.read_exact(&mut byte)?;
    Ok(Some(byte[0]))
}

/// The byte offset just past the last newline at or before `end` (gh #625):
/// where the final, possibly torn, line begins.
///
/// Scans backwards in fixed chunks, so a torn tail costs a small read rather
/// than a whole-file scan. `None` when the file holds no newline at all.
pub(super) fn last_line_start(file: &mut std::fs::File, end: u64) -> Result<Option<u64>> {
    const CHUNK: u64 = 64 * 1024;
    let mut cursor = end;
    while cursor > 0 {
        let start = cursor.saturating_sub(CHUNK);
        let bytes = read_range(file, start, cursor - start)?;
        if let Some(position) = bytes.iter().rposition(|byte| *byte == b'\n') {
            return Ok(Some(start + position as u64 + 1));
        }
        cursor = start;
    }
    Ok(None)
}

/// Read `len` bytes at `offset` (gh #625): the tail checks' one read.
pub(super) fn read_range(file: &mut std::fs::File, offset: u64, len: u64) -> Result<Vec<u8>> {
    let mut bytes = vec![0u8; usize::try_from(len).unwrap_or(0)];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct Counting {
        inner: Cursor<Vec<u8>>,
        bytes: u64,
    }

    impl Read for Counting {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.bytes += n as u64;
            Ok(n)
        }
    }

    impl Seek for Counting {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    fn counting(bytes: Vec<u8>) -> (u64, Counting) {
        let len = bytes.len() as u64;
        (
            len,
            Counting {
                inner: Cursor::new(bytes),
                bytes: 0,
            },
        )
    }

    fn record_line(index: usize, pad: usize) -> String {
        let base = format!("{{\"v\":1,\"id\":\"r-{index:06}\",\"pad\":\"");
        let tail = "\"}\n";
        let extra = pad.saturating_sub(base.len() + tail.len());
        format!("{base}{}{tail}", "x".repeat(extra))
    }

    // Verifies: gh #741 - finding the last id of a large log with small records
    // reads only the last 16 KiB.
    #[test]
    fn an_append_reads_only_the_tail_it_needs() {
        let mut log = String::new();
        let mut index = 0;
        while log.len() < 4 * 1024 * 1024 {
            log.push_str(&record_line(index, 199));
            index += 1;
        }
        let (len, mut file) = counting(log.into_bytes());
        let id = last_id_from_end(&mut file, len).expect("read last id");
        assert_eq!(id.as_deref(), Some(format!("r-{:06}", index - 1).as_str()));
        assert!(
            file.bytes <= 16 * 1024,
            "read {} bytes, not the whole 4 MiB log",
            file.bytes
        );
    }

    // Verifies: gh #741 - a last record larger than the first read is found by
    // doubling, still well under four times its size.
    #[test]
    fn a_large_last_record_is_still_found() {
        let mut log = String::new();
        let mut index = 0;
        while log.len() < 150 * 1024 {
            log.push_str(&record_line(index, 199));
            index += 1;
        }
        log.push_str(&format!(
            "{{\"v\":1,\"id\":\"big-last\",\"pad\":\"{}\"}}\n",
            "y".repeat(100 * 1024)
        ));
        let (len, mut file) = counting(log.into_bytes());
        let id = last_id_from_end(&mut file, len).expect("read last id");
        assert_eq!(id.as_deref(), Some("big-last"));
        assert!(
            file.bytes < 400_000,
            "doubling costs under 4x the last record: {} bytes",
            file.bytes
        );
    }

    // Verifies: gh #741 - a torn final line is skipped and the last complete
    // record's id wins.
    #[test]
    fn a_torn_last_line_is_skipped() {
        let log = format!(
            "{}{}",
            record_line(0, 199),
            "{\"v\":1,\"t\":\"user\",\"id\":\"torn"
        );
        let (len, mut file) = counting(log.into_bytes());
        assert_eq!(
            last_id_from_end(&mut file, len)
                .expect("read last id")
                .as_deref(),
            Some("r-000000")
        );
    }
}
