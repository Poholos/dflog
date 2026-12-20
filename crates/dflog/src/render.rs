//! Text rendering of a dataflash log: the `.log` form that ground stations
//! write when they convert a `.bin`, byte for byte, so files converted here
//! and there compare equal. `M` fields render as the raw mode number; a
//! ground station with the vehicle's mode table substitutes names.
//!
//! - the records come from the index scan; each renders with the `FMT`
//!   definition in effect where it sits in the log, so a type redefined
//!   mid-log renders its earlier records with the earlier layout
//! - every `FMT` record renders as written, accepted or not
//! - numbers format like .NET Framework's invariant-culture `ToString()`:
//!   integers plainly; float via "G7", double (and the c/C/e/E/L scaled
//!   fields) via "G15" - fixed notation unless the decimal exponent is < -4
//!   or >= the precision, then `d.dddE+XX`
//! - `n`/`N` strings map non-ASCII bytes to '?' (`ASCIIEncoding`) and trim NULs
//! - `Z` additionally escapes backslash, \n, \r, \t and control chars as \xHH
//! - `a` renders as "[s0 s1 ... s31]"

use std::io::{self, Write};

use crate::{FMT_PAYLOAD_LEN, FMT_TYPE, FmtDef, HEADER_LEN, ScanStats};

/// What [`convert`] wrote, and what its scan saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RenderStats {
    /// lines written
    pub records: u64,
    /// what the index scan saw besides the records it indexed
    pub scan: ScanStats,
}

/// lay out a trimmed significant-digit string under the .NET "G" rules:
/// fixed notation unless the decimal exponent is < -4 or >= the precision,
/// then d.dddE+XX with at least two exponent digits
#[expect(
    clippy::string_slice,
    reason = "`digits` is ASCII 0-9 by construction (extracted from `format!(\"{:.e}\")` output), so byte indexes are always char boundaries"
)]
fn layout_digits(negative: bool, digits: &str, exponent: i32, prec: usize) -> String {
    use std::fmt::Write;

    let mut out = String::new();
    if negative {
        out.push('-');
    }

    if exponent < -4 || exponent >= prec as i32 {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('E');
        if exponent < 0 {
            out.push('-');
        } else {
            out.push('+');
        }
        write!(out, "{:02}", exponent.abs()).unwrap();
    } else if exponent >= 0 {
        let int_len = exponent as usize + 1;
        if digits.len() <= int_len {
            out.push_str(digits);
            out.push_str(&"0".repeat(int_len - digits.len()));
        } else {
            out.push_str(&digits[..int_len]);
            out.push('.');
            out.push_str(&digits[int_len..]);
        }
    } else {
        out.push_str("0.");
        out.push_str(&"0".repeat((-exponent - 1) as usize));
        out.push_str(digits);
    }

    out
}

/// mantissa/exponent of a Rust `{:e}` / `{:.*e}` string
fn parse_sci(formatted: &str) -> (bool, String, i32) {
    let (mantissa, exp_str) = formatted.split_once('e').expect("exponent");
    let exponent: i32 = exp_str.parse().expect("exponent value");
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    (negative, digits, exponent)
}

/// reference path: 60 correctly-rounded significant digits, then round the
/// digit string half AWAY FROM ZERO at `prec` - the .NET Framework
/// behavior (a shortest conversion rounds ties to even instead; exact
/// midpoints such as the float 94502.125 must format as 94502.13). The
/// 60-digit margin makes the >=5 cutoff test exact for every double: a
/// non-tie double cannot sit within 1e-40 of a decimal midpoint.
pub(crate) fn format_significant_exact(value: f64, prec: usize) -> String {
    let (negative, digit_str, mut exponent) = parse_sci(&format!("{value:.59e}"));
    let mut digits: Vec<u8> = digit_str.bytes().map(|b| b - b'0').collect();

    if digits.len() > prec {
        let round_up = digits[prec] >= 5;
        digits.truncate(prec);
        if round_up {
            let mut i = prec;
            loop {
                if i == 0 {
                    digits.insert(0, 1);
                    digits.truncate(prec);
                    exponent += 1;
                    break;
                }
                i -= 1;
                if digits[i] == 9 {
                    digits[i] = 0;
                } else {
                    digits[i] += 1;
                    break;
                }
            }
        }
    }

    while digits.len() > 1 && *digits.last().unwrap() == 0 {
        digits.pop();
    }

    let digits: String = digits.iter().map(|&d| (d + b'0') as char).collect();
    layout_digits(negative, &digits, exponent, prec)
}

