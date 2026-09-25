//! `info` and `convert` both report what the scan skipped: headers of
//! unknown types and a truncated last record are counted, not indexed, so
//! the report is the only place they show.

use std::path::PathBuf;
use std::process::Command;

use dflog::access::Value;
use dflog::write::LogWriter;

/// a log with one unknown header after its record, then a truncated tail
fn damaged_log() -> PathBuf {
    let mut w = LogWriter::new();
    w.define(1, "AAA", "B", &["A"]).unwrap();
    w.record("AAA", &[Value::U64(5)]).unwrap();
    let mut data = w.into_bytes();
    data.extend_from_slice(&[0xA3, 0x95, 0xC8]);
    data.extend_from_slice(&[0xA3, 0x95, 0x01]);

    let path = std::env::temp_dir().join(format!("dflog-cli-damaged-{}.bin", std::process::id()));
    std::fs::write(&path, data).unwrap();
    path
}

fn dflog(args: &[&str]) -> (String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_dflog"))
        .args(args)
        .output()
        .expect("run dflog");
    assert!(
        out.status.success(),
        "dflog {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn info_and_convert_report_what_the_scan_skipped() {
    let log = damaged_log();
    let log_arg = log.to_str().unwrap();

    let (stdout, _) = dflog(&["info", log_arg]);
    assert!(stdout.contains("records: 3\n"), "{stdout}");
    assert!(
        stdout.contains("\nunknown-type headers skipped: 1\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("\nthe last record is truncated\n"),
        "{stdout}"
    );

    let text = log.with_extension("log");
    let (_, stderr) = dflog(&["convert", log_arg, text.to_str().unwrap()]);
    assert_eq!(
        stderr,
        "records: 3, unknown-type headers skipped: 1, the last record is truncated\n"
    );

    std::fs::remove_file(&log).unwrap();
    std::fs::remove_file(&text).unwrap();
}

#[test]
fn a_clean_log_has_no_report() {
    // not the corpus: every SITL log there ends mid-record
    let mut w = LogWriter::new();
    w.define(1, "AAA", "B", &["A"]).unwrap();
    w.record("AAA", &[Value::U64(5)]).unwrap();
    let log = std::env::temp_dir().join(format!("dflog-cli-clean-{}.bin", std::process::id()));
    std::fs::write(&log, w.into_bytes()).unwrap();

    // nothing follows the table, whose last row is FMT's
    let (stdout, _) = dflog(&["info", log.to_str().unwrap()]);
    assert!(stdout.ends_with(" FMT\n"), "{stdout}");

    let text = log.with_extension("log");
    let (_, stderr) = dflog(&["convert", log.to_str().unwrap(), text.to_str().unwrap()]);
    assert_eq!(stderr, "records: 3\n");

    std::fs::remove_file(&log).unwrap();
    std::fs::remove_file(&text).unwrap();
}
