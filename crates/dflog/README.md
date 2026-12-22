# dflog

Fast reader for ArduPilot dataflash (`.bin`) logs. One pass over the bytes
indexes every record and collects the message formats. Records then decode
lazily, and fields come out as typed columns, so a plotting tool or a
notebook gets `f64` arrays straight from the file instead of parsing text.

```rust,no_run
use std::path::Path;

use dflog::{Log, columns};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let log = Log::open(Path::new("flight.bin"))?;
    println!("{} records", log.index.len());

    // typed columns: column-major values plus each row's record index
    let att = columns::get_columns(&log, "ATT", &["TimeUS", "Roll", "Pitch"])?;
    let rows = att.rows as usize;
    let roll = &att.values[rows..2 * rows];
    println!("{rows} ATT rows, first roll {:?}", roll.first());

    // records one at a time, fields decoded on demand
    for record in log.records_of(&["MSG"]) {
        if let Some(text) = record.value("Message") {
            println!("{}", text.as_str().unwrap_or_default());
        }
    }

    // wall-clock time from the first GPS fix
    if let (Some(base), Some(&first_us)) = (log.time_base(), att.values.first()) {
        let utc_ms = base.wall_clock_unix_ms(first_us / 1000.0);
        println!("ATT starts at {utc_ms} ms UTC");
    }
    Ok(())
}
```

## What it covers

- **Scanning** by the format's own rules: a `FMT` record is accepted only
  when its length matches its fields, unknown message types are counted
  and skipped, and a truncated last record is dropped and flagged in the
  scan statistics.
- **Typed access**: every format character decodes, with the format's
  scaling applied to `c`, `C`, `e`, `E` and `L` fields. Files the autopilot
  stored in the log (`FILE` records) come back as bytes, not text, and
  `dflog::files::stored` puts each file together from its records.
- **Columns** as `f64`, `int16[32]` sample blocks for `a` fields, and
  filtering by instance (for example one IMU of several).
- **Units and multipliers** from the log's own `UNIT`, `MULT` and `FMTU`
  records, as metadata.
- **Time base**: UTC from the first GPS record with a 3D fix, each GPS
  type read through its own format.
- **Text conversion** to the `.log` form ground stations write.
- **Parquet export**, with the `parquet` feature: `dflog::parquet::export`
  writes one Snappy-compressed file per message type, or per instance
  value, each with the record index and, when the log has a time base, a
  UTC timestamp column, and returns the files written with their row counts.
- **Writing logs** for fixtures and tools, with `write::LogWriter`:

```rust
use dflog::Log;
use dflog::access::Value;
use dflog::write::LogWriter;

let mut writer = LogWriter::new();
writer.define(1, "TEMP", "Qf", &["TimeUS", "Temp"])?;
writer.record("TEMP", &[Value::U64(1_000_000), Value::F64(21.5)])?;

let log = Log::from_source(writer.into_bytes().into());
let record = log.records_of(&["TEMP"]).next().expect("one record");
assert_eq!(record.value("Temp"), Some(Value::F64(21.5)));
# Ok::<(), dflog::write::WriteError>(())
```

Every record, field value and timestamp of the SITL test corpus agrees with
pymavlink's `DFReader`, an independent reader of the same format; the
repository's CI checks that on every change.

## Features

- `mmap`: `Log::open_mapped` and `Source::map`, which memory-map a log
  file instead of reading it into memory. They are `unsafe`: the caller
  promises that the file stays unchanged and readable while the log is
  open. No program truncates or rewrites it, and its drive stays attached:
  a truncated file or a removed SD card ends the process at the next read,
  and a rewrite changes the log's bytes under it. `Log::open` reads the
  file and has no such condition. Without the feature the crate builds for
  targets without files to map, such as `wasm32-unknown-unknown`, and logs
  already in memory open through `Log::from_source` or `Log::from_bytes`.
- `parquet`: the `parquet` module. Off by default, because it pulls in the
  Arrow dependency tree; the module's documentation has an example.

The minimum supported Rust version is 1.100.

## Related

The `dflog-cli` crate installs a `dflog` command for inspecting, dumping
and converting logs. The repository also holds a C ABI and a Python
extension built on this crate.

## License

Licensed under either of the Apache License, Version 2.0, or the MIT
license, at your option.
