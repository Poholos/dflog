# dflog-cli

The `dflog` command: inspect, dump and convert ArduPilot dataflash (`.bin`)
logs, built on the [`dflog`](https://crates.io/crates/dflog) crate.

```bash
cargo install dflog-cli
```

## Commands

```text
dflog info <log.bin>
dflog dump <log.bin> <TYPE> <FIELD1,FIELD2,...>
dflog convert <log.bin> <out.log>
dflog parquet <log.bin> <out-dir> [TYPE1,TYPE2,...] [--split-instances]
```

- `info` lists the record count and, per message type, how many records it
  has, its record length, format and name, then what the scan skipped:
  headers of unknown types, malformed `FMT` records and a truncated last
  record.
- `dump` writes the named numeric fields of one message type as CSV to
  standard output, with each row's record index first.
- `convert` writes the log in the text `.log` form that ground stations
  produce, and reports on standard error what the scan skipped: headers of
  unknown types, malformed `FMT` records and a truncated last record.
- `parquet` writes one Parquet file per message type, with the record index
  and a UTC timestamp column when the log has a GPS time base. With
  `--split-instances`, a type with an instance field gets one file per
  instance value. The files are Snappy-compressed, as pyarrow and pandas
  write them by default. It needs the `parquet` feature, the library's
  exporter, which is off by default because it pulls in the Arrow
  dependency tree:

```bash
cargo install dflog-cli --features parquet
```

Every command reads the whole log into memory first, so a log needs that
much free memory to open.

The minimum supported Rust version is 1.100.

## License

Licensed under either of the Apache License, Version 2.0, or the MIT
license, at your option.