/// The shortest round-trip digits equal the half-away rounding of the
/// exact expansion at `prec` digits only when the binary grid is finer than
/// half the final decimal digit: |v - S| <= ulp/2 must be strictly below
/// 0.5 * 10^(exp - prec + 1). This excludes subnormals (coarse grid, short
/// shortest, long true expansion), the marginal near-9.999999 mantissas, and
/// exact decimal ties (which sit a full half-unit away from any shorter S).
/// The 0.9 margin absorbs powi rounding.
fn shortest_is_exact(ulp: f64, exponent: i32, prec: usize) -> bool {
    ulp < 0.9 * 10f64.powi(exponent - prec as i32 + 1)
}

fn ulp_f64(value: f64) -> f64 {
    let bits = value.abs().to_bits();
    f64::from_bits(bits + 1) - f64::from_bits(bits)
}

fn ulp_f32(value: f32) -> f64 {
    let bits = value.abs().to_bits();
    f64::from(f32::from_bits(bits + 1) - f32::from_bits(bits))
}

/// .NET Framework "G" format with `prec` significant digits (G15 for
/// double), invariant culture. Fast path: the shortest round-trip digits,
/// when they are provably that output (see `shortest_is_exact`);
/// otherwise the 60-digit reference path. Verified equivalent by the
/// millions-of-bit-patterns property test below.
pub fn format_significant(value: f64, prec: usize) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if value == 0.0 {
        return "0".into();
    }

    let (negative, digits, exponent) = parse_sci(&format!("{value:e}"));
    if digits.len() <= prec && shortest_is_exact(ulp_f64(value), exponent, prec) {
        return layout_digits(negative, &digits, exponent, prec);
    }

    format_significant_exact(value, prec)
}

/// float fields: G7 of the widened double. The fast test uses the f32
/// shortest representation and the f32 ulp - the f64 shortest of the same
/// value is ~17 digits and would never qualify.
fn format_significant_f32(value: f32) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if value == 0.0 {
        return "0".into();
    }

    let (negative, digits, exponent) = parse_sci(&format!("{value:e}"));
    if digits.len() <= 7 && shortest_is_exact(ulp_f32(value), exponent, 7) {
        return layout_digits(negative, &digits, exponent, 7);
    }

    format_significant_exact(f64::from(value), 7)
}

/// `ASCIIEncoding` semantics: bytes > 0x7F become '?', then trim NULs
fn ascii_lossy_trim(bytes: &[u8]) -> String {
    let mapped: String = bytes
        .iter()
        .map(|&b| if b > 0x7F { '?' } else { b as char })
        .collect();
    mapped.trim_matches('\0').to_string()
}

/// `Z` text: ASCII with backslash, \n, \r, \t and the remaining control
/// characters escaped; empty when the field holds only NULs
fn escape_z(bytes: &[u8]) -> String {
    use std::fmt::Write;

    let s = ascii_lossy_trim(bytes);
    let s = s.replace('\\', "\\\\");
    let s = s.replace('\n', "\\n");
    let s = s.replace('\r', "\\r");
    let s = s.replace('\t', "\\t");
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if (c as u32) < 32 || (c as u32) > 127 {
            write!(out, "\\x{:02X}", c as u32 as u8).unwrap();
        } else {
            out.push(c);
        }
    }
    out
}

/// Render one field. `b` holds exactly the field's bytes, so every arm
/// reads within it: an accepted `FMT` has only known format characters.
fn render_field(code: u8, b: &[u8], out: &mut String) {
    use std::fmt::Write;

    match code {
        b'b' => write!(out, "{}", b[0] as i8).unwrap(),
        b'B' | b'M' => write!(out, "{}", b[0]).unwrap(),
        b'h' => write!(out, "{}", i16::from_le_bytes([b[0], b[1]])).unwrap(),
        b'H' => write!(out, "{}", u16::from_le_bytes([b[0], b[1]])).unwrap(),
        b'i' => write!(out, "{}", i32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap(),
        b'I' => write!(out, "{}", u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap(),
        b'q' => write!(out, "{}", i64::from_le_bytes(b[..8].try_into().unwrap())).unwrap(),
        b'Q' => write!(out, "{}", u64::from_le_bytes(b[..8].try_into().unwrap())).unwrap(),
        b'f' => out.push_str(&format_significant_f32(f32::from_le_bytes([
            b[0], b[1], b[2], b[3],
        ]))),
        b'd' => out.push_str(&format_significant(
            f64::from_le_bytes(b[..8].try_into().unwrap()),
            15,
        )),
        b'g' => out.push_str(&format_significant_f32(crate::columns::half_to_f32(
            u16::from_le_bytes([b[0], b[1]]),
        ))),
        b'c' => out.push_str(&format_significant(
            f64::from(i16::from_le_bytes([b[0], b[1]])) / 100.0,
            15,
        )),
        b'C' => out.push_str(&format_significant(
            f64::from(u16::from_le_bytes([b[0], b[1]])) / 100.0,
            15,
        )),
        b'e' => out.push_str(&format_significant(
            f64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])) / 100.0,
            15,
        )),
        b'E' => out.push_str(&format_significant(
            f64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])) / 100.0,
            15,
        )),
        b'L' => out.push_str(&format_significant(
            f64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])) / 10_000_000.0,
            15,
        )),
        b'n' | b'N' => out.push_str(&ascii_lossy_trim(b)),
        b'Z' => out.push_str(&escape_z(b)),
        b'a' => {
            out.push('[');
            for (i, pair) in b.as_chunks::<2>().0.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write!(out, "{}", i16::from_le_bytes(*pair)).unwrap();
            }
            out.push(']');
        }
        // not reachable through an accepted FMT
        _ => {}
    }
}

