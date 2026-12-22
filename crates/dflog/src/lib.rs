//! ArduPilot dataflash (`.bin`) log indexing.
//!
//! A log is a sequence of records. Each starts with the two header bytes
//! 0xA3 0x95 and a message type byte; the payload that follows has the fixed
//! length that the type's `FMT` record declared (`Length` counts the three
//! header bytes too). `FMT` (type 128) is the one message whose layout is
//! fixed by the format itself, since the first `FMT` record arrives before
//! any record could have described it.
//!
//! One pass over the bytes indexes every record and collects the accepted
//! formats:
//!
//! - A `FMT` record is accepted when its length is at least 3, every format
//!   character is known and the length equals 3 plus the sizes of its fields.
//!   Otherwise it is counted as rejected, an earlier definition of the same
//!   type stands, and the record itself is still indexed as a `FMT` record.
//!   A later accepted `FMT` for the same type or name replaces the earlier
//!   one, and a type redefined under another name drops the old name unless
//!   that name has since moved to a different type. A `FMT` describing type
//!   128 with any other length or format is rejected too: the built-in
//!   definition cannot be altered.
//! - A header whose type has no accepted format cannot be measured, so it is
//!   counted and the scan resumes one byte further on, as it does over any
//!   bytes between records.
//! - A record whose payload would run past the end of the data is not
//!   indexed; the scan stops there and flags the log as truncated.
//! - Inside an indexed record's payload nothing is a header.

// dflog is published, so a new variant must not break a caller's
// build, and neither may a new field.
#![warn(clippy::exhaustive_enums, clippy::exhaustive_structs)]

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::ops::Deref;
use std::path::Path;

#[cfg(feature = "mmap")]
use memmap2::Mmap;

// the README's examples compile, and the writer example runs, as doctests
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod access;
pub mod columns;
pub mod files;
#[cfg(feature = "parquet")]
pub mod parquet;
pub mod render;
pub mod time;
pub mod units;
pub mod write;

/// First byte of every record's header.
pub const HEAD_BYTE1: u8 = 0xA3;
/// Second byte of every record's header.
pub const HEAD_BYTE2: u8 = 0x95;
/// message type of the `FMT` record
pub const FMT_TYPE: u8 = 0x80;
/// `FMT` payload: type(1) + length(1) + name(4) + format(16) + labels(64)
pub const FMT_PAYLOAD_LEN: usize = 86;
pub(crate) const HEADER_LEN: usize = 3;

/// Size in bytes of one field of the given format character; None for a
/// character the format does not define.
pub fn field_size(code: u8) -> Option<usize> {
    Some(match code {
        b'b' | b'B' | b'M' => 1,
        b'h' | b'H' | b'c' | b'C' | b'g' => 2,
        // `n` is a four-character string
        b'i' | b'I' | b'e' | b'E' | b'L' | b'f' | b'n' => 4,
        b'q' | b'Q' | b'd' => 8,
        b'N' => 16,
        // `Z` is a 64-character string, `a` 32 int16 samples
        b'Z' | b'a' => 64,
        _ => return None,
    })
}

/// Index of every record found in a dataflash log.
#[derive(Debug, Default)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a record's offset and type are all the scan records about it"
)]
pub struct LogIndex {
    /// Byte offset of each record's 0xA3 header, in scan order.
    pub offsets: Vec<u64>,
    /// Message type byte of each record, parallel to `offsets`.
    pub types: Vec<u8>,
}

impl LogIndex {
    /// Number of records indexed.
    pub fn len(&self) -> usize {
        self.offsets.len()
    }

    /// Whether the scan indexed no records.
    pub fn is_empty(&self) -> bool {
        self.offsets.is_empty()
    }
}

/// One accepted `FMT` definition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_structs,
    reason = "mirrors the fields of the format's FMT record"
)]
pub struct FmtDef {
    /// Message type id the definition is for.
    pub id: u8,
    /// full record length including the 3 header bytes
    pub length: usize,
    /// Message name, such as `ATT`.
    pub name: String,
    /// Format characters, one per field (see [`field_size`]).
    pub format: String,
    /// Field names, one per format character when the definition is well
    /// formed; a definition whose counts differ is still accepted.
    pub labels: Vec<String>,
}

