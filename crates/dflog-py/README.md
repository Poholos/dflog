# dflog

Fast reader for ArduPilot dataflash (`.bin`) logs, backed by the Rust
[dflog](https://github.com/Poholos/dflog) crate. Field data comes back as
numpy arrays, and a message iterator in the style of pymavlink's
`DFReader` eases migration.

```
pip install dflog
```

Wheels cover Linux (x86-64 and 64-bit Arm, glibc 2.28 or later),
Windows x86-64 and macOS on Apple silicon, for CPython 3.9 and later.
numpy is the only dependency. Elsewhere pip builds from the source
distribution, which needs Rust 1.100 or later.

## Example

```python
import dflog

log = dflog.Log("flight.bin")
log.types                                # {"ATT": 196, "GPS": 62, ...}
log.format("GPS")                        # fields, format chars, units, multipliers

cols = log.columns("ATT", ["TimeUS", "Roll"])   # dict of numpy float64 arrays
linenos, samples = log.array_column("ISBD", "x") # int16 sample blocks, rows x 32

log.instances("IMU")                     # [0, 1] - distinct instance values
log.instance_field("IMU")                # "I" (the '#'-unit field), None if none
gyr1 = log.columns("IMU", ["TimeUS", "GyrX"], instance=1)  # one IMU only

for m in log.messages(types=["ATT", "GPS"]):     # DFReader-ish records
    m["Roll"], m.type, m.lineno, m.time_us

base = log.time_base()                   # GPS wall-clock correlation, or None
base.wall_clock_unix_ms(m.time_us / 1000)
```

`dflog.Log(path)` reads the whole file into memory: the object holds the
log's size, and the file can change or go away afterwards without harm.

Values decode exactly as the Rust library decodes them: format-char
scaling on `c/C/e/E/L` fields, plain trimmed strings, raw mode numbers.
One string field is not text: `Data` in a `FILE` message is a piece of a
file the autopilot stored in the log, and comes back as `bytes`, all 64 of
them; `Length` says how many belong to the file.
Units and multipliers from the log's own UNIT/MULT/FMTU records are
exposed as metadata (`format()`), never applied — multiplier factors are
exactly what the autopilot logged (it writes them through a float cast,
so expect `np.float32(1e-7)`, not `1e-7`).

## Speed

Against pymavlink's `DFReader` on a real 59 MiB flight log, dflog opens it
about twice as fast, iterates every message about 4 times faster, and
turns it into ATT columns about 12 times faster.

Reference results (dflog 0.3.0, Windows 11, Python 3.14.7, numpy 2.5.5,
pymavlink 2.4.50, warm file cache, median of 3):

```
Real flight, 59 MiB / 1.83M records (2026-12-21)
                                 pymavlink      dflog
open                                0.055s     0.024s     2.3x
iterate (all messages)              5.022s     1.193s     4.2x
columns (ATT, 59603 rows)           0.393s     0.033s    12.0x

Simulated, 248 MiB / 6.37M records (2026-12-20)
open                                 0.45s      0.12s     3.7x
iterate (all messages)              19.78s      4.13s     4.8x
columns (ATT, 39200 rows)            2.28s      0.14s    16.8x

Simulated, 62 MiB / 1.59M records (2026-12-20)
open                                 0.12s      0.03s     3.8x
iterate (all messages)               4.94s      1.03s     4.8x
columns (ATT, 9800 rows)             0.57s      0.03s    17.1x
```

Each table is from the last run. Over three runs, the ratios ranged as
follows. The 62 MiB log had only two runs, so it is left out:

| | open | iterate | columns |
|---|---|---|---|
| Real, 59 MiB | 2.1x to 2.3x | 3.9x to 4.2x | 12.0x to 12.8x |
| Simulated, 248 MiB | 3.7x to 3.9x | 4.8x to 5.8x | 15.5x to 16.8x |

In the repository, `crates/dflog-py/benchmark/bench_vs_pymavlink.py
<log.bin> [runs]` times both libraries on the same log (median of several
runs; single samples mislead): `open` (construct the reader), `iterate`
(decode every message), and `columns` (log file to ATT TimeUS/Roll/Pitch
numpy arrays, end to end - the idiomatic recv_match loop for pymavlink,
the columnar API for dflog). It also reports whether the column values
are equal; they were in every run.

The real log is `2017-09-06 11-15-11.bin`, from ArduPlane 3.7.1, in
[UnATRaP flight 2017-09-06](https://doi.org/10.17632/793yyxf8zk.1) by
George Zogopoulos-Papaliakos,
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). It is not in
the repository. Its SHA-256 is
`87258ea313b4f9b46d41a8932affe9dd831db8fa3917d7321929757342b8013e`.
`crates/dflog-py/tests/oracle_pymavlink.py` compares it with pymavlink: all
17.1 million field values are equal, and every timestamp agrees to within
a millisecond.

The simulated logs are the SITL corpus log concatenated to size, so they
repeat its startup records: the 62 MiB one holds 9,550 FMT and 68,650 PARM
records, where the real log holds 102 and 712. pymavlink handles those in
Python, and its `recv_match` decodes every PARM record whatever type is
asked for. That raises the open and columns ratios above what a real log
gives, so the real log is the better guide.

To build such a log, cut each copy at a record boundary first - copter.bin
ends in a truncated record, and a partial record at a seam desyncs
DFReader for ~73 bytes per seam (dflog resyncs silently; the byte-wise
"bad header" walk also skews DFReader's numbers).

## Building and testing

From `crates/dflog-py` in a checkout of the repository. A local test run
needs Python 3.9+ with numpy, and no pip install:

```
run-tests.bat        # Windows
sh run-tests.sh      # Linux, macOS
```

It builds the abi3 cdylib with cargo, stages it as `dflog.pyd` (`dflog.so`)
on `sys.path`, and runs `tests/test_dflog.py` against the SITL corpus in
`testdata`. When pymavlink is installed it then runs
`tests/oracle_pymavlink.py`, which reads the same logs, and a small
hand-built one with `FILE` records, with pymavlink's `DFReader` and
requires every message, field value, column and timestamp to agree; CI
installs pymavlink and runs both.

Wheels are built with [maturin](https://github.com/PyO3/maturin)
(`pip install "maturin>=1.15,<2"`, then `maturin build --release`). The
crate is not in the workspace's `default-members`, so plain
`cargo build`/`cargo test` at the workspace root never require a Python
toolchain.

## License

MIT OR Apache-2.0, at your option.