/// the `FMT` line, from the record's own bytes
fn render_fmt(payload: &[u8; FMT_PAYLOAD_LEN], line: &mut String) {
    line.push_str("FMT, ");
    line.push_str(&payload[0].to_string());
    line.push_str(", ");
    line.push_str(&payload[1].to_string());
    line.push_str(", ");
    line.push_str(&ascii_lossy_trim(&payload[2..6]));
    line.push_str(", ");
    line.push_str(&ascii_lossy_trim(&payload[6..22]));
    line.push_str(", ");
    line.push_str(&ascii_lossy_trim(&payload[22..86]));
}

/// the data record line: name, then one field per format character
fn render_record(def: &FmtDef, payload: &[u8], line: &mut String) {
    line.push_str(&def.name);
    let mut at = 0usize;
    for code in def.format.bytes() {
        line.push_str(", ");
        let size = crate::field_size(code).unwrap_or(0);
        render_field(code, &payload[at..at + size], line);
        at += size;
    }
}

/// The definitions in effect so far, replayed from the `FMT` records in
/// index order so each record renders with the layout it was written in.
/// Replaying the scan's own rule keeps the two in step; a test checks that
/// the replay ends where the scan did.
struct Definitions(Vec<Option<FmtDef>>);

impl Definitions {
    fn new() -> Definitions {
        let mut table = vec![None; 256];
        table[FMT_TYPE as usize] = Some(FmtDef::fmt_message());
        Definitions(table)
    }

    fn learn(&mut self, payload: &[u8; FMT_PAYLOAD_LEN]) {
        if let Some(def) = FmtDef::parse(payload).filter(FmtDef::takes_effect) {
            let id = def.id as usize;
            self.0[id] = Some(def);
        }
    }

    fn get(&self, id: u8) -> Option<&FmtDef> {
        self.0[id as usize].as_ref()
    }
}

