//! `parquet` reports each file it wrote and refuses what it cannot export,
//! in the words of the releases before the exporter moved into the library
//! (runs only with `--features parquet`).
#![cfg(feature = "parquet")]

use std::path::PathBuf;
use std::process::{Command, Output};

use dflog::access::Value;
use dflog::write::LogWriter;

/// a log with two `AAA` records and one `BBB`, no GPS
fn small_log(tag: &str) -> PathBuf {
    let mut w = LogWriter::new();
    w.define(1, "AAA", "QB", &["TimeUS", "A"]).unwrap();
    w.define(2, "BBB", "Qf", &["TimeUS", "B"]).unwrap();
    w.record("AAA", &[Value::U64(1_000_000), Value::U64(5)])
        .unwrap();
    w.record("BBB", &[Value::U64(1_500_000), Value::F64(2.5)])
        .unwrap();
    w.record("AAA", &[Value::U64(2_000_000), Value::U64(6)])
        .unwrap();
    let path = std::env::temp_dir().join(format!(
        "dflog-cli-parquet-{tag}-{}.bin",
        std::process::id()
    ));
    std::fs::write(&path, w.into_bytes()).unwrap();
    path
}

fn dflog(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dflog"))
        .args(args)
        .output()
        .expect("run dflog")
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

#[test]
fn each_file_is_reported_with_its_rows() {
    let log = small_log("report");
    let dir = log.with_extension("parquet");
    let _ = std::fs::remove_dir_all(&dir);

    let out = dflog(&["parquet", log.to_str().unwrap(), dir.to_str().unwrap()]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(
        stderr(&out),
        format!(
            "AAA.parquet: 2 rows\nBBB.parquet: 1 rows\nFMT.parquet: 3 rows\n3 files in {}\n",
            dir.display()
        )
    );
    assert!(dir.join("AAA.parquet").is_file());

    // a type list limits the export
    let _ = std::fs::remove_dir_all(&dir);
    let out = dflog(&[
        "parquet",
        log.to_str().unwrap(),
        dir.to_str().unwrap(),
        "BBB",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        format!("BBB.parquet: 1 rows\n1 files in {}\n", dir.display())
    );
    assert!(!dir.join("AAA.parquet").exists());

    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_file(&log).unwrap();
}

#[test]
fn an_unknown_type_or_a_missing_argument_fails_with_a_message() {
    let log = small_log("refuse");
    let dir = log.with_extension("parquet");

    let out = dflog(&[
        "parquet",
        log.to_str().unwrap(),
        dir.to_str().unwrap(),
        "AAA,NOPE",
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stderr(&out), "dflog: unknown message type: NOPE\n");
    assert!(!dir.exists(), "nothing is written for a refused request");

    let out = dflog(&["parquet", log.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        "dflog: usage: dflog parquet <log.bin> <out-dir> [TYPE1,TYPE2,...] [--split-instances]\n"
    );

    std::fs::remove_file(&log).unwrap();
}
