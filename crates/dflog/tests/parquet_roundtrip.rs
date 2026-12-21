//! Round-trip verification of the parquet exporter against the access and
//! columns layers (runs only with `--features parquet`). The files are read
//! back through the exporter's own arrow and parquet crates, the library's
//! optional dependencies, which integration tests share.
#![cfg(feature = "parquet")]

use std::fs::File;
use std::path::{Path, PathBuf};

use arrow_array::{
    Array, BinaryArray, FixedSizeListArray, Float64Array, Int16Array, StringArray,
    TimestampMicrosecondArray, UInt64Array,
};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::basic::Compression;

use dflog::access::Value;
use dflog::write::LogWriter;
use dflog::{Log, columns};

fn testdata(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name)
}

fn export_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dflog-parquet-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Export `types` of the corpus log `name` into `dir`, and hand back the
/// open log for the expectations.
fn export(name: &str, dir: &Path, types: &[&str], split_instances: bool) -> Log {
    let log = Log::open(&testdata(name)).unwrap();
    dflog::parquet::export(&log, dir, Some(types), split_instances).expect(name);
    log
}

fn read_all(path: &PathBuf) -> Vec<arrow_array::RecordBatch> {
    let file = File::open(path).expect("parquet file");
    ParquetRecordBatchReaderBuilder::try_new(file)
        .expect("reader")
        .build()
        .expect("build")
        .collect::<Result<Vec<_>, _>>()
        .expect("batches")
}

