# testdata

SITL logs used by the tests of every crate (dflog, dflog-cli with
`--features parquet`, dflog-py) and as fuzz seeds. Each was produced by
ArduPilot's SITL simulator, so no real vehicle or person is recorded:

- `copter.bin`, `plane.bin`, `rover.bin` - one short simulated mission per
  vehicle type.
- `copter-isbd.bin` - Copter with IMU batch sampling on, for the `ISBH` and
  `ISBD` array columns.

Several tests pin exact values from these files (record counts, `GPS.Lat`
units, `MSG` text). Regenerating a log means updating those pins in the
same change.
