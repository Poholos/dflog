"""One query across a fleet of logs, through Parquet and DuckDB.

    cargo build --release -p dflog-cli --features parquet
    pip install duckdb
    python examples/fleet/fleet.py [LOG.bin ...]

The dflog command line exports each log to target/fleet/<name>/, one file
per message type. DuckDB then reads every log's files of a type as one
table, with the log's name as a column. With no logs given it takes the
four SITL logs in testdata.
"""

import argparse
import glob
import subprocess
import sys
from collections import defaultdict
from itertools import zip_longest
from pathlib import Path

import duckdb

ROOT = Path(__file__).resolve().parents[2]
TYPES = ["ERR", "VIBE"]

# The columns the query reads. Older firmware logs one VIBE record for
# all IMUs, with a clip count for each; it becomes a row per IMU here.
ERR = "Subsys, ECode"
VIBE = "TimeUS, VibeX, VibeY, VibeZ, IMU, Clip"
VIBE_OLD = (
    "TimeUS, VibeX, VibeY, VibeZ, "
    "unnest([0, 1, 2]) AS IMU, unnest([Clip0, Clip1, Clip2]) AS Clip"
)

# One row per log: how long VIBE covers, the worst vibration on any axis
# of any IMU, the clipping events and the errors raised.
#
# Clip counts up from boot per IMU, so its rise within the log is the
# clipping the log saw; a log that starts at arming begins above zero.
#
# ERR: for most subsystems ECode 0 marks an error as cleared and anything
# else raises one. Two subsystems use ECode as a value instead: for the
# flight mode (Subsys 10) it is the mode that could not be entered, so
# every row is an error; for the EKF primary (Subsys 24) it is the core
# that took over, a change rather than an error, so those rows are left
# out.
SUMMARY = """
WITH vibe AS (
    SELECT log,
           (max(TimeUS) - min(TimeUS)) / 1e6 AS seconds,
           max(greatest(VibeX, VibeY, VibeZ)) AS worst_vibe
    FROM vibe_files
    GROUP BY log
),
clips AS (
    SELECT log, sum(clip) AS clips
    FROM (
        SELECT log, IMU, max(Clip) - min(Clip) AS clip
        FROM vibe_files
        GROUP BY log, IMU
    )
    GROUP BY log
),
errors AS (
    SELECT log,
           count(*) FILTER (WHERE Subsys = 10 OR (Subsys <> 24 AND ECode <> 0))
               AS errors
    FROM err_files
    GROUP BY log
)
SELECT log,
       round(seconds, 1) AS seconds,
       round(worst_vibe, 3) AS worst_vibe,
       coalesce(clips, 0) AS clips,
       coalesce(errors, 0) AS errors
FROM vibe
LEFT JOIN clips USING (log)
LEFT JOIN errors USING (log)
ORDER BY worst_vibe DESC, log
"""


def quoted(text):
    """A string as a SQL literal."""
    return "'" + str(text).replace("'", "''") + "'"


def table(path):
    """One Parquet file as a SQL table. DuckDB reads the path as a pattern,
    hence the escape: `flight[1]` would match `flight1`. Without the option
    it would make a column of any `key=value` folder in the path."""
    pattern = glob.escape(path.as_posix())
    return f"read_parquet({quoted(pattern)}, hive_partitioning = false)"


def vibe_columns(con, name, path):
    """What to select from a log's VIBE file, by the layout it has."""
    has = set(con.sql(f"SELECT * FROM {table(path)}").columns)
    if {"IMU", "Clip"} <= has:
        return VIBE
    if {"Clip0", "Clip1", "Clip2"} <= has:
        return VIBE_OLD
    sys.exit(f"{name}: VIBE has neither IMU and Clip nor Clip0 to Clip2")


def view(con, name, selects):
    """The logs' SELECTs as one view."""
    con.sql(f"CREATE VIEW {name} AS " + " UNION ALL ".join(selects))


def dflog(exe, *args):
    """Run the dflog command line and return its output, or stop with its
    error message."""
    # dflog writes UTF-8 whatever the console's code page
    done = subprocess.run(
        [str(exe), *map(str, args)],
        capture_output=True,
        encoding="utf-8",
        errors="replace",
    )
    if done.returncode != 0:
        sys.exit(done.stderr.strip())
    return done.stdout


def types_in(exe, log):
    """The message types a log holds records of, from `dflog info`'s table
    (id, count, len, format, name)."""
    types = set()
    for line in dflog(exe, "info", log).splitlines():
        cells = line.split()
        if len(cells) == 5 and cells[0].isdigit() and int(cells[1]) > 0:
            types.add(cells[4])
    return types


