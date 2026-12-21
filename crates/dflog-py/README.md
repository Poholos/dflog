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

Against pymavlink's `DFReader` on two real flight logs, dflog opens the
file about twice as fast, iterates every message about 4 times faster, and
turns it into ATT columns about 6 times faster on one log and 13 times on
the other.

Reference results (2026-12-21, dflog 0.3.1, Windows 11, Python 3.14.7,
numpy 2.5.5, pymavlink 2.4.50, warm file cache, median of 3):

```
Real flight, ArduPlane 3.7.1, 59 MiB / 1.83M records
                                 pymavlink      dflog
open                                0.052s     0.025s     2.1x
iterate (all messages)              5.393s     1.400s     3.9x
columns (ATT, 59603 rows)           0.414s     0.033s    12.7x

Real flight, ArduPlane 4.6.2, 83 MiB / 1.93M records
open                                0.058s     0.031s     1.9x
iterate (all messages)              6.592s     1.621s     4.1x
columns (ATT, 23470 rows)           0.197s     0.034s     5.7x

Simulated, 248 MiB / 6.37M records
open                                0.467s     0.130s     3.6x
iterate (all messages)             19.755s     5.249s     3.8x
columns (ATT, 39200 rows)           2.345s     0.140s    16.8x

Simulated, 62 MiB / 1.59M records
open                                0.124s     0.034s     3.6x
iterate (all messages)              4.986s     1.040s     4.8x
columns (ATT, 9800 rows)            0.579s     0.032s    18.0x
```

Each table is from the last of three runs. Over the three, the ratios
ranged as follows:

| | open | iterate | columns |
|---|---|---|---|
| Real, 59 MiB | 2.1x to 2.5x | 3.9x to 4.1x | 12.7x to 13.7x |
| Real, 83 MiB | 1.9x to 2.0x | 3.9x to 4.1x | 5.7x to 5.8x |
| Simulated, 248 MiB | 3.5x to 4.4x | 3.8x to 4.8x | 15.8x to 16.8x |
| Simulated, 62 MiB | 3.4x to 3.8x | 4.8x to 4.9x | 16.5x to 18.2x |

The columns ratio depends on the log. pymavlink's time grows with the
number of rows it decodes in Python, while most of dflog's goes into
opening the file. So of the two real logs, the one with more ATT rows
shows the larger gain. The simulated logs gain more for another reason,
explained below.

In the repository, `crates/dflog-py/benchmark/bench_vs_pymavlink.py
<log.bin> [runs]` times both libraries on the same log (median of several
runs; single samples mislead): `open` (construct the reader), `iterate`
(decode every message), and `columns` (log file to ATT TimeUS/Roll/Pitch
numpy arrays, end to end - the idiomatic recv_match loop for pymavlink,
the columnar API for dflog). It also reports whether the column values
are equal; they were in every run.

The real logs are not in the repository. Both are published under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/):

- 59 MiB: `2017-09-06 11-15-11.bin`, in
  [UnATRaP flight 2017-09-06](https://doi.org/10.17632/793yyxf8zk.1) by
  George Zogopoulos-Papaliakos. SHA-256
  `87258ea313b4f9b46d41a8932affe9dd831db8fa3917d7321929757342b8013e`.
- 83 MiB: `test_flight01.BIN`, from `flight01.zip` in the
  [PinPoint validation dataset](https://doi.org/10.5281/zenodo.25497888) by
  Luis Izquierdo-Mesa. SHA-256
  `c78b5c5b885d78d9002849801be24a22d202a1b974c4f887c0bf45a6742bf8f1`.

`crates/dflog-py/tests/oracle_pymavlink.py` compares them with pymavlink:
all 17.1 million and 23.2 million field values are equal, and every
timestamp agrees to within a millisecond.

The simulated logs are the SITL corpus log concatenated to size, so they
repeat its startup records: the 62 MiB one holds 9,550 FMT and 68,650 PARM
records, where the real logs hold 102 and 712, and 194 and 1,574.
pymavlink handles those in Python, and its `recv_match` decodes every PARM
record whatever type is asked for. That raises the open and columns ratios
above what a real log gives, so the real logs are the better guide.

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
