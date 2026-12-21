//! General-purpose typed record access - the DFReader-style layer for
//! external consumers (Python bindings, exporters). Lives BESIDE `columns`
//! and `render`, not inside them: string fields here are plain trimmed text
//! (no Z escaping), M is the raw mode number, and scaled fields use the same
//! format-char scaling as `columns` (c/C/e/E per cent, L degrees). Records are
//! indexed complete, so zero-filled bytes only appear when a type was
//! redefined with a longer layout.
//!
//! One string field is not text: the `Z` field of a `FILE` record carries a
//! piece of a file the autopilot stored in the log, which may be binary. It
//! decodes as [`Value::Bytes`], untouched, as pymavlink's `DFReader` does.

use crate::columns::half_to_f32;
use crate::{FmtDef, Log};

fn field_size(code: u8) -> usize {
    crate::field_size(code).unwrap_or(0)
}

/// one decoded field value
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// signed integer formats: `b`, `h`, `i`, `q`
    I64(i64),
    /// unsigned integer formats: `B`, `M`, `H`, `I`, `Q`
    U64(u64),
    /// float formats `f`, `d`, `g`, and the scaled fixed-point `c`, `C`,
    /// `e`, `E`, `L`
    F64(f64),
    /// string formats `n`, `N`, `Z` (but see `Bytes`): non-ASCII bytes as
    /// '?', NULs trimmed
    Str(String),
    /// the `Z` field of a `FILE` record: all 64 bytes as logged. The
    /// record's `Length` field says how many of them belong to the file.
    Bytes(Vec<u8>),
    /// `a` format: `int16[32]` sample block
    Shorts(Vec<i16>),
}

impl Value {
    /// numeric view; integers convert like an `as f64` cast
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::I64(v) => Some(*v as f64),
            Value::U64(v) => Some(*v as f64),
            Value::F64(v) => Some(*v),
            _ => None,
        }
    }

    /// string view; None for a value that is not a string
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// byte view; None for a value that is not [`Value::Bytes`]
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Bytes(b) => Some(b),
            _ => None,
        }
    }
}

/// Whether a field holds file contents, not text: the `Z` field of a
/// `FILE` record. Text decoding would replace its non-ASCII bytes and trim
/// zeros that are part of the file.
pub(crate) fn is_file_data(type_name: &str, code: u8) -> bool {
    code == b'Z' && type_name == "FILE"
}

fn zero_padded64(payload: &[u8], at: usize) -> [u8; 64] {
    let mut buf = [0u8; 64];
    if at < payload.len() {
        let take = (payload.len() - at).min(64);
        buf[..take].copy_from_slice(&payload[at..at + take]);
    }
    buf
}

fn ascii_lossy_trim(bytes: &[u8]) -> String {
    let mapped: String = bytes
        .iter()
        .map(|&b| if b > 0x7F { '?' } else { b as char })
        .collect();
    mapped.trim_matches('\0').to_string()
}

/// None for format chars with no known decoding
fn decode_value(type_name: &str, code: u8, payload: &[u8], at: usize) -> Option<Value> {
    let b = zero_padded64(payload, at);
    if is_file_data(type_name, code) {
        return Some(Value::Bytes(b.to_vec()));
    }
    Some(match code {
        b'b' => Value::I64(i64::from(b[0] as i8)),
        b'B' | b'M' => Value::U64(u64::from(b[0])),
        b'h' => Value::I64(i64::from(i16::from_le_bytes([b[0], b[1]]))),
        b'H' => Value::U64(u64::from(u16::from_le_bytes([b[0], b[1]]))),
        b'i' => Value::I64(i64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))),
        b'I' => Value::U64(u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))),
        b'q' => Value::I64(i64::from_le_bytes(b[..8].try_into().unwrap())),
        b'Q' => Value::U64(u64::from_le_bytes(b[..8].try_into().unwrap())),
        b'f' => Value::F64(f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))),
        b'd' => Value::F64(f64::from_le_bytes(b[..8].try_into().unwrap())),
        b'g' => Value::F64(f64::from(half_to_f32(u16::from_le_bytes([b[0], b[1]])))),
        b'c' => Value::F64(f64::from(i16::from_le_bytes([b[0], b[1]])) / 100.0),
        b'C' => Value::F64(f64::from(u16::from_le_bytes([b[0], b[1]])) / 100.0),
        b'e' => Value::F64(f64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])) / 100.0),
        b'E' => Value::F64(f64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])) / 100.0),
        b'L' => Value::F64(f64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])) / 10_000_000.0),
        b'n' => Value::Str(ascii_lossy_trim(&b[..4])),
        b'N' => Value::Str(ascii_lossy_trim(&b[..16])),
        b'Z' => Value::Str(ascii_lossy_trim(&b[..64])),
        b'a' => Value::Shorts(
            b.as_chunks::<2>()
                .0
                .iter()
                .map(|p| i16::from_le_bytes(*p))
                .collect(),
        ),
        _ => return None,
    })
}