impl FmtDef {
    /// the built-in definition of the `FMT` message itself
    pub fn fmt_message() -> FmtDef {
        FmtDef {
            id: FMT_TYPE,
            length: HEADER_LEN + FMT_PAYLOAD_LEN,
            name: "FMT".into(),
            format: "BBnNZ".into(),
            labels: ["Type", "Length", "Name", "Format", "Columns"]
                .iter()
                .map(std::string::ToString::to_string)
                .collect(),
        }
    }

    /// payload bytes that follow the header; zero for a length shorter than
    /// the header, which only a hand-built definition can have
    pub fn payload_len(&self) -> usize {
        self.length.saturating_sub(HEADER_LEN)
    }

    /// Whether an accepted definition replaces the one in effect for its
    /// type. The layout of `FMT` itself is fixed by the format, so a `FMT`
    /// describing type 128 never does. The scan and the renderer's replay of
    /// the `FMT` records both apply this rule.
    pub(crate) fn takes_effect(&self) -> bool {
        self.id != FMT_TYPE
    }

    /// Parse a `FMT` payload; None when the definition is not usable.
    pub(crate) fn parse(payload: &[u8; FMT_PAYLOAD_LEN]) -> Option<FmtDef> {
        let length = payload[1] as usize;
        let format = ascii_trim_nul(&payload[6..22]);
        let mut fields_len = 0usize;
        for code in format.bytes() {
            fields_len += field_size(code)?;
        }
        if length < HEADER_LEN || length - HEADER_LEN != fields_len {
            return None;
        }
        Some(FmtDef {
            id: payload[0],
            length,
            name: ascii_trim_nul(&payload[2..6]),
            format,
            labels: ascii_trim_nul(&payload[22..86])
                .split(',')
                .map(|s| s.trim().to_string())
                .collect(),
        })
    }
}

fn ascii_trim_nul(bytes: &[u8]) -> String {
    let text: String = bytes.iter().map(|&b| b as char).collect();
    text.trim_matches('\0').to_string()
}

/// What the scan saw besides the records it indexed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ScanStats {
    /// headers whose type had no accepted format at that point
    pub unknown_type_records: u64,
    /// `FMT` records whose definition was not usable
    pub rejected_fmts: u64,
    /// the last record's payload ran past the end of the data
    pub truncated: bool,
}

/// Everything one pass over a log produces.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct Scan {
    /// Where each record starts, and its type.
    pub index: LogIndex,
    /// accepted definitions by message type id, the last one per id winning
    pub fmts: HashMap<u8, FmtDef>,
    /// message name -> type id, the last accepted `FMT` per name winning; a
    /// name is dropped when its type is redefined under another name
    pub name_to_id: HashMap<String, u8>,
    /// What the scan saw besides the records it indexed.
    pub stats: ScanStats,
}

impl Scan {
    fn accept(&mut self, def: FmtDef) {
        // a type redefined under another name no longer answers to the old
        // one, unless that name has since moved to a different type
        if let Some(old) = self.fmts.get(&def.id)
            && old.name != def.name
            && self.name_to_id.get(&old.name) == Some(&def.id)
        {
            self.name_to_id.remove(&old.name);
        }
        self.name_to_id.insert(def.name.clone(), def.id);
        self.fmts.insert(def.id, def);
    }
}

