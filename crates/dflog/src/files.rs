//! The files an autopilot stored in a log.
//!
//! ArduPilot copies some files into the log as `FILE` records, 64 bytes a
//! record: on arming, a set of system files such as `@SYS/uarts.txt` and
//! `@ROMFS/hwdef.dat`, and others when the firmware asks. Each record
//! carries the file's name, the offset of its bytes in the file and how
//! many of the 64 belong to the file. [`stored`] puts the pieces back
//! together.
//!
//! What the records do not say, and how [`stored`] reads them:
//!
//! - **Where a file ends.** No record marks the end, so a file whose last
//!   records were lost comes out short, with nothing to show for it.
//! - **Which copy a piece belongs to.** A file is stored again on every
//!   arming. A piece at offset 0 starts a new copy; any other piece goes
//!   to the latest copy of that name. One piece at offset 0 does not
//!   start a copy: the one that repeats all the latest copy holds so far,
//!   as a first piece logged twice does.
//! - **Whether an offset is damaged.** A record lost from the log leaves
//!   a gap, and a gap is filled with zeros. An offset far out of place
//!   would leave a gap too, as large as the offset says. So the gaps of
//!   all files together may not pass the bytes all pieces carry: a piece
//!   that would take them past that is left out, and counted. Gaps are
//!   added up in log order. Once they are close to that limit, a later
//!   file is cut short at its next gap, and its pieces after the gap are
//!   counted as left out. It takes gaps about as large as all the log
//!   kept: very many lost records, or a damaged offset just small enough
//!   to pass for them.
//! - **The whole name.** The name field holds 16 characters. A longer path
//!   is stored as its last component, cut to 16, so two files can share a
//!   name. Stored one after the other they come out as two copies; stored
//!   in turns, their pieces cannot be told apart.

use std::collections::HashMap;

use crate::Log;
use crate::access::Record;

/// One copy of a file stored in a log, put together from its `FILE`
/// records.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StoredFile {
    /// The name as logged: up to 16 characters, a path such as
    /// `@SYS/uarts.txt` where it fits, else the path's last component.
    pub name: String,
    /// The contents, in file order. Bytes no record carried are zero.
    pub data: Vec<u8>,
    /// How many bytes of `data` no record carried: the gaps left by
    /// records the log lost, whatever order the others came in. Zero for
    /// a file stored whole, as far as the last piece placed.
    pub missing: u64,
}

/// What [`stored`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct StoredFiles {
    /// Every copy of every file, in the order their first pieces appear.
    pub files: Vec<StoredFile>,
    /// `FILE` records left out: those without the fields a piece needs,
    /// and those whose offset is taken for damage, since it would leave
    /// the files with more gaps than the records carry bytes, or reach
    /// past the size of the log itself.
    pub rejected: usize,
}

