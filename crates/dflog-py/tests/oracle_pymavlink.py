"""Cross-check dflog against pymavlink's DFReader, message by message.

Usage: python oracle_pymavlink.py [log.bin ...]
(default: the SITL corpus, then a small log of FILE records built by hand)

DFReader is an independent implementation of the same format, so agreement
on every record, every field value and every timestamp is strong evidence
that both read the format as written. Compared per log:

- the message sequence: same count, same type at every position
- every field of every message: exact equality for numbers and strings,
  element-wise for `a` arrays (DFReader divides scaled fields by 100 or
  1e7 as dflog does, so scaled values compare exactly too), and bytes for
  FILE.Data, the one string field both readers leave undecoded
- the columnar path: dflog's numpy columns equal the per-message values
- timestamps: dflog's time base applied to each message's TimeUS agrees
  with DFReader's per-message timestamp to within a millisecond, the
  resolution of dflog's board-time offset

One known asymmetry: DFReader takes its time base from the first GPS
record with a nonzero week and ignores Status, while dflog requires a 3D
fix. The two coincide on the corpus; on a log whose first nonzero-week GPS
record has no fix, the timestamps would differ and this script would say
so. That is a difference to look at, not an oracle fault.

Needs numpy, pymavlink and the dflog extension module on sys.path; the
run-tests scripts stage the module and run this when pymavlink imports.
Exit status 1 on any disagreement, with the first differences listed.
"""
import math
import sys
import tempfile
from collections import Counter
from pathlib import Path

import numpy as np
from pymavlink import DFReader

import dflog
import synthetic

CORPUS = Path(__file__).resolve().parents[3] / "testdata"
DEFAULT_LOGS = ["copter.bin", "plane.bin", "rover.bin", "copter-isbd.bin"]
# dflog expresses the board-time offset in whole milliseconds
TIME_TOLERANCE_S = 1.001e-3
MAX_REPORTED = 20


def same_value(ref, ours):
    if isinstance(ref, float) or isinstance(ours, float):
        if isinstance(ref, str) or isinstance(ours, str):
            return False
        return (math.isnan(ref) and math.isnan(ours)) or ref == ours
    if isinstance(ref, (str, bytes)):
        # a str never equals bytes, so the type is compared too
        return ref == ours
    if hasattr(ref, "tolist"):  # array.array for 'a' fields
        return list(ref) == list(np.asarray(ours).ravel())
    return ref == ours


def read_all(ref):
    messages = []
    while True:
        m = ref.recv_msg()
        if m is None:
            return messages
        messages.append(m)


def check_log(path):
    problems = []

    def problem(text):
        if len(problems) < MAX_REPORTED:
            problems.append(text)
        elif len(problems) == MAX_REPORTED:
            problems.append("... more differences not listed")

    ref = DFReader.DFReader_binary(str(path))
    ours = dflog.Log(str(path))
    ref_msgs = read_all(ref)
    # DFReader keeps the file mapped; on Windows that would stop the
    # scratch log from being deleted
    ref.close()
    our_msgs = list(ours.messages())

    # the message sequence
    if len(ref_msgs) != len(our_msgs):
        problem(f"message count: DFReader {len(ref_msgs)}, dflog {len(our_msgs)}")
    if len(our_msgs) != len(ours):
        problem(f"dflog iterates {len(our_msgs)} of its {len(ours)} indexed records")
    ref_counts = Counter(m.get_type() for m in ref_msgs)
    if dict(ref_counts) != dict(ours.types):
        for name in sorted(set(ref_counts) | set(ours.types)):
            if ref_counts.get(name, 0) != ours.types.get(name, 0):
                problem(f"{name} count: DFReader {ref_counts.get(name, 0)}, dflog {ours.types.get(name, 0)}")

    # every field of every message, plus the timestamp
    base = ours.time_base()
    fields_compared = 0
    timestamps_compared = 0
    for m_ref, m_ours in zip(ref_msgs, our_msgs):
        name = m_ref.get_type()
        if name != m_ours.type:
            problem(f"lineno {m_ours.lineno}: DFReader {name}, dflog {m_ours.type}")
            break
        for field in m_ref._fieldnames:
            ref_v = getattr(m_ref, field)
            if field not in m_ours:
                problem(f"{name}.{field} missing from dflog message {m_ours.lineno}")
                continue
            our_v = m_ours[field]
            fields_compared += 1
            if not same_value(ref_v, our_v):
                problem(f"{name}.{field} at lineno {m_ours.lineno}: DFReader {ref_v!r}, dflog {our_v!r}")
        if base is not None and m_ours.time_us is not None and m_ref._fieldnames[:1] == ["TimeUS"]:
            our_ts = base.wall_clock_unix_ms(m_ours.time_us / 1000.0) / 1000.0
            timestamps_compared += 1
            if abs(our_ts - m_ref._timestamp) > TIME_TOLERANCE_S:
                problem(f"{name} at lineno {m_ours.lineno}: timestamp DFReader {m_ref._timestamp:.6f}, dflog {our_ts:.6f}")

    # the columnar path against the per-message values
    columns_compared = 0
    for name in sorted(ours.types):
        fmt = ours.format(name)
        numeric = [f["name"] for f in fmt["fields"] if f["type"] not in "nNZa"]
        if not numeric:
            continue
        cols = ours.columns(name, numeric)
        per_type = [m for m in ref_msgs if m.get_type() == name]
        if len(cols["lineno"]) != len(per_type):
            problem(f"{name} columns: {len(cols['lineno'])} rows, DFReader {len(per_type)} messages")
            continue
        for field in numeric:
            expected = np.array([getattr(m, field) for m in per_type], dtype=np.float64)
            columns_compared += 1
            if not np.array_equal(cols[field], expected, equal_nan=True):
                bad = np.flatnonzero(~np.isclose(cols[field], expected, rtol=0, atol=0, equal_nan=True))
                at = int(bad[0]) if len(bad) else 0
                problem(f"{name}.{field} column row {at}: DFReader {expected[at]!r}, dflog {cols[field][at]!r}")

    summary = (
        f"{path.name}: {len(our_msgs)} messages, {fields_compared} field values, "
        f"{columns_compared} columns, {timestamps_compared} timestamps"
    )
    return summary, problems


def main(argv):
    paths = [Path(a) for a in argv[1:]]
    with tempfile.TemporaryDirectory() as scratch:
        if not paths:
            # the corpus has no FILE records: ArduPilot stores files in the
            # log when the vehicle arms, and these vehicles never did
            files = Path(scratch) / "files.bin"
            files.write_bytes(synthetic.file_log())
            paths = [CORPUS / name for name in DEFAULT_LOGS] + [files]
        return compare(paths)


def compare(paths):
    failed = False
    for path in paths:
        summary, problems = check_log(path)
        if problems:
            failed = True
            print(f"DIFFER {summary}")
            for text in problems:
                print(f"  {text}")
        else:
            print(f"AGREE  {summary}")
    print(f"DFReader oracle: {'differences found' if failed else 'dflog agrees with DFReader'}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