/// Scan a complete in-memory log image.
///
/// # Panics
///
/// Never: the one `expect` converts a slice already cut to the `FMT`
/// payload length.
pub fn scan(data: &[u8]) -> Scan {
    let mut out = Scan::default();
    out.accept(FmtDef::fmt_message());
    // payload length per message type, for the types with an accepted format
    let mut payload_lens: [Option<usize>; 256] = [None; 256];
    payload_lens[FMT_TYPE as usize] = Some(FMT_PAYLOAD_LEN);

    let len = data.len();
    let mut pos = 0usize;
    while pos + HEADER_LEN <= len {
        if data[pos] != HEAD_BYTE1 || data[pos + 1] != HEAD_BYTE2 {
            pos += 1;
            continue;
        }
        let start = pos;
        let msg_type = data[pos + 2];
        pos += HEADER_LEN;

        let Some(payload_len) = payload_lens[msg_type as usize] else {
            // not a record we can measure, so the header bytes themselves may
            // be data: resume one byte on, not after the type byte
            out.stats.unknown_type_records += 1;
            pos = start + 1;
            continue;
        };
        if pos + payload_len > len {
            out.stats.truncated = true;
            break;
        }
        let payload = &data[pos..pos + payload_len];
        pos += payload_len;

        if msg_type == FMT_TYPE {
            let payload: &[u8; FMT_PAYLOAD_LEN] = payload.try_into().expect("FMT payload length");
            match FmtDef::parse(payload) {
                Some(def) if def.takes_effect() => {
                    payload_lens[def.id as usize] = Some(def.payload_len());
                    out.accept(def);
                }
                // the log's own description of FMT is fine as long as it
                // agrees with the built-in one
                Some(def) => {
                    let built_in = FmtDef::fmt_message();
                    if def.length != built_in.length || def.format != built_in.format {
                        out.stats.rejected_fmts += 1;
                    }
                }
                None => out.stats.rejected_fmts += 1,
            }
        }

        out.index.offsets.push(start as u64);
        out.index.types.push(msg_type);
    }

    out
}

/// The bytes of a log, however they were obtained. Dereferences to the
/// byte slice.
#[non_exhaustive]
pub enum Source {
    /// a log held in memory
    Memory(Vec<u8>),
    /// a read-only memory map of a log file
    #[cfg(feature = "mmap")]
    Mapped(Mmap),
}

impl Source {
    /// The contents of a log file, read into memory. The source is a
    /// private copy: whatever happens to the file afterwards, the log stays
    /// readable.
    ///
    /// # Errors
    ///
    /// Any error opening or reading the file.
    pub fn open(path: &Path) -> io::Result<Source> {
        Ok(Source::Memory(std::fs::read(path)?))
    }

    /// A read-only memory map of a log file, behind the `mmap` feature. The
    /// file's pages are shared with the operating system's file cache
    /// instead of copied, which saves memory on a large log;
    /// [`Log::open_mapped`] has measurements.
    ///
    /// # Safety
    ///
    /// The file must stay unchanged and readable while the source lives:
    /// no program truncates, shrinks or rewrites it, and the drive or
    /// network share it is on stays attached. Breaking this is undefined
    /// behavior:
    ///
    /// - A rewrite changes the bytes under a live `&[u8]`.
    /// - A read past a truncated file's end raises `SIGBUS` on Linux and
    ///   macOS, which ends the process. Windows refuses to truncate a
    ///   mapped file.
    /// - A read from a drive that went away, such as a removed SD card or
    ///   a lost network share, fails inside the operating system and ends
    ///   the process, on every platform.
    ///
    /// None of these is a panic, so nothing can catch it. [`Source::open`]
    /// has no such condition.
    ///
    /// # Errors
    ///
    /// Any error opening or mapping the file.
    #[cfg(feature = "mmap")]
    #[expect(unsafe_code, reason = "memmap2 cannot map a file safely")]
    pub unsafe fn map(path: &Path) -> io::Result<Source> {
        let file = std::fs::File::open(path)?;
        // an empty file cannot be mapped, and has nothing to map
        if file.metadata()?.len() == 0 {
            return Ok(Source::Memory(Vec::new()));
        }
        // SAFETY: the caller promises the file stays unchanged and readable
        // while the map lives, which covers what `Mmap::map` asks: no
        // modification in or out of process
        let map = unsafe { Mmap::map(&file)? };
        Ok(Source::Mapped(map))
    }
}

