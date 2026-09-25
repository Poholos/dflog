# testdata

SITL logs used by the tests of every crate (dflog, dflog-cli with
`--features parquet`, dflog-py) and as fuzz seeds. Each was produced by
ArduPilot's SITL simulator, so no real vehicle or person is recorded:

- `copter.bin`, `plane.bin`, `rover.bin` - one short simulated mission per
  vehicle type.
- `copter-isbd.bin` - Copter with IMU batch sampling on, for the `ISBH` and
  `ISBD` array columns.

Several tests pin exact values from these files (record counts, time
bases, `GPS.Lat` units, `MSG` text). The pymavlink oracle
(`crates/dflog-py/tests/oracle_pymavlink.py`) confirms every record, field
value and timestamp of these logs against an independent reader, so the
pins are what the format says, not what dflog happens to produce.
Regenerating a log means updating those pins in the same change and
rerunning the oracle.
