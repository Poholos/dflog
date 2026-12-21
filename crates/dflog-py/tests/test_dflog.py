"""Functional tests for the dflog Python module against the SITL corpus.

Run via crates/dflog-py/run-tests.bat (builds the module, stages it as
dflog.pyd on sys.path, runs this file). Plain asserts - no pytest dependency.
"""
import sys
from pathlib import Path

import numpy as np

import dflog
import synthetic

CORPUS = Path(__file__).resolve().parents[3] / "testdata"


def test_open_and_types():
    log = dflog.Log(str(CORPUS / "copter.bin"))
    assert len(log) == 31866, len(log)  # complete records; the log ends mid-record
    assert log.types["ATT"] > 0
    assert "GPS" in log.types
    repr(log)


def test_format_metadata():
    log = dflog.Log(str(CORPUS / "copter.bin"))
    fmt = log.format("GPS")
    assert fmt["name"] == "GPS"
    fields = {f["name"]: f for f in fmt["fields"]}
    lat = fields["Lat"]
    assert lat["type"] == "L", lat
    assert lat["unit"] == "deglatitude"
    assert lat["multiplier"] == np.float32(1e-7)  # logged through a float cast
    assert log.formats()["ATT"]["name"] == "ATT"
    try:
        log.format("NOPE")
        raise AssertionError("expected KeyError")
    except KeyError:
        pass


def test_columns_numpy():
    log = dflog.Log(str(CORPUS / "copter.bin"))
    cols = log.columns("ATT", ["TimeUS", "Roll", "Pitch"])
    assert set(cols) == {"lineno", "TimeUS", "Roll", "Pitch"}
    n = len(cols["lineno"])
    assert n == log.types["ATT"]
    assert cols["lineno"].dtype == np.int64
    for name in ("TimeUS", "Roll", "Pitch"):
        assert cols[name].dtype == np.float64
        assert len(cols[name]) == n
    assert np.all(np.diff(cols["TimeUS"]) >= 0)  # board time is monotonic
    try:
        log.columns("ATT", ["NoSuchField"])
        raise AssertionError("expected KeyError")
    except KeyError:
        pass


def test_array_column():
    log = dflog.Log(str(CORPUS / "copter-isbd.bin"))
    linenos, samples = log.array_column("ISBD", "x")
    assert samples.dtype == np.int16
    assert samples.shape == (len(linenos), 32), samples.shape
    assert len(linenos) > 0


def test_messages_iteration():
    log = dflog.Log(str(CORPUS / "copter.bin"))
    cols = log.columns("ATT", ["Roll"])

    rolls = []
    for m in log.messages(types=["ATT"]):
        assert m.type == "ATT"
        assert m.time_us is not None
        assert "Roll" in m
        rolls.append(m["Roll"])
    assert rolls == list(cols["Roll"])  # iterator agrees with columnar path

    first = next(iter(log.messages(types=["MSG"])))
    assert isinstance(first["Message"], str) and first["Message"].startswith("ArduCopter")
    assert sorted(first.keys()) == sorted(first.to_dict().keys())
    try:
        first["NoSuchField"]
        raise AssertionError("expected KeyError")
    except KeyError:
        pass
    repr(first)


def test_instance_filtering():
    log = dflog.Log(str(CORPUS / "copter.bin"))

    assert log.instance_field("IMU") == "I"
    assert log.instance_field("ATT") is None
    assert log.instances("IMU") == [0, 1]  # SITL simulates two IMUs
    assert log.instances("ATT") == []
    try:
        log.instances("NOPE")
        raise AssertionError("expected KeyError")
    except KeyError:
        pass

    both = log.columns("IMU", ["I", "GyrX"])
    parts = [log.columns("IMU", ["I", "GyrX"], instance=i) for i in (0, 1)]
    assert sum(len(p["lineno"]) for p in parts) == len(both["lineno"])
    for i, p in enumerate(parts):
        assert np.all(p["I"] == i)
    merged = np.sort(np.concatenate([p["lineno"] for p in parts]))
    assert np.array_equal(merged, both["lineno"])

    try:
        log.columns("ATT", ["Roll"], instance=0)
        raise AssertionError("expected ValueError")
    except ValueError:
        pass


def test_time_base():
    log = dflog.Log(str(CORPUS / "copter.bin"))
    base = log.time_base()
    assert base is not None
    assert base.gps_start_unix_ms > 1_577_836_800_000  # after 2020-01-01 UTC
    assert base.wall_clock_unix_ms(base.ms_offset) == base.gps_start_unix_ms
    repr(base)


def test_from_bytes_and_empty():
    data = (CORPUS / "copter.bin").read_bytes()
    log = dflog.Log.from_bytes(data)
    assert len(log) == 31866

    empty = dflog.Log.from_bytes(b"")
    assert len(empty) == 0
    assert empty.types == {}
    assert empty.time_base() is None

    try:
        dflog.Log(str(CORPUS / "no-such-file.bin"))
        raise AssertionError("expected OSError")
    except OSError:
        pass


def test_file_data_is_bytes():
    log = dflog.Log.from_bytes(synthetic.file_log())
    assert log.types == {"FMT": 2, "FILE": 4}
    messages = list(log.messages(types=["FILE"]))

    # every record gives its 64 bytes as logged, zeros and high bytes kept
    for m in messages:
        assert isinstance(m["Data"], bytes) and len(m["Data"]) == 64
        assert isinstance(m["FileName"], str)
    assert messages[0]["Data"] == synthetic.BINARY_FILE[:64]
    assert messages[2]["Length"] == 150 - 128
    assert messages[2]["Data"][22:] == bytes(64 - 22)

    # so a stored file reads back whole, binary or text
    assert synthetic.stored_file(messages, "@SYS/blob.bin") == synthetic.BINARY_FILE
    assert synthetic.stored_file(messages, "@SYS/uarts.txt") == synthetic.TEXT_FILE


def main():
    tests = [v for k, v in sorted(globals().items()) if k.startswith("test_")]
    for test in tests:
        test()
        print(f"PASS {test.__name__}")
    print(f"{len(tests)} tests passed (dflog {dflog.__version__})")


if __name__ == "__main__":
    sys.exit(main())