/// The kind and size, not the bytes: a log runs to megabytes.
impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Source::Memory(_) => "Memory",
            #[cfg(feature = "mmap")]
            Source::Mapped(_) => "Mapped",
        };
        write!(f, "Source::{kind}({} bytes)", self.len())
    }
}

impl Deref for Source {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Source::Memory(bytes) => bytes,
            #[cfg(feature = "mmap")]
            Source::Mapped(map) => map,
        }
    }
}

impl From<Vec<u8>> for Source {
    fn from(bytes: Vec<u8>) -> Source {
        Source::Memory(bytes)
    }
}

/// Scan a log file.
///
/// # Errors
///
/// Any error from [`Source::open`].
pub fn scan_file(path: &Path) -> io::Result<Scan> {
    Ok(scan(&Source::open(path)?))
}

/// A scanned log kept open for record and column queries.
#[derive(Debug)]
pub struct Log {
    source: Source,
    /// Where each record starts, and its type.
    pub index: LogIndex,
    /// accepted definitions by message type id, the last one per id winning
    pub fmts: HashMap<u8, FmtDef>,
    /// message name -> type id, the last accepted `FMT` per name winning; a
    /// name is dropped when its type is redefined under another name
    pub name_to_id: HashMap<String, u8>,
    /// What the scan saw besides the records it indexed.
    pub stats: ScanStats,
}

impl Log {
    /// Open a log file, read into memory; see [`Source::open`].
    ///
    /// # Errors
    ///
    /// Any error from [`Source::open`]. A file that opens always scans: bytes
    /// that are not a log produce an empty index, not an error.
    pub fn open(path: &Path) -> io::Result<Log> {
        Ok(Self::from_source(Source::open(path)?))
    }

    /// Open a log file through a memory map, behind the `mmap` feature; see
    /// [`Source::map`].
    ///
    /// What it saves, measured 2026-12-20 with the `open_cost` example on
    /// the SITL corpus log repeated to size, with a warm file cache (median
    /// of three, open and scan together; Linux under WSL2, Windows 11 on
    /// the same machine):
    ///
    /// | Log | Linux, read | Linux, map | Windows, read | Windows, map |
    /// |---|---|---|---|---|
    /// | 250 MiB | 0.13 s | 0.06 s | 0.21 s | 0.17 s |
    /// | 1 GiB | 0.52 s | 0.22 s | 0.78 s | 0.64 s |
    ///
    /// Memory, on Linux: after a read, the process holds the file's size
    /// in private memory on top of the index, 1.22 GiB in all for the
    /// 1 GiB log. After a map it holds the index alone, 0.22 GiB, and the
    /// file's pages stay shared with the file cache.
    ///
    /// # Safety
    ///
    /// As for [`Source::map`]: the file must stay unchanged and readable
    /// while the log lives. No program truncates, shrinks or rewrites it,
    /// and its drive or network share stays attached.
    ///
    /// # Errors
    ///
    /// Any error from [`Source::map`].
    #[cfg(feature = "mmap")]
    #[expect(unsafe_code, reason = "a mapped log inherits the map's contract")]
    pub unsafe fn open_mapped(path: &Path) -> io::Result<Log> {
        // SAFETY: the caller makes the promise `Source::map` asks for
        Ok(Self::from_source(unsafe { Source::map(path)? }))
    }

    /// Scan a copy of an in-memory log image; `from_source` avoids the copy.
    pub fn from_bytes(data: &[u8]) -> Log {
        Self::from_source(Source::Memory(data.to_vec()))
    }

    /// Scan a source and keep it open.
    pub fn from_source(source: Source) -> Log {
        let scan = scan(&source);
        Log {
            source,
            index: scan.index,
            fmts: scan.fmts,
            name_to_id: scan.name_to_id,
            stats: scan.stats,
        }
    }

