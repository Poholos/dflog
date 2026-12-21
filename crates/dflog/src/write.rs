//! Writing dataflash logs, for synthetic fixtures, tests and tools that
//! produce logs. A [`LogWriter`] emits the bytes the scanner reads: a `FMT`
//! record for each definition, then data records encoded field by field
//! from the format characters. What it writes, the readers in this crate
//! decode back: exactly for values a field can represent, otherwise
//! rounded as the format stores them (`f` to single and `g` to half
//! precision, the scaled fields to steps of 1/100 or 1e-7).

use std::collections::HashMap;
use std::fmt;

use crate::access::{Value, is_file_data};
use crate::{FMT_PAYLOAD_LEN, FMT_TYPE, FmtDef, HEAD_BYTE1, HEAD_BYTE2, field_size};

/// Why a definition or a record could not be written.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteError {
    /// the definition does not fit the `FMT` layout or the format's rules
    BadDefinition(String),
    /// no definition of that name has been written
    UnknownType(String),
    /// the record has a different number of values than the format has fields
    FieldCount {
        /// the message name
        type_name: String,
        /// fields the format defines
        expected: usize,
        /// values the record gave
        given: usize,
    },
    /// the value does not fit the field's format character
    BadValue {
        /// the message name
        type_name: String,
        /// the field the value was for
        field: String,
        /// the field's format character
        code: char,
    },
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::BadDefinition(why) => write!(f, "bad definition: {why}"),
            WriteError::UnknownType(name) => write!(f, "unknown message type: {name}"),
            WriteError::FieldCount {
                type_name,
                expected,
                given,
            } => write!(f, "{type_name} has {expected} fields, {given} values given"),
            WriteError::BadValue {
                type_name,
                field,
                code,
            } => write!(f, "value does not fit {type_name}.{field} ({code})"),
        }
    }
}

impl std::error::Error for WriteError {}

/// Builds a log in memory.
#[derive(Debug)]
pub struct LogWriter {
    bytes: Vec<u8>,
    defs: HashMap<String, FmtDef>,
}

impl Default for LogWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl LogWriter {
    /// A writer whose first record is the `FMT` record describing `FMT`
    /// itself, as ArduPilot writes it.
    pub fn new() -> LogWriter {
        let mut writer = LogWriter {
            bytes: Vec::new(),
            defs: HashMap::new(),
        };
        writer.write_fmt(&FmtDef::fmt_message());
        writer
    }

    /// Write a `FMT` record defining a message type, and remember it for
    /// the records that follow. Redefining a name or id is allowed, as the
    /// format allows it; the new definition applies from here on. An id
    /// redefined under another name no longer answers to the old name, as
    /// in the scan, so no record can be written with a stale layout.
    ///
    /// # Errors
    ///
    /// [`WriteError::BadDefinition`] when the id is `FMT`'s own, the name or
    /// labels are not visible ASCII that fits the `FMT` layout, the format
    /// is empty or longer than 16 characters, the labels do not pair up with
    /// the format characters, a format character is unknown, or the record
    /// would exceed the one-byte length.
    pub fn define(
        &mut self,
        id: u8,
        name: &str,
        format: &str,
        labels: &[&str],
    ) -> Result<(), WriteError> {
        let bad = |why: String| Err(WriteError::BadDefinition(why));
        if id == FMT_TYPE {
            return bad(format!("type {FMT_TYPE} is FMT itself"));
        }
        // visible ASCII only: the reader trims spaces around labels and
        // splits them on commas
        let clean = |s: &str| s.bytes().all(|b| b.is_ascii_graphic() && b != b',');
        if name.is_empty() || name.len() > 4 || !clean(name) {
            return bad(format!("name {name:?} is not 1 to 4 visible ASCII bytes"));
        }
        if format.is_empty() || format.len() > 16 {
            return bad(format!("format {format:?} is not 1 to 16 characters"));
        }
        if labels.len() != format.len() {
            return bad(format!(
                "{} labels for {} format characters",
                labels.len(),
                format.len()
            ));
        }
        let joined = labels.join(",");
        if joined.len() > 64 || labels.iter().any(|l| l.is_empty() || !clean(l)) {
            return bad(format!(
                "labels {joined:?} are not comma-free visible ASCII within 64 bytes"
            ));
        }
        let mut fields_len = 0usize;
        for code in format.bytes() {
            match field_size(code) {
                Some(size) => fields_len += size,
                None => return bad(format!("unknown format character {:?}", code as char)),
            }
        }
        if 3 + fields_len > 255 {
            return bad(format!(
                "record length {} does not fit the one-byte Length",
                3 + fields_len
            ));
        }
        let def = FmtDef {
            id,
            length: 3 + fields_len,
            name: name.to_string(),
            format: format.to_string(),
            labels: labels
                .iter()
                .map(std::string::ToString::to_string)
                .collect(),
        };
        self.write_fmt(&def);
        self.defs
            .retain(|other, d| *other == def.name || d.id != def.id);
        self.defs.insert(def.name.clone(), def);
        Ok(())
    }