def print_table(columns, rows):
    """Plain columns: DuckDB's own show() draws boxes, which fail on Windows
    when the output is redirected and Python writes the code page."""
    cells = [columns] + [[str(v) for v in row] for row in rows]
    widths = [max(len(row[i]) for row in cells) for i in range(len(columns))]
    for row in cells:
        print("  ".join(c.ljust(w) if i == 0 else c.rjust(w)
                        for i, (c, w) in enumerate(zip(row, widths))))


def expand(patterns):
    """Log paths from the arguments, wildcards expanded here because
    PowerShell and cmd pass them through as typed."""
    logs = []
    for pattern in patterns:
        # a file can have brackets in its name
        if glob.has_magic(pattern) and not Path(pattern).exists():
            matches = sorted(glob.glob(pattern))
            if not matches:
                sys.exit(f"no logs match {pattern}")
            logs.extend(Path(m) for m in matches)
        else:
            logs.append(Path(pattern))
    return logs


def names_of(logs):
    """A name for each log: its file name. Every vehicle numbers its own
    logs from 1, so logs that share one get the folders that tell them
    apart in front: v1/APM/LOGS/00000001.BIN and the same under v2 become
    v1-00000001 and v2-00000001. Names are compared without case, as
    Windows and macOS compare the folders made from them."""
    sharing = defaultdict(list)
    for i, log in enumerate(logs):
        sharing[log.stem.casefold()].append(i)
    names = [log.stem for log in logs]
    for group in sharing.values():
        # without the drive or root, which cannot be part of a name
        folders = [logs[i].resolve().parent.parts[1:] for i in group]
        levels = [
            level for level in zip_longest(*folders, fillvalue="")
            if len({part.casefold() for part in level}) > 1
        ]
        for i, *parts in zip(group, *levels):
            names[i] = "-".join([part for part in parts if part] + [names[i]])
    seen = {}
    for log, name in zip(logs, names):
        other = seen.setdefault(name.casefold(), log)
        if other is not log:
            sys.exit(f"{other} and {log} would both be named {name}")
    return names


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("logs", nargs="*", help="defaults to testdata/*.bin")
    built = "dflog.exe" if sys.platform == "win32" else "dflog"
    built = ROOT / "target" / "release" / built
    parser.add_argument("--dflog", type=Path, default=built)
    parser.add_argument("--out", type=Path, default=ROOT / "target" / "fleet")
    args = parser.parse_args()
    # redirected output on Windows may not have every letter of a log's name
    sys.stdout.reconfigure(errors="replace")

    # absolute, or a bare name would be looked up on PATH
    exe = args.dflog.resolve()
    if not exe.is_file():
        sys.exit(
            f"no dflog at {exe}; build it with "
            "`cargo build --release -p dflog-cli --features parquet` or pass --dflog"
        )

    logs = expand(args.logs) or sorted((ROOT / "testdata").glob("*.bin"))
    if not logs:
        sys.exit("no logs given, and none in testdata")
    names = names_of(logs)

    folders = [args.out / name for name in names]
    for log, folder in zip(logs, folders):
        # a type this log lacks must not linger from a past run
        for kind in TYPES:
            (folder / f"{kind}.parquet").unlink(missing_ok=True)
        # dflog parquet refuses a type the log lacks, so ask which it has
        has = types_in(exe, log)
        present = [kind for kind in TYPES if kind in has]
        if present:
            dflog(exe, "parquet", log, folder, ",".join(present))

    con = duckdb.connect()
    vibe = []
    # no rows, so that a fleet without a single ERR still has the view
    err = ["SELECT '' AS log, 0 AS Subsys, 0 AS ECode WHERE false"]
    missing = []
    for name, folder in zip(names, folders):
        log = f"SELECT {quoted(name)} AS log"
        path = folder / "VIBE.parquet"
        if path.exists():
            vibe.append(f"{log}, {vibe_columns(con, name, path)} FROM {table(path)}")
        else:
            missing.append(name)
        path = folder / "ERR.parquet"
        if path.exists():
            err.append(f"{log}, {ERR} FROM {table(path)}")
    if missing:
        sys.exit(f"no VIBE records in: {', '.join(missing)}")

    view(con, "vibe_files", vibe)
    view(con, "err_files", err)
    summary = con.sql(SUMMARY)
    print_table(summary.columns, summary.fetchall())


if __name__ == "__main__":
    main()