/// one record, decoded lazily field by field
#[derive(Debug)]
pub struct Record<'a> {
    /// the record's index in the log
    pub lineno: u64,
    /// the definition the record decodes under
    pub fmt: &'a FmtDef,
    payload: &'a [u8],
}

impl Record<'_> {
    /// the record's message name
    pub fn type_name(&self) -> &str {
        &self.fmt.name
    }

    /// decoded value of the named field (first matching label); None for
    /// unknown labels and undecodable format chars
    pub fn value(&self, field: &str) -> Option<Value> {
        let codes = self.fmt.format.as_bytes();
        let pos = self.fmt.labels.iter().position(|l| l == field)?;
        if pos >= codes.len() {
            return None;
        }
        let at: usize = codes[..pos].iter().map(|&c| field_size(c)).sum();
        decode_value(&self.fmt.name, codes[pos], self.payload, at)
    }

    /// (label, value) pairs for every decodable field, in format order
    pub fn values(&self) -> Vec<(&str, Value)> {
        let codes = self.fmt.format.as_bytes();
        let mut out = Vec::with_capacity(codes.len());
        let mut at = 0usize;
        for (pos, &code) in codes.iter().enumerate() {
            if let (Some(label), Some(value)) = (
                self.fmt.labels.get(pos),
                decode_value(&self.fmt.name, code, self.payload, at),
            ) {
                out.push((label.as_str(), value));
            }
            at += field_size(code);
        }
        out
    }
}

/// records in log order; `type_filter` limits to those type ids
#[derive(Debug)]
pub struct RecordIter<'a> {
    log: &'a Log,
    pos: usize,
    type_filter: Option<[bool; 256]>,
}

impl<'a> Iterator for RecordIter<'a> {
    type Item = Record<'a>;

    fn next(&mut self) -> Option<Record<'a>> {
        while self.pos < self.log.index.types.len() {
            let i = self.pos;
            self.pos += 1;
            if let Some(filter) = &self.type_filter
                && !filter[self.log.index.types[i] as usize]
            {
                continue;
            }
            if let Some(record) = self.log.record_at(i) {
                return Some(record);
            }
            // record of a type with no FMT: not decodable
        }
        None
    }
}