    /// Write one record of the named type; one value per field, in format
    /// order. Integer fields take `I64` or `U64` values within their range,
    /// or an `F64` holding a whole number; float and scaled fields take
    /// `F64`; strings take `Str` that fit; `a` takes exactly 32 `Shorts`.
    /// The `Z` field of a `FILE` record holds file contents: it takes up
    /// to 64 `Bytes`, zero-filled to 64, or a `Str`, and reads back as
    /// `Bytes` either way.
    ///
    /// # Errors
    ///
    /// [`WriteError::UnknownType`] for a name not defined, or defined and
    /// since dropped by a redefinition of its id; [`WriteError::FieldCount`]
    /// for the wrong number of values; [`WriteError::BadValue`] for a value
    /// its field cannot hold.
    pub fn record(&mut self, name: &str, values: &[Value]) -> Result<(), WriteError> {
        let def = self
            .defs
            .get(name)
            .ok_or_else(|| WriteError::UnknownType(name.to_string()))?;
        if values.len() != def.format.len() {
            return Err(WriteError::FieldCount {
                type_name: name.to_string(),
                expected: def.format.len(),
                given: values.len(),
            });
        }
        let mut payload = Vec::with_capacity(def.payload_len());
        for ((code, label), value) in def.format.bytes().zip(&def.labels).zip(values) {
            let encoded = match value {
                Value::Bytes(data) if is_file_data(name, code) => push_bytes(data, &mut payload),
                _ => encode(code, value, &mut payload),
            };
            encoded.ok_or_else(|| WriteError::BadValue {
                type_name: name.to_string(),
                field: label.clone(),
                code: code as char,
            })?;
        }
        self.bytes
            .extend_from_slice(&[HEAD_BYTE1, HEAD_BYTE2, def.id]);
        self.bytes.extend_from_slice(&payload);
        Ok(())
    }

    /// Append bytes as they are, for the malformed cases no valid record can
    /// express.
    pub fn raw(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// The definition in effect for a name.
    pub fn definition(&self, name: &str) -> Option<&FmtDef> {
        self.defs.get(name)
    }

    /// The log written so far.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The log written, ending the writer.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    fn write_fmt(&mut self, def: &FmtDef) {
        let mut payload = [0u8; FMT_PAYLOAD_LEN];
        payload[0] = def.id;
        payload[1] = def.length as u8;
        payload[2..2 + def.name.len()].copy_from_slice(def.name.as_bytes());
        payload[6..6 + def.format.len()].copy_from_slice(def.format.as_bytes());
        let labels = def.labels.join(",");
        payload[22..22 + labels.len()].copy_from_slice(labels.as_bytes());
        self.bytes
            .extend_from_slice(&[HEAD_BYTE1, HEAD_BYTE2, FMT_TYPE]);
        self.bytes.extend_from_slice(&payload);
    }
}

/// the integer a value holds, when it holds one exactly; a whole float too
/// large for i128 saturates, which then fits no field
fn integer(value: &Value) -> Option<i128> {
    match value {
        Value::I64(v) => Some(i128::from(*v)),
        Value::U64(v) => Some(i128::from(*v)),
        // infinities and NaN have a NaN fraction, so they never match
        Value::F64(v) if v.fract() == 0.0 => Some(*v as i128),
        _ => None,
    }
}

fn float(value: &Value) -> Option<f64> {
    match value {
        Value::F64(v) => Some(*v),
        Value::I64(v) => Some(*v as f64),
        Value::U64(v) => Some(*v as f64),
        _ => None,
    }
}