/// Convert a binary log to its text form: one line per indexed record,
/// CRLF-terminated.
///
/// # Errors
///
/// Any error writing to `out`.
///
/// # Panics
///
/// Never: every record the scan indexes has a definition in the replay of
/// its `FMT` records; a test checks that the replay ends where the scan did.
pub fn convert<W: Write>(data: &[u8], out: &mut W) -> io::Result<RenderStats> {
    let scan = crate::scan(data);
    let mut defs = Definitions::new();

    let mut records = 0u64;
    let mut line = String::new();
    for (&offset, &msg_type) in scan.index.offsets.iter().zip(&scan.index.types) {
        let start = offset as usize + HEADER_LEN;
        line.clear();
        if msg_type == FMT_TYPE {
            let payload: &[u8; FMT_PAYLOAD_LEN] = data[start..start + FMT_PAYLOAD_LEN]
                .try_into()
                .expect("FMT payload length");
            render_fmt(payload, &mut line);
            defs.learn(payload);
        } else {
            let def = defs
                .get(msg_type)
                .expect("indexed records have a definition");
            render_record(def, &data[start..start + def.payload_len()], &mut line);
        }
        line.push_str("\r\n");
        out.write_all(line.as_bytes())?;
        records += 1;
    }

    Ok(RenderStats {
        records,
        scan: scan.stats,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{concat, fmt, fmt_record, record};

    #[test]
    fn g_format_basics() {
        assert_eq!(format_significant(0.0, 15), "0");
        assert_eq!(format_significant(1.0, 15), "1");
        assert_eq!(format_significant(-12.34, 15), "-12.34");
        assert_eq!(format_significant(0.1, 15), "0.1");
        assert_eq!(
            format_significant(1_234_567_890_123_456.0, 15),
            "1.23456789012346E+15"
        );
        assert_eq!(format_significant(0.00001, 15), "1E-05");
        assert_eq!(format_significant(47.3566, 15), "47.3566");
        assert_eq!(format_significant(f64::NAN, 15), "NaN");
        assert_eq!(format_significant(-0.0, 15), "0");
    }

    #[test]
    fn g7_float_basics() {
        assert_eq!(format_significant_f32(0.0), "0");
        assert_eq!(format_significant_f32(1.5), "1.5");
        assert_eq!(format_significant_f32(1.234_567_8), "1.234568");
        assert_eq!(format_significant_f32(12_345_678.0), "1.234568E+07");
        assert_eq!(format_significant_f32(-0.001), "-0.001");
        assert_eq!(format_significant_f32(0.00001), "1E-05");
        // exact decimal midpoint: .NET Framework rounds half away from zero
        assert_eq!(format_significant_f32(94502.125), "94502.13");
        assert_eq!(format_significant_f32(-94502.125), "-94502.13");
    }

    /// the fast (shortest-first) path must agree with the 60-digit reference
    /// for arbitrary bit patterns and for constructed near-tie values
    #[test]
    fn fast_path_matches_exact_path() {
        let mut x: u64 = 0x243F_6A88_85A3_08D3;
        let mut next = move || {
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        };

        for _ in 0..500_000u32 {
            let bits = next();
            let d = f64::from_bits(bits);
            if d.is_finite() && d != 0.0 {
                assert_eq!(
                    format_significant(d, 15),
                    format_significant_exact(d, 15),
                    "f64 {bits:#x}"
                );
            }

            let fbits = bits as u32;
            let f = f32::from_bits(fbits);
            if f.is_finite() && f != 0.0 {
                assert_eq!(
                    format_significant_f32(f),
                    format_significant_exact(f64::from(f), 7),
                    "f32 {fbits:#x}"
                );
            }
        }

        // scaled-field shapes (int/100) and decimal midpoints at the cutoff
        for i in (i32::MIN..i32::MAX).step_by(9_999_991) {
            let d = f64::from(i) / 100.0;
            if d != 0.0 {
                assert_eq!(
                    format_significant(d, 15),
                    format_significant_exact(d, 15),
                    "scaled {i}"
                );
            }
        }

        for mid in [94502.125f32, 0.15625, 1.5, 2.5e-7, 123_456.75, -94502.125] {
            assert_eq!(
                format_significant_f32(mid),
                format_significant_exact(f64::from(mid), 7),
                "midpoint {mid}"
            );
        }
    }

    #[test]
    fn z_escaping() {
        let mut bytes = [0u8; 64];
        bytes[..7].copy_from_slice(b"a\\b\nc\td");
        assert_eq!(escape_z(&bytes), "a\\\\b\\nc\\td");
        let mut ctrl = [0u8; 64];
        ctrl[0] = b'x';
        ctrl[1] = 0x1B;
        ctrl[2] = b'y';
        assert_eq!(escape_z(&ctrl), "x\\x1By");
        assert_eq!(escape_z(&[0u8; 64]), "");
    }

    fn convert_to_string(data: &[u8]) -> (String, RenderStats) {
        let mut out = Vec::new();
        let stats = convert(data, &mut out).unwrap();
        (String::from_utf8(out).unwrap(), stats)
    }

    fn z_field(text: &str) -> [u8; 64] {
        let mut z = [0u8; 64];
        z[..text.len()].copy_from_slice(text.as_bytes());
        z
    }

    #[test]
    fn renders_one_line_per_record_with_crlf() {
        let mut payload = vec![7u8, 0xFE, 0xFF];
        payload.extend_from_slice(&1.5f32.to_le_bytes());
        let data = concat(&[fmt(1, "AAA", "Bhf", "A,B,C"), record(1, &payload)]);
        let (text, stats) = convert_to_string(&data);
        assert_eq!(text, "FMT, 1, 10, AAA, Bhf, A,B,C\r\nAAA, 7, -2, 1.5\r\n");
        assert_eq!(stats.records, 2);
        assert_eq!(stats.scan, ScanStats::default());
    }

    #[test]
    fn an_empty_z_field_renders_empty() {
        let data = concat(&[
            fmt(1, "MSG", "BZ", "A,Message"),
            record(1, &concat(&[vec![1], z_field("").to_vec()])),
            record(1, &concat(&[vec![2], z_field("hi\tthere").to_vec()])),
        ]);
        let (text, stats) = convert_to_string(&data);
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert_eq!(lines[1], "MSG, 1, ");
        assert_eq!(lines[2], "MSG, 2, hi\\tthere");
        assert_eq!(stats.records, 3);
    }

    #[test]
    fn a_record_renders_with_the_definition_in_effect_where_it_sits() {
        let data = concat(&[
            fmt(1, "AAA", "B", "A"),
            record(1, &[5]),
            fmt(1, "BBB", "H", "B"),
            record(1, &[5, 1]),
        ]);
        let (text, _) = convert_to_string(&data);
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert_eq!(lines[1], "AAA, 5");
        assert_eq!(lines[3], "BBB, 261");
    }

    #[test]
    fn a_rejected_fmt_renders_as_written_but_defines_nothing() {
        let data = concat(&[
            fmt(1, "AAA", "B", "A"),
            // declares length 9 for a one-byte field: rejected by the scan
            fmt_record(1, 9, "BAD", "B", "A"),
            record(1, &[5]),
        ]);
        let (text, stats) = convert_to_string(&data);
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert_eq!(lines[1], "FMT, 1, 9, BAD, B, A");
        assert_eq!(lines[2], "AAA, 5");
        assert_eq!(stats.scan.rejected_fmts, 1);
    }

    #[test]
    fn a_fmt_redefining_fmt_renders_but_changes_nothing() {
        let data = concat(&[
            fmt_record(FMT_TYPE, 4, "FMT", "B", "A"),
            fmt(1, "AAA", "B", "A"),
            record(1, &[5]),
        ]);
        let (text, stats) = convert_to_string(&data);
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert_eq!(lines[0], "FMT, 128, 4, FMT, B, A");
        assert_eq!(lines[1], "FMT, 1, 4, AAA, B, A");
        assert_eq!(lines[2], "AAA, 5");
        assert_eq!(stats.records, 3);
        assert_eq!(stats.scan.rejected_fmts, 1);
    }

    #[test]
    fn unknown_types_and_a_truncated_tail_produce_no_lines() {
        let mut data = concat(&[
            fmt(1, "AAA", "H", "A"),
            record(0x42, &[1, 2, 3]),
            record(1, &[1, 0]),
            record(1, &[2, 0]),
        ]);
        data.pop();
        let (text, stats) = convert_to_string(&data);
        assert_eq!(text, "FMT, 1, 5, AAA, H, A\r\nAAA, 1\r\n");
        assert_eq!(stats.records, 2);
        assert!(stats.scan.truncated);
        assert!(stats.scan.unknown_type_records > 0);
    }

    #[test]
    fn empty_input_renders_nothing() {
        let (text, stats) = convert_to_string(&[]);
        assert_eq!(text, "");
        assert_eq!(stats.records, 0);
    }

    /// the replayed definitions must end where the scan's did
    fn assert_replay_matches_scan(data: &[u8]) {
        let scan = crate::scan(data);
        let mut defs = Definitions::new();
        for (&offset, &msg_type) in scan.index.offsets.iter().zip(&scan.index.types) {
            if msg_type == FMT_TYPE {
                let start = offset as usize + HEADER_LEN;
                defs.learn(data[start..start + FMT_PAYLOAD_LEN].try_into().unwrap());
            }
        }
        let replayed: Vec<&FmtDef> = defs.0.iter().flatten().collect();
        assert_eq!(replayed.len(), scan.fmts.len());
        for def in replayed {
            assert_eq!(scan.fmts.get(&def.id), Some(def), "type {}", def.id);
        }
    }

    #[test]
    fn replay_matches_scan_on_synthetic_logs() {
        assert_replay_matches_scan(&concat(&[
            fmt_record(FMT_TYPE, 4, "FMT", "B", "A"),
            fmt(1, "AAA", "B", "A"),
            fmt_record(1, 9, "BAD", "B", "A"),
            fmt(1, "BBB", "H", "B"),
            fmt(2, "BBB", "I", "C"),
            record(1, &[5, 1]),
        ]));
    }

    /// every indexed corpus record renders as one line
    #[test]
    fn corpus_renders_one_line_per_indexed_record() {
        let path =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/copter.bin");
        let data = std::fs::read(path).unwrap();
        assert_replay_matches_scan(&data);
        let (text, stats) = convert_to_string(&data);
        let index_len = crate::scan(&data).index.len() as u64;
        assert_eq!(stats.records, index_len);
        assert_eq!(text.matches("\r\n").count() as u64, index_len);
        assert!(text.ends_with("\r\n"));
        assert!(text.starts_with("FMT, 128, 89, FMT, BBnNZ, Type,Length,Name,Format,Columns\r\n"));
    }
}