    /// the log's bytes
    pub fn data(&self) -> &[u8] {
        &self.source
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    //! Builders for synthetic log bytes.
    use super::*;

    /// a `FMT` record declaring `id` with the given full length
    pub fn fmt_record(id: u8, length: u8, name: &str, format: &str, labels: &str) -> Vec<u8> {
        let mut payload = [0u8; FMT_PAYLOAD_LEN];
        payload[0] = id;
        payload[1] = length;
        payload[2..2 + name.len()].copy_from_slice(name.as_bytes());
        payload[6..6 + format.len()].copy_from_slice(format.as_bytes());
        payload[22..22 + labels.len()].copy_from_slice(labels.as_bytes());
        record(FMT_TYPE, &payload)
    }

    /// a `FMT` record whose length matches its format
    pub fn fmt(id: u8, name: &str, format: &str, labels: &str) -> Vec<u8> {
        let fields: usize = format
            .bytes()
            .map(|c| field_size(c).expect("known format char"))
            .sum();
        fmt_record(id, (HEADER_LEN + fields) as u8, name, format, labels)
    }

    /// one record of `id` with the given payload
    pub fn record(id: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![HEAD_BYTE1, HEAD_BYTE2, id];
        out.extend_from_slice(payload);
        out
    }

    /// the built-in `FMT` definition as the record ArduPilot writes first
    pub fn fmt_of_fmt() -> Vec<u8> {
        fmt(FMT_TYPE, "FMT", "BBnNZ", "Type,Length,Name,Format,Columns")
    }

    pub fn concat(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.concat()
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;
    use std::path::PathBuf;

    fn testdata(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata")
            .join(name)
    }

    #[test]
    fn corpus_logs_scan_cleanly() {
        for name in ["copter.bin", "plane.bin", "rover.bin", "copter-isbd.bin"] {
            let scan = scan_file(&testdata(name)).expect(name);
            assert_eq!(scan.index.offsets.len(), scan.index.types.len(), "{name}");
            assert!(scan.index.len() > 10_000, "{name}: {}", scan.index.len());
            assert_eq!(scan.stats.rejected_fmts, 0, "{name}");
            assert_eq!(scan.stats.unknown_type_records, 0, "{name}");
            // SITL stops writing mid-record, so every corpus log ends with a
            // partial record that is not indexed
            assert!(scan.stats.truncated, "{name}");
            // every indexed record has an accepted format
            assert!(
                scan.index.types.iter().all(|t| scan.fmts.contains_key(t)),
                "{name}"
            );
        }
    }

    /// Complete records per corpus log, confirmed by an independent pass in
    /// Python over the same rules.
    #[test]
    fn corpus_record_counts_are_stable() {
        for (name, expected) in [
            ("copter.bin", 31866u64),
            ("plane.bin", 20884),
            ("rover.bin", 26334),
            ("copter-isbd.bin", 41133),
        ] {
            let scan = scan_file(&testdata(name)).expect(name);
            assert_eq!(scan.index.len() as u64, expected, "{name}");
        }
    }

    #[test]
    fn empty_and_header_only_input_yields_empty_index() {
        for data in [&[][..], &[HEAD_BYTE1], &[HEAD_BYTE1, HEAD_BYTE2]] {
            let scan = scan(data);
            assert!(scan.index.is_empty());
            assert_eq!(scan.stats, ScanStats::default());
            assert_eq!(scan.fmts.len(), 1, "only the built-in FMT");
        }
    }

    #[test]
    fn records_are_indexed_by_their_declared_length() {
        let data = concat(&[
            fmt_of_fmt(),
            fmt(1, "AAA", "Bh", "A,B"),
            record(1, &[7, 1, 0]),
            record(1, &[8, 2, 0]),
        ]);
        let scan = scan(&data);
        let fmt_len = (HEADER_LEN + FMT_PAYLOAD_LEN) as u64;
        assert_eq!(scan.index.types, vec![FMT_TYPE, FMT_TYPE, 1, 1]);
        assert_eq!(
            scan.index.offsets,
            vec![0, fmt_len, 2 * fmt_len, 2 * fmt_len + 6]
        );
        assert_eq!(scan.name_to_id["AAA"], 1);
        assert_eq!(scan.fmts[&1].labels, vec!["A", "B"]);
        assert_eq!(scan.stats, ScanStats::default());
    }

    #[test]
    fn header_bytes_inside_a_payload_are_data() {
        let data = concat(&[
            fmt(1, "AAA", "BBB", "A,B,C"),
            record(1, &[HEAD_BYTE1, HEAD_BYTE2, 1]),
            record(1, &[1, 2, 3]),
        ]);
        let scan = scan(&data);
        assert_eq!(scan.index.types, vec![FMT_TYPE, 1, 1]);
        assert_eq!(scan.stats.unknown_type_records, 0);
    }

    #[test]
    fn unknown_types_are_counted_and_skipped() {
        // two headers of an undefined type, then a defined record
        let data = concat(&[
            fmt(1, "AAA", "B", "A"),
            record(0x42, &[]),
            record(0x43, &[]),
            record(1, &[9]),
        ]);
        let scan = scan(&data);
        assert_eq!(scan.index.types, vec![FMT_TYPE, 1]);
        assert_eq!(scan.stats.unknown_type_records, 2);
    }

    #[test]
    fn a_record_starting_inside_an_unknown_header_is_found() {
        // garbage 0xA3 0x95 right before a real record: the false header's
        // "type" byte is the real header's first byte
        let data = concat(&[
            fmt(1, "AAA", "B", "A"),
            vec![HEAD_BYTE1, HEAD_BYTE2],
            record(1, &[9]),
        ]);
        let scan = scan(&data);
        assert_eq!(scan.index.types, vec![FMT_TYPE, 1]);
        assert_eq!(scan.stats.unknown_type_records, 1);
    }

    #[test]
    fn type_zero_is_an_ordinary_type() {
        let data = concat(&[fmt(0, "ZER", "B", "A"), record(0, &[1])]);
        let defined = scan(&data);
        assert_eq!(defined.index.types, vec![FMT_TYPE, 0]);
        // and a bare type-0 header with no definition is just unknown
        let undefined = scan(&[HEAD_BYTE1, HEAD_BYTE2, 0x00, 0xFF]);
        assert!(undefined.index.is_empty());
        assert_eq!(undefined.stats.unknown_type_records, 1);
    }

    #[test]
    fn a_truncated_last_record_is_dropped_and_flagged() {
        let mut data = concat(&[fmt(1, "AAA", "I", "A"), record(1, &[1, 2, 3, 4])]);
        data.truncate(data.len() - 1);
        let cut_record = scan(&data);
        assert_eq!(cut_record.index.types, vec![FMT_TYPE]);
        assert!(cut_record.stats.truncated);

        // a truncated FMT record likewise
        let mut data = fmt(1, "AAA", "I", "A");
        data.truncate(data.len() - 10);
        let cut_fmt = scan(&data);
        assert!(cut_fmt.index.is_empty());
        assert!(cut_fmt.stats.truncated);
        assert!(!cut_fmt.fmts.contains_key(&1));
    }

    #[test]
    fn malformed_fmts_are_rejected_but_indexed() {
        let cases = [
            ("length below a header", fmt_record(1, 2, "AAA", "B", "A")),
            ("length above its fields", fmt_record(1, 5, "AAA", "B", "A")),
            ("length below its fields", fmt_record(1, 4, "AAA", "I", "A")),
            ("unknown format char", fmt_record(1, 4, "AAA", "x", "A")),
        ];
        for (what, bad) in cases {
            let data = concat(&[bad, record(1, &[1])]);
            let scan = scan(&data);
            assert_eq!(scan.index.types, vec![FMT_TYPE], "{what}");
            assert_eq!(scan.stats.rejected_fmts, 1, "{what}");
            assert_eq!(scan.stats.unknown_type_records, 1, "{what}");
            assert!(!scan.fmts.contains_key(&1), "{what}");
        }
    }

    #[test]
    fn a_rejected_fmt_keeps_the_earlier_definition() {
        let data = concat(&[
            fmt(1, "AAA", "B", "A"),
            fmt_record(1, 2, "AAA", "B", "A"),
            record(1, &[5]),
        ]);
        let scan = scan(&data);
        assert_eq!(scan.index.types, vec![FMT_TYPE, FMT_TYPE, 1]);
        assert_eq!(scan.stats.rejected_fmts, 1);
        assert_eq!(scan.fmts[&1].format, "B");
    }

    #[test]
    fn the_last_accepted_fmt_wins_per_id_and_per_name() {
        let data = concat(&[
            fmt(1, "AAA", "B", "A"),
            fmt(1, "BBB", "H", "B"),
            fmt(2, "BBB", "I", "C"),
            record(1, &[1, 2]),
        ]);
        let scan = scan(&data);
        assert_eq!(scan.fmts[&1].name, "BBB");
        assert_eq!(scan.fmts[&1].format, "H");
        assert_eq!(scan.name_to_id["BBB"], 2);
        assert!(
            !scan.name_to_id.contains_key("AAA"),
            "a renamed type no longer answers to its old name"
        );
        assert_eq!(scan.index.types, vec![FMT_TYPE, FMT_TYPE, FMT_TYPE, 1]);
    }

    #[test]
    fn a_rename_keeps_a_name_that_moved_to_another_type() {
        let scan = scan(&concat(&[
            fmt(1, "AAA", "B", "A"),
            fmt(2, "AAA", "H", "A"),
            fmt(1, "CCC", "I", "C"),
        ]));
        assert_eq!(scan.name_to_id["AAA"], 2);
        assert_eq!(scan.name_to_id["CCC"], 1);
        assert_eq!(scan.fmts[&2].format, "H");
    }

    #[test]
    fn the_fmt_message_layout_cannot_be_redefined() {
        let data = concat(&[
            fmt_record(FMT_TYPE, 4, "FMT", "B", "A"),
            fmt(1, "AAA", "B", "A"),
            record(1, &[1]),
        ]);
        let redefining = scan(&data);
        assert_eq!(redefining.fmts[&FMT_TYPE], FmtDef::fmt_message());
        assert_eq!(redefining.index.types, vec![FMT_TYPE, FMT_TYPE, 1]);
        assert_eq!(redefining.stats.rejected_fmts, 1);

        // the log's own matching description of FMT is not a rejection
        let agreeing = scan(&concat(&[fmt_of_fmt(), fmt(1, "AAA", "B", "A")]));
        assert_eq!(agreeing.stats.rejected_fmts, 0);
    }

    #[test]
    fn bytes_between_records_are_skipped() {
        let data = concat(&[
            fmt(1, "AAA", "B", "A"),
            vec![0, 1, 2, HEAD_BYTE1, 3, HEAD_BYTE2],
            record(1, &[1]),
        ]);
        let scan = scan(&data);
        assert_eq!(scan.index.types, vec![FMT_TYPE, 1]);
        assert_eq!(scan.stats, ScanStats::default());
    }

    #[test]
    fn a_log_exposes_the_scan() {
        let data = concat(&[fmt(1, "AAA", "B", "A"), record(1, &[1])]);
        let log = Log::from_bytes(&data);
        assert_eq!(log.index.types, vec![FMT_TYPE, 1]);
        assert_eq!(log.name_to_id["AAA"], 1);
        assert_eq!(log.stats, ScanStats::default());
        assert_eq!(log.data(), &*data);
    }

    #[test]
    fn an_empty_log_has_no_data() {
        let log = Log::from_bytes(&[]);
        assert_eq!(log.data(), b"");
        assert!(log.index.is_empty());

        let path =
            std::env::temp_dir().join(format!("dflog-empty-source-{}.bin", std::process::id()));
        std::fs::write(&path, []).unwrap();
        let opened = Log::open(&path).unwrap();
        assert_eq!(opened.data(), b"");
        assert!(scan_file(&path).unwrap().index.is_empty());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_source_debugs_as_its_size() {
        let source = Source::Memory(vec![0; 1000]);
        assert_eq!(format!("{source:?}"), "Source::Memory(1000 bytes)");
    }

    /// A copy of a corpus log under a name of the test's own, removed when
    /// dropped.
    struct TempLog(PathBuf);

    impl TempLog {
        fn copy_of(name: &str, tag: &str) -> TempLog {
            let path =
                std::env::temp_dir().join(format!("dflog-{tag}-{}-{name}", std::process::id()));
            std::fs::copy(testdata(name), &path).unwrap();
            TempLog(path)
        }

        fn truncate(&self) -> io::Result<()> {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&self.0)?
                .set_len(0)
        }
    }

    impl Drop for TempLog {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn an_open_log_outlives_its_file_being_truncated() {
        let original = std::fs::read(testdata("copter.bin")).unwrap();
        let file = TempLog::copy_of("copter.bin", "truncated");
        let log = Log::open(&file.0).unwrap();

        file.truncate().unwrap();
        assert_eq!(std::fs::metadata(&file.0).unwrap().len(), 0);

        assert!(log.data() == original.as_slice(), "the log's bytes changed");
        let expected = Log::from_bytes(&original);
        assert_eq!(log.index.offsets, expected.index.offsets);
        // compared as text: NaN fields are not equal to themselves
        for (got, want) in log.records().zip(expected.records()) {
            assert_eq!(
                format!("{:?}", got.values()),
                format!("{:?}", want.values()),
                "record {}",
                want.lineno
            );
        }
        assert_eq!(log.records().count(), expected.records().count());
    }

    #[cfg(feature = "mmap")]
    #[test]
    #[expect(unsafe_code, reason = "tests the mapped open")]
    fn a_mapped_log_reads_as_an_open_one() {
        let path = testdata("copter.bin");
        // SAFETY: nothing writes the corpus while the tests run
        let mapped = unsafe { Log::open_mapped(&path) }.unwrap();
        let read = Log::open(&path).unwrap();
        assert!(
            matches!(mapped.source, Source::Mapped(_)),
            "{:?}",
            mapped.source
        );
        assert!(mapped.data() == read.data(), "the bytes differ");
        assert_eq!(mapped.index.offsets, read.index.offsets);

        let empty = TempLog::copy_of("copter.bin", "mapped-empty");
        empty.truncate().unwrap();
        // SAFETY: the file is this test's own
        let mapped_empty = unsafe { Log::open_mapped(&empty.0) }.unwrap();
        assert_eq!(mapped_empty.data(), b"");
    }

    /// Windows refuses to shrink a file while a view of it is mapped, which
    /// the safety section of `Source::map` relies on.
    #[cfg(all(windows, feature = "mmap"))]
    #[test]
    #[expect(unsafe_code, reason = "tests the mapped open")]
    fn windows_will_not_truncate_a_mapped_log() {
        let file = TempLog::copy_of("copter.bin", "mapped-truncate");
        // SAFETY: the truncation below is refused, which is what is tested;
        // if it were not, the bytes are not read again
        let mapped = unsafe { Log::open_mapped(&file.0) }.unwrap();
        assert!(file.truncate().is_err(), "the truncation went through");
        let len = std::fs::metadata(&file.0).unwrap().len();
        assert_eq!(mapped.data().len() as u64, len);
    }

    #[test]
    fn a_source_from_a_vec_is_not_copied() {
        let data = concat(&[fmt(1, "AAA", "B", "A"), record(1, &[1])]);
        let ptr = data.as_ptr();
        let log = Log::from_source(data.into());
        assert_eq!(log.data().as_ptr(), ptr);
        assert_eq!(log.index.types, vec![FMT_TYPE, 1]);
    }

    #[test]
    fn open_reads_the_whole_file() {
        let data = std::fs::read(testdata("copter.bin")).unwrap();
        let log = Log::open(&testdata("copter.bin")).unwrap();
        assert_eq!(log.data(), &*data);
    }
}