/// a scaled field: the value times `scale`, rounded to the nearest integer
fn scaled(value: &Value, scale: f64) -> Option<i128> {
    let v = float(value)? * scale;
    v.is_finite().then(|| v.round() as i128)
}

fn push_int<T: TryFrom<i128>>(
    n: i128,
    out: &mut Vec<u8>,
    bytes: impl Fn(T) -> Vec<u8>,
) -> Option<()> {
    let v = T::try_from(n).ok()?;
    out.extend_from_slice(&bytes(v));
    Some(())
}

fn push_str(text: &str, len: usize, out: &mut Vec<u8>) -> Option<()> {
    if text.len() > len || !text.is_ascii() || text.bytes().any(|b| b == 0) {
        return None;
    }
    out.extend_from_slice(text.as_bytes());
    out.extend(std::iter::repeat_n(0u8, len - text.len()));
    Some(())
}

/// file contents for the `Z` field of a `FILE` record, zero-filled to 64
fn push_bytes(data: &[u8], out: &mut Vec<u8>) -> Option<()> {
    if data.len() > 64 {
        return None;
    }
    out.extend_from_slice(data);
    out.extend(std::iter::repeat_n(0u8, 64 - data.len()));
    Some(())
}

/// Append the field's bytes; None when the value does not fit the code.
fn encode(code: u8, value: &Value, out: &mut Vec<u8>) -> Option<()> {
    match code {
        b'b' => push_int(integer(value)?, out, |v: i8| v.to_le_bytes().to_vec()),
        b'B' | b'M' => push_int(integer(value)?, out, |v: u8| v.to_le_bytes().to_vec()),
        b'h' => push_int(integer(value)?, out, |v: i16| v.to_le_bytes().to_vec()),
        b'H' => push_int(integer(value)?, out, |v: u16| v.to_le_bytes().to_vec()),
        b'i' => push_int(integer(value)?, out, |v: i32| v.to_le_bytes().to_vec()),
        b'I' => push_int(integer(value)?, out, |v: u32| v.to_le_bytes().to_vec()),
        b'q' => push_int(integer(value)?, out, |v: i64| v.to_le_bytes().to_vec()),
        b'Q' => push_int(integer(value)?, out, |v: u64| v.to_le_bytes().to_vec()),
        b'c' => push_int(scaled(value, 100.0)?, out, |v: i16| {
            v.to_le_bytes().to_vec()
        }),
        b'C' => push_int(scaled(value, 100.0)?, out, |v: u16| {
            v.to_le_bytes().to_vec()
        }),
        b'e' => push_int(scaled(value, 100.0)?, out, |v: i32| {
            v.to_le_bytes().to_vec()
        }),
        b'E' => push_int(scaled(value, 100.0)?, out, |v: u32| {
            v.to_le_bytes().to_vec()
        }),
        b'L' => push_int(scaled(value, 1e7)?, out, |v: i32| v.to_le_bytes().to_vec()),
        b'f' => {
            out.extend_from_slice(&(float(value)? as f32).to_le_bytes());
            Some(())
        }
        b'd' => {
            out.extend_from_slice(&float(value)?.to_le_bytes());
            Some(())
        }
        b'g' => {
            out.extend_from_slice(&f32_to_half(float(value)? as f32).to_le_bytes());
            Some(())
        }
        b'n' => push_str(value.as_str()?, 4, out),
        b'N' => push_str(value.as_str()?, 16, out),
        b'Z' => push_str(value.as_str()?, 64, out),
        b'a' => match value {
            Value::Shorts(samples) if samples.len() == 32 => {
                for s in samples {
                    out.extend_from_slice(&s.to_le_bytes());
                }
                Some(())
            }
            _ => None,
        },
        _ => None,
    }
}

