# dflog-cli

The `dflog` command: inspect, dump and convert ArduPilot dataflash (`.bin`)
logs, and get out the files stored in them, built on the
[`dflog`](https://crates.io/crates/dflog) crate.

```bash
cargo install dflog-cli
```

## Commands

```text
dflog info <log.bin>
dflog dump <log.bin> <TYPE> <FIELD1,FIELD2,...>
dflog convert <log.bin> <out.log>
dflog parquet <log.bin> <out-dir> [TYPE1,TYPE2,...] [--split-instances]
dflog files <log.bin> [out-dir]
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

- `files` lists the files the autopilot stored in the log: on arming,
  ArduPilot copies in a set of system files, such as `@SYS/uarts.txt`,
  `@SYS/threads.txt` and the board's `@ROMFS/hwdef.dat`. A log can hold
  others too, such as a Lua script. Each line is a file's size and name.
  With an output folder it writes them there:

  ```text
  $ dflog files flight.bin stored
        455  @SYS/uarts.txt
       4231  @ROMFS/hwdef.dat
        455  @SYS/uarts.2.txt
  3 files in stored, unchanged copies left out: 1
  ```

  - A file stored again, as at a second arming, is written as
    `uarts.2.txt`, `uarts.3.txt` and so on. A copy equal to an earlier
    one is not written again.
  - Names keep their folders, and none leaves the output folder. A
    character that Windows refuses in a file name becomes `_`.
  - Where the log lost a record of a file, zeros take its place and the
    line says how many bytes are missing. The records do not say where
    a file ends, so one cut short at its end is not reported.
  - The name field holds 16 characters, so ArduPilot stores a longer
    path as its file name alone: `@ROMFS/defaults.parm` comes out as
    `defaults.parm`.
  - A file that cannot be written is named on standard error. The
    others are still written, and the command exits with 1.

Every command reads the whole log into memory first, so a log needs that
much free memory to open.

The minimum supported Rust version is 1.100.

## License

Licensed under either of the Apache License, Version 2.0, or the MIT
license, at your option.