impl Log {
    /// the decodable record at position `i` of the scan index; None when
    /// out of range or the record's type has no FMT
    pub fn record_at(&self, i: usize) -> Option<Record<'_>> {
        let t = *self.index.types.get(i)?;
        let fmt = self.fmts.get(&t)?;
        let data = self.data();
        let start = self.index.offsets[i] as usize + 3;
        let size = fmt.length.saturating_sub(3);
        let end = (start + size).min(data.len());
        let payload = if start < data.len() {
            &data[start..end]
        } else {
            &[]
        };
        Some(Record {
            lineno: i as u64,
            fmt,
            payload,
        })
    }

    /// every decodable record in log order
    pub fn records(&self) -> RecordIter<'_> {
        RecordIter {
            log: self,
            pos: 0,
            type_filter: None,
        }
    }

    /// records of the named types, in log order; unknown names are ignored
    pub fn records_of(&self, types: &[&str]) -> RecordIter<'_> {
        let mut filter = [false; 256];
        for name in types {
            if let Some(&id) = self.name_to_id.get(*name) {
                filter[id as usize] = true;
            }
        }
        RecordIter {
            log: self,
            pos: 0,
            type_filter: Some(filter),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn corpus(name: &str) -> Log {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata")
            .join(name);
        Log::open(&path).expect("corpus log")
    }

    /// record values must agree with the columnar decoders row for row
    #[test]
    fn records_agree_with_columns() {
        let log = corpus("copter.bin");
        let cols = crate::columns::get_columns(&log, "ATT", &["TimeUS", "Roll", "Pitch"]).unwrap();

        let mut row = 0usize;
        for record in log.records_of(&["ATT"]) {
            assert_eq!(record.lineno, cols.linenos[row]);
            let rows = cols.rows as usize;
            assert_eq!(
                record.value("TimeUS").unwrap().as_f64().unwrap(),
                cols.values[row]
            );
            assert_eq!(
                record.value("Roll").unwrap().as_f64().unwrap(),
                cols.values[rows + row]
            );
            assert_eq!(
                record.value("Pitch").unwrap().as_f64().unwrap(),
                cols.values[2 * rows + row]
            );
            row += 1;
        }

        assert_eq!(row as u64, cols.rows);
    }

    #[test]
    fn string_fields_decode_as_text() {
        let log = corpus("copter.bin");
        let first_msg = log.records_of(&["MSG"]).next().expect("MSG record");
        let text = first_msg.value("Message").unwrap();
        let text = text.as_str().unwrap();
        assert!(
            text.starts_with("ArduCopter"),
            "unexpected MSG text: {text}"
        );

        // PARM names are 'N' strings
        let first_parm = log.records_of(&["PARM"]).next().expect("PARM record");
        let name = first_parm.value("Name").unwrap();
        assert!(
            matches!(name.as_str(), Some(s) if !s.is_empty()),
            "{name:?}"
        );
    }

    /// A `FILE` record's data comes back as the bytes logged: binary
    /// content unchanged and zeros kept, where text decoding would write
    /// '?' for the high bytes and trim the zeros.
    #[test]
    fn file_data_decodes_as_bytes() {
        let mut data = vec![0u8; 64];
        data[..6].copy_from_slice(&[0x00, 0xFF, 0x80, b'a', 0x00, 0x7F]);
        let mut w = crate::write::LogWriter::new();
        w.define(1, "FILE", "NIBZ", &["FileName", "Offset", "Length", "Data"])
            .unwrap();
        w.define(2, "NOTE", "Z", &["Data"]).unwrap();
        w.record(
            "FILE",
            &[
                Value::Str("blob.bin".into()),
                Value::U64(0),
                Value::U64(6),
                Value::Bytes(data.clone()),
            ],
        )
        .unwrap();
        w.record("NOTE", &[Value::Str("plain text".into())])
            .unwrap();
        let log = Log::from_bytes(w.bytes());

        let file = log.records_of(&["FILE"]).next().expect("FILE record");
        let value = file.value("Data").unwrap();
        assert_eq!(value.as_bytes(), Some(data.as_slice()));
        assert_eq!(value.as_str(), None);
        assert_eq!(file.values()[3], ("Data", Value::Bytes(data)));
        // the record's other strings are still text
        assert_eq!(file.value("FileName").unwrap().as_str(), Some("blob.bin"));

        // a Z field of any other type is text, as before
        let note = log.records_of(&["NOTE"]).next().expect("NOTE record");
        assert_eq!(note.value("Data").unwrap().as_str(), Some("plain text"));
    }

    #[test]
    fn full_iteration_covers_all_known_records() {
        let log = corpus("copter.bin");
        let known: usize = log
            .index
            .types
            .iter()
            .filter(|t| log.fmts.contains_key(t))
            .count();
        assert_eq!(log.records().count(), known);

        // every record decodes every field without panicking
        for record in log.records() {
            let _ = record.values();
        }
    }

    /// random access must see exactly what iteration sees
    #[test]
    fn record_at_matches_iteration() {
        let log = corpus("copter.bin");
        for record in log.records_of(&["ATT"]).take(50) {
            let direct = log.record_at(record.lineno as usize).expect("record_at");
            assert_eq!(direct.type_name(), record.type_name());
            assert_eq!(direct.values(), record.values());
        }
        assert!(log.record_at(usize::MAX).is_none());
    }
}