/// IEEE half precision, round to nearest even; out-of-range values become
/// infinities and NaN stays NaN.
pub(crate) fn f32_to_half(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x7F_FFFF;

    if exp == 0xFF {
        // infinity or NaN; keep a NaN payload bit so NaN stays NaN
        let payload = if mant == 0 { 0 } else { 0x0200 };
        return sign | 0x7C00 | payload;
    }

    let half_exp = exp - 127 + 15;
    if half_exp >= 0x1F {
        return sign | 0x7C00;
    }
    if half_exp <= 0 {
        // subnormal or zero in half precision
        if half_exp < -10 {
            return sign;
        }
        let full = mant | 0x80_0000;
        let shift = (14 - half_exp) as u32;
        let rounded = round_shift(full, shift);
        return sign | rounded as u16;
    }
    let rounded = round_shift(((half_exp as u32) << 23) | mant, 13);
    sign | rounded as u16
}

/// `value >> shift`, rounded to nearest with ties to even
fn round_shift(value: u32, shift: u32) -> u32 {
    let truncated = value >> shift;
    let remainder = value & ((1 << shift) - 1);
    let half = 1 << (shift - 1);
    if remainder > half || (remainder == half && truncated & 1 == 1) {
        truncated + 1
    } else {
        truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::columns::half_to_f32;
    use crate::{Log, scan};

    #[test]
    fn a_new_writer_holds_only_the_fmt_of_fmt() {
        let bytes = LogWriter::new().into_bytes();
        let scan = scan(&bytes);
        assert_eq!(scan.index.types, vec![FMT_TYPE]);
        assert_eq!(scan.stats.rejected_fmts, 0);
        assert_eq!(scan.fmts.len(), 1);
    }

    #[test]
    fn every_format_character_round_trips() {
        let mut w = LogWriter::new();
        w.define(
            1,
            "INTS",
            "bBhHiIqQM",
            &["b", "B", "h", "H", "i", "I", "q", "Q", "M"],
        )
        .unwrap();
        w.define(
            2,
            "REAL",
            "fdgcCeELnNZa",
            &["f", "d", "g", "c", "C", "e", "E", "L", "n", "N", "Z", "a"],
        )
        .unwrap();
        let ints = vec![
            Value::I64(-5),
            Value::U64(200),
            Value::I64(-30000),
            Value::U64(65000),
            Value::I64(-2_000_000_000),
            Value::U64(4_000_000_000),
            Value::I64(-9_000_000_000_000_000_000),
            Value::U64(18_000_000_000_000_000_000),
            Value::U64(3),
        ];
        let reals = vec![
            Value::F64(1.5),
            Value::F64(0.1),
            Value::F64(-2.0),
            Value::F64(-12.34),
            Value::F64(655.35),
            Value::F64(-21_474_836.48),
            Value::F64(42_949_672.95),
            Value::F64(47.3566),
            Value::Str("ab".into()),
            Value::Str("sixteen chars!!!".into()),
            Value::Str("a message".into()),
            Value::Shorts((-16..16).collect()),
        ];
        w.record("INTS", &ints).unwrap();
        w.record("REAL", &reals).unwrap();

        let log = Log::from_source(w.into_bytes().into());
        assert_eq!(log.stats.rejected_fmts, 0);
        for (name, expected) in [("INTS", &ints), ("REAL", &reals)] {
            let record = log.records_of(&[name]).next().expect("one record");
            let decoded: Vec<Value> = record.values().into_iter().map(|(_, v)| v).collect();
            assert_eq!(&decoded, expected, "{name}");
        }
    }

    #[test]
    fn integers_accept_exact_floats_and_reject_the_rest() {
        let mut w = LogWriter::new();
        w.define(1, "INT", "Bh", &["A", "B"]).unwrap();
        w.record("INT", &[Value::F64(7.0), Value::I64(-1)]).unwrap();
        let out_of_range = w.record("INT", &[Value::U64(256), Value::I64(0)]);
        assert_eq!(
            out_of_range,
            Err(WriteError::BadValue {
                type_name: "INT".into(),
                field: "A".into(),
                code: 'B',
            })
        );
        assert!(w.record("INT", &[Value::F64(7.5), Value::I64(0)]).is_err());
        assert!(
            w.record("INT", &[Value::Str("7".into()), Value::I64(0)])
                .is_err()
        );
    }

    #[test]
    fn whole_floats_of_any_size_are_integers() {
        let mut w = LogWriter::new();
        w.define(1, "BIG", "qQ", &["A", "B"]).unwrap();
        let big = 2f64.powi(62);
        w.record("BIG", &[Value::F64(-big), Value::F64(big)])
            .unwrap();
        assert!(
            w.record("BIG", &[Value::F64(0.0), Value::F64(1e30)])
                .is_err()
        );
        assert!(
            w.record("BIG", &[Value::F64(f64::INFINITY), Value::F64(0.0)])
                .is_err()
        );
        assert!(
            w.record("BIG", &[Value::F64(0.0), Value::F64(f64::NAN)])
                .is_err()
        );

        let log = Log::from_source(w.into_bytes().into());
        let record = log.records_of(&["BIG"]).next().expect("one record");
        assert_eq!(record.value("A"), Some(Value::I64(-(1i64 << 62))));
        assert_eq!(record.value("B"), Some(Value::U64(1u64 << 62)));
    }

    #[test]
    fn strings_must_fit_their_field() {
        let mut w = LogWriter::new();
        w.define(1, "STR", "nZ", &["A", "B"]).unwrap();
        assert!(
            w.record(
                "STR",
                &[Value::Str("abcde".into()), Value::Str(String::new())]
            )
            .is_err()
        );
        w.record(
            "STR",
            &[Value::Str(String::new()), Value::Str("x".repeat(64))],
        )
        .unwrap();
        assert!(
            w.record(
                "STR",
                &[Value::Str(String::new()), Value::Str("x".repeat(65))]
            )
            .is_err()
        );
    }

    #[test]
    fn bytes_are_for_file_data_alone() {
        let mut w = LogWriter::new();
        w.define(1, "FILE", "NZ", &["FileName", "Data"]).unwrap();
        w.define(2, "NOTE", "NZ", &["Name", "Data"]).unwrap();
        let name = || Value::Str("f".into());

        // short contents are zero-filled, text is taken too, and both
        // read back as the field's 64 bytes
        w.record("FILE", &[name(), Value::Bytes(vec![0xFF, 0x00, 0x01])])
            .unwrap();
        w.record("FILE", &[name(), Value::Str("text".into())])
            .unwrap();
        let log = crate::Log::from_bytes(w.bytes());
        let data: Vec<Value> = log
            .records_of(&["FILE"])
            .map(|r| r.value("Data").unwrap())
            .collect();
        let mut binary = vec![0u8; 64];
        binary[..3].copy_from_slice(&[0xFF, 0x00, 0x01]);
        let mut text = vec![0u8; 64];
        text[..4].copy_from_slice(b"text");
        assert_eq!(data, [Value::Bytes(binary), Value::Bytes(text)]);

        // more than the field holds
        assert!(
            w.record("FILE", &[name(), Value::Bytes(vec![0; 65])])
                .is_err()
        );
        // not in a text field: another type's Z, or FILE's own name
        assert!(
            w.record("NOTE", &[name(), Value::Bytes(vec![1, 2])])
                .is_err()
        );
        assert!(
            w.record("FILE", &[Value::Bytes(vec![1, 2]), Value::Bytes(vec![])])
                .is_err()
        );
    }

    #[test]
    fn record_shape_is_checked() {
        let mut w = LogWriter::new();
        w.define(1, "TWO", "BB", &["A", "B"]).unwrap();
        assert_eq!(
            w.record("NOPE", &[]),
            Err(WriteError::UnknownType("NOPE".into()))
        );
        assert_eq!(
            w.record("TWO", &[Value::U64(1)]),
            Err(WriteError::FieldCount {
                type_name: "TWO".into(),
                expected: 2,
                given: 1,
            })
        );
        assert!(
            w.record("TWO", &[Value::U64(1), Value::Shorts(vec![0; 32])])
                .is_err()
        );
    }

    #[test]
    fn definitions_are_checked() {
        let mut w = LogWriter::new();
        assert!(w.define(FMT_TYPE, "FMT", "B", &["A"]).is_err());
        assert!(w.define(1, "TOOLONG", "B", &["A"]).is_err());
        assert!(w.define(1, "AAA", "", &[]).is_err());
        // 16 format characters fill the FMT field; a 17th does not fit
        let labels: Vec<String> = (b'A'..=b'Q').map(|c| char::from(c).to_string()).collect();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        assert!(w.define(1, "AAA", &"B".repeat(17), &labels).is_err());
        w.define(2, "SIXT", &"B".repeat(16), &labels[..16]).unwrap();
        assert!(w.define(1, "AAA", "BB", &["A"]).is_err());
        assert!(w.define(1, "AAA", "x", &["A"]).is_err());
        assert!(w.define(1, "AAA", "B", &[&"L".repeat(65)]).is_err());
        assert!(w.define(1, "AAA", "B", &[""]).is_err());
        assert!(w.define(1, "AAA", "B", &["A,B"]).is_err());
        assert!(w.define(1, "A\0A", "B", &["A"]).is_err());
        assert!(w.define(1, "AAA", "B", &[" A"]).is_err());
        assert!(w.define(1, "A A", "B", &["A"]).is_err());
        assert!(w.define(1, "AAA", "B", &["A\x7f"]).is_err());
        // four Z fields would need a 259-byte record; Length is one byte
        assert!(w.define(1, "BIG", "ZZZZ", &["A", "B", "C", "D"]).is_err());
        w.define(1, "BIG", "ZZZ", &["A", "B", "C"]).unwrap();
        w.define(1, "AAA", "B", &["A"]).unwrap();
        assert_eq!(w.definition("AAA").unwrap().length, 4);
        // the scan accepts everything a writer defines
        let scan = scan(w.bytes());
        assert_eq!(scan.stats.rejected_fmts, 0);
        assert_eq!(scan.name_to_id["AAA"], 1);
    }

    #[test]
    fn an_id_redefined_under_another_name_drops_the_old_name() {
        let mut w = LogWriter::new();
        w.define(1, "AAA", "B", &["A"]).unwrap();
        w.define(1, "BBB", "H", &["B"]).unwrap();
        assert_eq!(
            w.record("AAA", &[Value::U64(1)]),
            Err(WriteError::UnknownType("AAA".into()))
        );
        assert!(w.definition("AAA").is_none());
        w.record("BBB", &[Value::U64(1000)]).unwrap();

        // a name that already moved to another id is kept
        w.define(2, "CCC", "B", &["C"]).unwrap();
        w.define(3, "CCC", "I", &["C"]).unwrap();
        w.define(2, "DDD", "B", &["D"]).unwrap();
        assert_eq!(w.definition("CCC").map(|d| d.id), Some(3));

        let log = Log::from_source(w.into_bytes().into());
        assert_eq!(log.stats, crate::ScanStats::default());
        assert_eq!(log.records_of(&["BBB"]).count(), 1);
    }

    #[test]
    fn a_redefinition_applies_from_that_point() {
        let mut w = LogWriter::new();
        w.define(1, "AAA", "B", &["A"]).unwrap();
        w.record("AAA", &[Value::U64(1)]).unwrap();
        w.define(1, "AAA", "H", &["A"]).unwrap();
        w.record("AAA", &[Value::U64(1000)]).unwrap();
        let log = Log::from_source(w.into_bytes().into());
        assert_eq!(log.index.types, vec![FMT_TYPE, FMT_TYPE, 1, FMT_TYPE, 1]);
        assert_eq!(log.fmts[&1].format, "H");
    }

    #[test]
    fn half_precision_round_trips_representable_values() {
        for v in [
            0.0f32,
            -0.0,
            1.0,
            -2.0,
            0.5,
            65504.0,
            // the smallest normal and the smallest subnormal half
            2f32.powi(-14),
            2f32.powi(-24),
        ] {
            let bits = f32_to_half(v);
            assert_eq!(half_to_f32(bits), v, "{v}");
        }
        assert!(half_to_f32(f32_to_half(70000.0)).is_infinite());
        assert!(half_to_f32(f32_to_half(f32::NAN)).is_nan());
        assert_eq!(half_to_f32(f32_to_half(1e-9)), 0.0);
        // ties to even: 1 + 2^-11 sits halfway between 1 and the next half
        assert_eq!(f32_to_half(1.0 + 2f32.powi(-11)), 0x3C00);
        assert_eq!(f32_to_half(1.0 + 3.0 * 2f32.powi(-11)), 0x3C02);
        // every half bit pattern survives a trip through f32 and back
        for bits in 0u16..=0xFFFF {
            let f = half_to_f32(bits);
            if f.is_nan() {
                assert!(half_to_f32(f32_to_half(f)).is_nan());
            } else {
                assert_eq!(f32_to_half(f), bits, "{bits:#06x}");
            }
        }
    }
}
