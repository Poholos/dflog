# A fleet of logs in one query

`fleet.py` exports each log to Parquet with the dflog command line, then
asks DuckDB one question across all of them: per log, how long VIBE
covers, the worst vibration, the clipping events and the errors raised.

```sh
cargo build --release -p dflog-cli --features parquet
pip install duckdb
python examples/fleet/fleet.py
```

With no arguments it takes the four SITL logs in `testdata` (two Copters,
a Plane and a Rover). Give it your own logs instead, here one folder per
vehicle:

```sh
python examples/fleet/fleet.py flights/*/*.BIN
```

The script expands the wildcard itself, so the same line works in
PowerShell. On Linux and macOS the case of `.BIN` matters, and ArduPilot
writes it in capitals.

A log is listed by its file name. Every vehicle numbers its own logs from
`00000001.BIN`, so where names clash the folders that differ go in front:
`copter7-00000001`. That works for whole SD cards too, copied into one
folder per vehicle: `flights/*/APM/LOGS/*.BIN`.

The Parquet files land in `target/fleet/<name>/`, one per message type;
`--out` picks another folder and `--dflog` another binary.

## How it works

- `dflog parquet <log> <folder> ERR,VIBE` writes `ERR.parquet` and
  `VIBE.parquet` for each log. A log without ERR simply has no errors;
  a log without VIBE stops the script with its name.
- DuckDB reads each file with `read_parquet`. The script adds the log's
  name as a `log` column and joins the files with `UNION ALL`, so a query
  sees one table per message type.
- Older firmware logs VIBE with one clip count per IMU in a single
  record. The script turns that into the current layout, so a fleet can
  mix firmware versions.
- The rest is SQL in `fleet.py`. The same pattern answers other fleet
  questions: add a message type to `TYPES`, a view of its files and a
  query.

DuckDB needs Python 3.11 or later.