#[test]
fn att_columns_round_trip_bitwise() {
    let dir = export_dir("att");
    let log = export("copter.bin", &dir, &["ATT"], false);
    let expected = columns::get_columns(&log, "ATT", &["TimeUS", "Roll", "Pitch"]).unwrap();
    let rows = expected.rows as usize;

    let batches = read_all(&dir.join("ATT.parquet"));
    let total: usize = batches.iter().map(arrow_array::RecordBatch::num_rows).sum();
    assert_eq!(total, rows);

    let mut row = 0usize;
    for batch in &batches {
        let lineno = batch
            .column_by_name("lineno")
            .unwrap()
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap();
        let time_us = batch
            .column_by_name("TimeUS")
            .unwrap()
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap();
        let roll = batch
            .column_by_name("Roll")
            .unwrap()
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap();
        for i in 0..batch.num_rows() {
            assert_eq!(lineno.value(i), expected.linenos[row]);
            assert_eq!(time_us.value(i) as f64, expected.values[row]);
            assert_eq!(roll.value(i), expected.values[rows + row], "row {row}");
            row += 1;
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn time_utc_matches_time_base() {
    let dir = export_dir("time");
    let log = export("copter.bin", &dir, &["ATT"], false);
    let base = log.time_base().expect("corpus log has a time base");

    let batches = read_all(&dir.join("ATT.parquet"));
    let batch = &batches[0];
    let time_utc = batch
        .column_by_name("time_utc")
        .expect("time_utc column present")
        .as_any()
        .downcast_ref::<TimestampMicrosecondArray>()
        .unwrap();
    let time_us = batch
        .column_by_name("TimeUS")
        .unwrap()
        .as_any()
        .downcast_ref::<UInt64Array>()
        .unwrap();

    for i in 0..batch.num_rows().min(50) {
        let expected =
            base.gps_start_unix_ms * 1000 + (time_us.value(i) as i64 - base.ms_offset * 1000);
        assert_eq!(time_utc.value(i), expected, "row {i}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn strings_and_arrays_round_trip() {
    let dir = export_dir("mixed");
    let log = export("copter-isbd.bin", &dir, &["MSG", "ISBD"], false);

    // MSG.Message survives as utf8
    let expected_first = log
        .records_of(&["MSG"])
        .next()
        .and_then(|r| r.value("Message"))
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap();
    let batches = read_all(&dir.join("MSG.parquet"));
    let message = batches[0]
        .column_by_name("Message")
        .unwrap()
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .value(0)
        .to_string();
    assert_eq!(message, expected_first);

    // ISBD.x survives as fixed-size-list<int16, 32>, bitwise
    let expected = columns::get_array_column(&log, "ISBD", "x").unwrap();
    let batches = read_all(&dir.join("ISBD.parquet"));
    let total: usize = batches.iter().map(arrow_array::RecordBatch::num_rows).sum();
    assert_eq!(total as u64, expected.rows);

    let mut row = 0usize;
    for batch in &batches {
        let x = batch
            .column_by_name("x")
            .unwrap()
            .as_any()
            .downcast_ref::<FixedSizeListArray>()
            .unwrap();
        for i in 0..batch.num_rows() {
            let cell = x.value(i);
            let shorts = cell.as_any().downcast_ref::<Int16Array>().unwrap();
            assert_eq!(shorts.len(), 32);
            for k in 0..32 {
                assert_eq!(
                    shorts.value(k),
                    expected.values[row * 32 + k],
                    "row {row}[{k}]"
                );
            }
            row += 1;
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// The contents of a file stored in the log survive as binary: high bytes
/// and zeros unchanged, all 64 bytes of each record.
#[test]
fn file_data_round_trips_as_binary() {
    let mut chunks = [vec![0u8; 64], vec![0u8; 64]];
    chunks[0][..5].copy_from_slice(&[0xFF, 0x00, 0x80, b'a', 0x00]);
    chunks[1][..3].copy_from_slice(b"end");
    let mut w = LogWriter::new();
    w.define(1, "FILE", "NIBZ", &["FileName", "Offset", "Length", "Data"])
        .unwrap();
    for (i, chunk) in chunks.iter().enumerate() {
        w.record(
            "FILE",
            &[
                Value::Str("blob.bin".into()),
                Value::U64(i as u64 * 64),
                Value::U64(if i == 0 { 64 } else { 3 }),
                Value::Bytes(chunk.clone()),
            ],
        )
        .unwrap();
    }
    let log = Log::from_bytes(w.bytes());
    let dir = export_dir("file");
    dflog::parquet::export(&log, &dir, None, false).unwrap();

    let batches = read_all(&dir.join("FILE.parquet"));
    let data = batches[0]
        .column_by_name("Data")
        .unwrap()
        .as_any()
        .downcast_ref::<BinaryArray>()
        .expect("Data is a binary column");
    assert_eq!(data.len(), 2);
    assert_eq!(data.value(0), chunks[0].as_slice());
    assert_eq!(data.value(1), chunks[1].as_slice());
    // the name beside it is still text
    let name = batches[0]
        .column_by_name("FileName")
        .unwrap()
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert_eq!(name.value(0), "blob.bin");

    let _ = std::fs::remove_dir_all(&dir);
}

/// --split-instances writes one file per IMU instance whose rows match the
/// instance-filtered columnar extraction exactly
#[test]
fn split_instances_partitions_imu() {
    let dir = export_dir("split");
    let log = export("copter.bin", &dir, &["IMU"], true);
    let all = columns::get_columns(&log, "IMU", &["GyrX"]).unwrap();

    assert!(
        !dir.join("IMU.parquet").exists(),
        "split export must not also write the interleaved file"
    );

    let mut total = 0u64;
    for instance in [0i64, 1] {
        let expected =
            columns::get_columns_filtered(&log, "IMU", &["GyrX"], Some(instance)).unwrap();
        assert!(
            expected.rows > 0,
            "corpus IMU should have instance {instance}"
        );

        let batches = read_all(&dir.join(format!("IMU_{instance}.parquet")));
        let rows: usize = batches.iter().map(arrow_array::RecordBatch::num_rows).sum();
        assert_eq!(rows as u64, expected.rows, "instance {instance}");

        let mut row = 0usize;
        for batch in &batches {
            let lineno = batch
                .column_by_name("lineno")
                .unwrap()
                .as_any()
                .downcast_ref::<UInt64Array>()
                .unwrap();
            let gyrx = batch
                .column_by_name("GyrX")
                .unwrap()
                .as_any()
                .downcast_ref::<Float64Array>()
                .unwrap();
            for i in 0..batch.num_rows() {
                assert_eq!(lineno.value(i), expected.linenos[row]);
                assert_eq!(gyrx.value(i), expected.values[row]);
                row += 1;
            }
        }
        total += expected.rows;
    }

    assert_eq!(total, all.rows, "instances must partition the rows");

    let _ = std::fs::remove_dir_all(&dir);
}

/// every corpus log exports every type without error, with row counts
/// matching the record index
#[test]
fn full_export_row_counts_match_index() {
    for name in ["copter.bin", "plane.bin", "rover.bin", "copter-isbd.bin"] {
        let dir = export_dir(name);
        let log = Log::open(&testdata(name)).unwrap();
        let summary = dflog::parquet::export(&log, &dir, None, false).expect(name);

        let mut expected = 0u64;
        for record in log.records() {
            if log.name_to_id.get(&record.fmt.name) == Some(&record.fmt.id) {
                expected += 1;
            }
        }

        // the summary names every file in the directory, with its rows
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        paths.sort();
        let listed: Vec<&Path> = summary.files.iter().map(|f| f.path.as_path()).collect();
        assert_eq!(listed, paths, "{name}");

        let mut exported = 0u64;
        for file in &summary.files {
            let rows = read_all(&file.path)
                .iter()
                .map(|b| b.num_rows() as u64)
                .sum::<u64>();
            assert_eq!(rows, file.rows, "{}", file.path.display());
            exported += rows;
        }
        assert_eq!(exported, expected, "{name}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// the files are Snappy-compressed, as pyarrow and pandas write by default
#[test]
fn files_are_snappy_compressed() {
    let dir = export_dir("snappy");
    export("copter.bin", &dir, &["ATT"], false);

    let file = File::open(dir.join("ATT.parquet")).unwrap();
    let builder = ParquetRecordBatchReaderBuilder::try_new(file).unwrap();
    let metadata = builder.metadata();
    assert!(metadata.num_row_groups() > 0);
    for group in metadata.row_groups() {
        for column in group.columns() {
            assert_eq!(
                column.compression(),
                Compression::SNAPPY,
                "{}",
                column.column_path()
            );
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// a type the log does not define is refused before anything is written
#[test]
fn an_unknown_type_is_refused() {
    let dir = export_dir("unknown");
    let log = Log::open(&testdata("copter.bin")).unwrap();
    let error = dflog::parquet::export(&log, &dir, Some(&["ATT", "NOPE"]), false)
        .expect_err("unknown type");
    assert_eq!(error.to_string(), "unknown message type: NOPE");
    assert!(!dir.exists(), "nothing is written for a refused request");
}