/// The files stored in `log`, put together from its `FILE` records; see
/// the [module documentation](self) for how the pieces are read. Empty for
/// a log without such records.
#[must_use]
pub fn stored(log: &Log) -> StoredFiles {
    // A stored file is smaller than the records that carry it, so an
    // offset past the log's own size is damage.
    let limit = log.data().len() as u64;
    // The zeros that fill gaps are held to the bytes all pieces carry.
    // Without a bound a damaged or hostile log fills memory with zeros,
    // as much as the log's size for every record. The size of the log is
    // too loose a bound: a damaged record could stay within it and use it
    // up, and the gaps of the files after it would be refused. What the
    // pieces carry is less, so such a record is itself refused, unless its
    // offset is small enough to pass for lost records.
    let carried: u64 = log
        .records_of(&["FILE"])
        .filter_map(|record| piece(&record, limit))
        .map(|(_, _, bytes)| bytes.len() as u64)
        .sum();
    let mut zeros = 0u64;
    let mut out = StoredFiles::default();
    // beside `out.files`: the ranges each copy's pieces covered
    let mut covered: Vec<Vec<(usize, usize)>> = Vec::new();
    // the latest copy of each name, so a log of very many files is read
    // in one pass, not one search a piece
    let mut latest: HashMap<String, usize> = HashMap::new();
    for record in log.records_of(&["FILE"]) {
        let Some((name, offset, bytes)) = piece(&record, limit) else {
            out.rejected += 1;
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        let end = offset + bytes.len();
        let current = latest
            .get(&name)
            .copied()
            .filter(|&index| offset != 0 || out.files[index].data == bytes);
        let had = current.map_or(0, |index| out.files[index].data.len());
        let gap = offset.saturating_sub(had) as u64;
        if zeros + gap > carried {
            out.rejected += 1;
            continue;
        }
        zeros += gap;
        let index = current.unwrap_or_else(|| {
            latest.insert(name.clone(), out.files.len());
            out.files.push(StoredFile {
                name,
                data: Vec::new(),
                missing: 0,
            });
            covered.push(Vec::new());
            out.files.len() - 1
        });
        let data = &mut out.files[index].data;
        if end > data.len() {
            data.resize(end, 0);
        }
        data[offset..end].copy_from_slice(&bytes);
        covered[index].push((offset, end));
    }
    for (file, ranges) in out.files.iter_mut().zip(covered) {
        file.missing = uncovered(ranges);
    }
    out
}

/// One `FILE` record as a piece of a file: its name, its offset and the
/// bytes that belong to the file. None for a record without the fields of
/// one, and for one whose bytes would end past `limit`, the size of the
/// log, so the offset and the end fit a `usize`.
fn piece(record: &Record<'_>, limit: u64) -> Option<(String, usize, Vec<u8>)> {
    let name = record.value("FileName")?;
    let offset = record.value("Offset")?.as_f64()?;
    let length = record.value("Length")?.as_f64()?;
    let data = record.value("Data")?;
    let data = data.as_bytes()?;
    if offset < 0.0 || length < 0.0 {
        return None;
    }
    let length = (length as usize).min(data.len());
    let offset = offset as u64;
    let end = offset.checked_add(length as u64)?;
    if end > limit {
        return None;
    }
    Some((
        name.as_str()?.to_owned(),
        offset as usize,
        data[..length].to_vec(),
    ))
}

/// How many bytes from 0 to the furthest end of `ranges` none of them
/// covers. The ranges may overlap and come in any order.
fn uncovered(mut ranges: Vec<(usize, usize)>) -> u64 {
    ranges.sort_unstable();
    let (mut reached, mut missing) = (0, 0);
    for (start, end) in ranges {
        missing += start.saturating_sub(reached) as u64;
        reached = reached.max(end);
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::Value;
    use crate::write::LogWriter;

    fn writer() -> LogWriter {
        let mut w = LogWriter::new();
        w.define(1, "FILE", "NIBZ", &["FileName", "Offset", "Length", "Data"])
            .unwrap();
        w
    }

    fn piece(w: &mut LogWriter, name: &str, offset: u64, bytes: &[u8]) {
        w.record(
            "FILE",
            &[
                Value::Str(name.into()),
                Value::U64(offset),
                Value::U64(bytes.len() as u64),
                Value::Bytes(bytes.to_vec()),
            ],
        )
        .unwrap();
    }

    /// Every piece of `contents`, 64 bytes a record, as ArduPilot logs it.
    fn whole(w: &mut LogWriter, name: &str, contents: &[u8]) {
        for (i, chunk) in contents.chunks(64).enumerate() {
            piece(w, name, i as u64 * 64, chunk);
        }
    }

    fn file(name: &str, data: &[u8], missing: u64) -> StoredFile {
        StoredFile {
            name: name.into(),
            data: data.to_vec(),
            missing,
        }
    }

    /// Bytes that text decoding would change: zeros and high bytes.
    fn binary(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 37 + 200) as u8).collect()
    }

    #[test]
    fn files_come_back_whole_and_in_order_though_their_pieces_alternate() {
        let blob = binary(150);
        let text = b"UARTV1\nSERIAL0 TX=0 RX=0\n";
        let mut w = writer();
        // two lists are logged in turns, a piece of each
        piece(&mut w, "@SYS/blob.bin", 0, &blob[..64]);
        piece(&mut w, "@SYS/uarts.txt", 0, text);
        piece(&mut w, "@SYS/blob.bin", 64, &blob[64..128]);
        piece(&mut w, "@SYS/blob.bin", 128, &blob[128..]);
        let found = stored(&Log::from_bytes(w.bytes()));
        assert_eq!(
            found.files,
            [
                file("@SYS/blob.bin", &blob, 0),
                file("@SYS/uarts.txt", text, 0)
            ]
        );
        assert_eq!(found.rejected, 0);
        // a file of exactly 64 bytes a record ends on a full record
        let mut w = writer();
        whole(&mut w, "even.bin", &binary(128));
        let found = stored(&Log::from_bytes(w.bytes()));
        assert_eq!(found.files, [file("even.bin", &binary(128), 0)]);
    }

    #[test]
    fn a_piece_at_offset_zero_starts_a_new_copy() {
        let mut w = writer();
        whole(&mut w, "uarts.txt", &[b'a'; 70]);
        whole(&mut w, "other.txt", b"x");
        whole(&mut w, "uarts.txt", &[b'b'; 10]);
        let found = stored(&Log::from_bytes(w.bytes()));
        assert_eq!(
            found.files,
            [
                file("uarts.txt", &[b'a'; 70], 0),
                file("other.txt", b"x", 0),
                file("uarts.txt", &[b'b'; 10], 0),
            ]
        );
    }

    #[test]
    fn a_lost_record_leaves_zeros_and_is_counted() {
        let contents = binary(200);
        let mut w = writer();
        piece(&mut w, "gap.bin", 0, &contents[..64]);
        // 64..128 lost
        piece(&mut w, "gap.bin", 128, &contents[128..192]);
        piece(&mut w, "gap.bin", 192, &contents[192..]);
        // the first piece lost
        piece(&mut w, "tail.bin", 64, b"tail");
        let found = stored(&Log::from_bytes(w.bytes()));
        let mut expected = contents.clone();
        expected[64..128].fill(0);
        let mut tail = vec![0u8; 64];
        tail.extend_from_slice(b"tail");
        assert_eq!(
            found.files,
            [file("gap.bin", &expected, 64), file("tail.bin", &tail, 64)]
        );
    }

    #[test]
    fn pieces_out_of_order_fill_their_gaps() {
        let contents = binary(136);
        let mut w = writer();
        piece(&mut w, "o.bin", 0, &contents[..64]);
        piece(&mut w, "o.bin", 128, &contents[128..]);
        piece(&mut w, "o.bin", 64, &contents[64..128]);
        // one that overlaps what is there, and a gap that stays
        piece(&mut w, "p.bin", 0, b"abcdef");
        piece(&mut w, "p.bin", 4, b"EFGH");
        piece(&mut w, "p.bin", 10, b"z");
        let found = stored(&Log::from_bytes(w.bytes()));
        assert_eq!(
            found.files,
            [
                file("o.bin", &contents, 0),
                file("p.bin", b"abcdEFGH\0\0z", 2)
            ]
        );
    }

    #[test]
    fn a_first_piece_logged_twice_is_one_copy() {
        let contents = binary(74);
        let mut w = writer();
        piece(&mut w, "r.bin", 0, &contents[..64]);
        piece(&mut w, "r.bin", 0, &contents[..64]);
        piece(&mut w, "r.bin", 64, &contents[64..]);
        // not the same bytes: a copy of its own
        piece(&mut w, "r.bin", 0, &[9; 64]);
        let found = stored(&Log::from_bytes(w.bytes()));
        assert_eq!(
            found.files,
            [file("r.bin", &contents, 0), file("r.bin", &[9; 64], 0)]
        );
    }

    #[test]
    fn gaps_are_held_to_what_the_pieces_carry() {
        // every record a file of its own, its one byte near the log's end:
        // followed, each would be a file of the log's size in zeros
        let records = 200;
        let size = writer().bytes().len() + records * 88;
        let mut w = writer();
        for i in 0..records {
            piece(&mut w, &format!("f{i}"), size as u64 - 100, b"x");
        }
        let log = Log::from_bytes(w.bytes());
        assert_eq!(log.data().len(), size);
        let found = stored(&log);
        assert_eq!((found.files.len(), found.rejected), (0, records));

        // the bound is shared: four pieces carry 256 bytes
        let gaps = |last: u64| {
            let mut w = writer();
            piece(&mut w, "a", 0, &[1; 64]);
            piece(&mut w, "a", 128, &[2; 64]);
            piece(&mut w, "b", 0, &[3; 64]);
            piece(&mut w, "b", last, &[4; 64]);
            let found = stored(&Log::from_bytes(w.bytes()));
            let files: Vec<(usize, u64)> = found
                .files
                .iter()
                .map(|f| (f.data.len(), f.missing))
                .collect();
            (files, found.rejected)
        };
        // gaps of 64 and 192: as much as the pieces carry
        assert_eq!(gaps(256), (vec![(192, 64), (320, 192)], 0));
        // one byte more is taken for damage
        assert_eq!(gaps(257), (vec![(192, 64), (64, 0)], 1));
    }

    #[test]
    fn a_damaged_offset_is_left_out_wherever_it_is() {
        // 11 records carry 704 bytes in a log of 1146. The damaged offset
        // is inside the log, and further past the end of its file than
        // all the pieces carry, so no lost records explain it.
        let contents = binary(320);
        for damaged_at in [0, 1, 2] {
            let mut w = writer();
            let mut at = 0;
            for name in ["one.txt", "two.txt"] {
                if at == damaged_at {
                    piece(&mut w, "one.txt", 1050, &[9; 64]);
                }
                whole(&mut w, name, &contents);
                at += 1;
            }
            if at == damaged_at {
                piece(&mut w, "one.txt", 1050, &[9; 64]);
            }
            let log = Log::from_bytes(w.bytes());
            assert_eq!(log.data().len(), 1146);
            let found = stored(&log);
            assert_eq!(
                found.files,
                [file("one.txt", &contents, 0), file("two.txt", &contents, 0)],
                "damaged record at {damaged_at}"
            );
            assert_eq!(found.rejected, 1, "damaged record at {damaged_at}");
        }
    }

    /// Each piece finds its file through a map, not a search of the files
    /// before it. This checks the result at a size where the search was
    /// slow; it does not time it.
    #[test]
    fn very_many_files_come_back_right() {
        let mut w = writer();
        for i in 0..50_000 {
            piece(&mut w, &format!("f{i}"), 0, b"x");
        }
        let found = stored(&Log::from_bytes(w.bytes()));
        assert_eq!(found.files.len(), 50_000);
        assert_eq!(found.files[49_999], file("f49999", b"x", 0));
    }

    #[test]
    fn damaged_records_are_left_out_and_counted() {
        let mut w = writer();
        piece(&mut w, "ok.txt", 0, b"ok");
        // an offset no file stored in this log can reach
        piece(&mut w, "ok.txt", 4_000_000_000, b"far");
        // a length past the 64 bytes of data takes what there is
        w.record(
            "FILE",
            &[
                Value::Str("long.bin".into()),
                Value::U64(0),
                Value::U64(200),
                Value::Bytes(vec![7; 64]),
            ],
        )
        .unwrap();
        // no bytes: nothing to place, and no empty file
        piece(&mut w, "none.txt", 0, b"");
        let found = stored(&Log::from_bytes(w.bytes()));
        assert_eq!(
            found.files,
            [file("ok.txt", b"ok", 0), file("long.bin", &[7; 64], 0)]
        );
        assert_eq!(found.rejected, 1);

        // a FILE type without the fields of one
        let mut w = LogWriter::new();
        w.define(1, "FILE", "NZ", &["FileName", "Data"]).unwrap();
        w.record(
            "FILE",
            &[Value::Str("x".into()), Value::Bytes(b"abc".to_vec())],
        )
        .unwrap();
        let found = stored(&Log::from_bytes(w.bytes()));
        assert_eq!((found.files.len(), found.rejected), (0, 1));

        // a FILE type whose offset is a float, past any integer
        let mut w = LogWriter::new();
        w.define(1, "FILE", "NdBZ", &["FileName", "Offset", "Length", "Data"])
            .unwrap();
        for offset in [1e300, f64::NAN, -1.0] {
            w.record(
                "FILE",
                &[
                    Value::Str("x".into()),
                    Value::F64(offset),
                    Value::U64(3),
                    Value::Bytes(b"abc".to_vec()),
                ],
            )
            .unwrap();
        }
        let found = stored(&Log::from_bytes(w.bytes()));
        // not a number reads as offset 0, as a cast does
        assert_eq!(found.files, [file("x", b"abc", 0)]);
        assert_eq!(found.rejected, 2);

        // and a log without the type
        assert_eq!(stored(&Log::from_bytes(&[])), StoredFiles::default());
    }
}
