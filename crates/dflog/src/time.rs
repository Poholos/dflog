//! Wall-clock time correlation for dataflash logs: a UTC base from the first
//! qualifying GPS record, so board-time fields (TimeUS/TimeMS) map to real
//! timestamps.
//!
//! A GPS record carries the receiver's time as a GPS week number (`GWk`, or
//! `Week` in older logs) and milliseconds into that week (`GMS`, or `TimeMS`
//! in older logs), and its fix quality as `Status` (3 and above is a 3D fix).
//! The same record's board time, `TimeUS` in microseconds or the older `T`
//! in milliseconds, is the point the base corresponds to.
//!
//! A record qualifies when its `Status` is a 3D fix or it has no `Status`
//! field, its week is positive, its milliseconds fall inside a week, and it
//! has a board-time field. `GPS`, `GPS2` and `GPSB` records all count, each
//! read through its own format, and every one is examined until one
//! qualifies.
//!
//! Leap seconds come from the log's own GPS date (historical table) rather
//! than the host's current date, so an old log converts the same way years
//! later. Equal for every log recorded since 2017.

use crate::Log;
use crate::access::Record;

/// GPS->UTC leap second table: (gps week the count became effective, count).
/// GPS time began 1980-01-06 already 0 ahead; entries are cumulative.
const LEAP_TABLE: &[(i64, i64)] = &[
    (77, 1),    // 1981-07
    (129, 2),   // 1982-07
    (181, 3),   // 1983-07
    (286, 4),   // 1985-07
    (416, 5),   // 1988-01
    (521, 6),   // 1990-01
    (573, 7),   // 1991-01
    (651, 8),   // 1992-07
    (703, 9),   // 1993-07
    (755, 10),  // 1994-07
    (834, 11),  // 1996-01
    (912, 12),  // 1997-07
    (990, 13),  // 1999-01
    (1356, 14), // 2006-01
    (1512, 15), // 2009-01
    (1695, 16), // 2012-07
    (1851, 17), // 2015-07
    (1930, 18), // 2017-01
];

fn leap_seconds_for_week(week: i64) -> i64 {
    let mut leap = 0;
    for &(effective_week, count) in LEAP_TABLE {
        if week >= effective_week {
            leap = count;
        }
    }
    leap
}

/// unix epoch milliseconds of the GPS epoch 1980-01-06 00:00:00 UTC
const GPS_EPOCH_UNIX_MS: i64 = 315_964_800_000;
const WEEK_MS: i64 = 7 * 86_400_000;
/// the first `Status` value that is a 3D fix
const FIX_3D: f64 = 3.0;

/// the established correlation: a UTC base plus the board-time offset it
/// corresponds to
#[derive(Debug, Clone, Copy, PartialEq)]
#[expect(
    clippy::exhaustive_structs,
    reason = "a UTC base and a board-time offset say all there is; callers build it by its fields"
)]
pub struct TimeBase {
    /// unix ms (UTC) of the correlation point
    pub gps_start_unix_ms: i64,
    /// board milliseconds at that point
    pub ms_offset: i64,
}

impl TimeBase {
    /// board milliseconds -> unix ms (UTC)
    pub fn wall_clock_unix_ms(&self, board_ms: f64) -> f64 {
        self.gps_start_unix_ms as f64 + (board_ms - self.ms_offset as f64)
    }

    /// The correlation one GPS record establishes, through its own format;
    /// None when its `Status` is present and below a 3D fix, its GPS time is
    /// unusable or it has no board time.
    fn from_gps_record(record: &Record) -> Option<TimeBase> {
        let field = |names: &[&str]| {
            names
                .iter()
                .find_map(|name| record.value(name))
                .and_then(|v| v.as_f64())
        };

        if field(&["Status"]).is_some_and(|status| status < FIX_3D) {
            return None;
        }
        let week = field(&["GWk", "Week"])? as i64;
        let week_ms = field(&["GMS", "TimeMS"])? as i64;
        if week <= 0 || !(0..WEEK_MS).contains(&week_ms) {
            return None;
        }

        // board time in whole milliseconds, as the base is expressed
        let ms_offset = if let Some(us) = field(&["TimeUS"]) {
            us as i64 / 1000
        } else {
            field(&["T"])? as i64
        };

        let leap = leap_seconds_for_week(week);
        Some(TimeBase {
            gps_start_unix_ms: GPS_EPOCH_UNIX_MS + week * WEEK_MS + week_ms - leap * 1000,
            ms_offset,
        })
    }
}

impl Log {
    /// Establish the wall-clock correlation from the first qualifying GPS
    /// record (GPS, GPS2 or GPSB, in log order; see the module docs). None
    /// when no record qualifies.
    pub fn time_base(&self) -> Option<TimeBase> {
        self.records_of(&["GPS", "GPS2", "GPSB"])
            .find_map(|record| TimeBase::from_gps_record(&record))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{concat, fmt, record};
    use std::path::PathBuf;

    fn corpus(name: &str) -> Log {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata")
            .join(name);
        Log::open(&path).expect("corpus log")
    }

    /// GPS week 2300 at 1000 ms into the week, 18 leap seconds behind UTC
    const WEEK: u16 = 2300;
    const WEEK_MS_IN: u32 = 1000;
    const EXPECTED_UNIX_MS: i64 = GPS_EPOCH_UNIX_MS + 2300 * WEEK_MS + 1000 - 18_000;

    /// the current GPS layout: TimeUS,I,Status,GMS,GWk (the trailing fields
    /// do not matter here)
    fn gps(id: u8, time_us: u64, status: u8, week_ms: u32, week: u16) -> Vec<u8> {
        record(
            id,
            &concat(&[
                time_us.to_le_bytes().to_vec(),
                vec![0, status],
                week_ms.to_le_bytes().to_vec(),
                week.to_le_bytes().to_vec(),
            ]),
        )
    }

    fn gps_fmt(id: u8, name: &str) -> Vec<u8> {
        fmt(id, name, "QBBIH", "TimeUS,I,Status,GMS,GWk")
    }

    #[test]
    fn leap_table_boundaries() {
        assert_eq!(leap_seconds_for_week(0), 0);
        assert_eq!(leap_seconds_for_week(76), 0);
        assert_eq!(leap_seconds_for_week(77), 1);
        assert_eq!(leap_seconds_for_week(1929), 17);
        assert_eq!(leap_seconds_for_week(1930), 18);
        assert_eq!(leap_seconds_for_week(4000), 18);
    }

    #[test]
    fn the_first_3d_fix_establishes_the_base() {
        let data = concat(&[
            gps_fmt(1, "GPS"),
            gps(1, 1_000_000, 1, 0, 0),
            gps(1, 2_000_000, 2, 500, WEEK),
            gps(1, 3_500_999, 3, WEEK_MS_IN, WEEK),
            gps(1, 4_000_000, 4, WEEK_MS_IN + 500, WEEK),
        ]);
        let log = Log::from_bytes(&data);
        assert_eq!(
            log.time_base(),
            Some(TimeBase {
                gps_start_unix_ms: EXPECTED_UNIX_MS,
                ms_offset: 3500,
            })
        );
    }

    #[test]
    fn a_second_receiver_reads_through_its_own_format() {
        // GPS2 lays its fields out differently from GPS
        let data = concat(&[
            gps_fmt(1, "GPS"),
            fmt(2, "GPS2", "HIBQ", "GWk,GMS,Status,TimeUS"),
            record(
                2,
                &concat(&[
                    WEEK.to_le_bytes().to_vec(),
                    WEEK_MS_IN.to_le_bytes().to_vec(),
                    vec![3],
                    7_000_000u64.to_le_bytes().to_vec(),
                ]),
            ),
        ]);
        let log = Log::from_bytes(&data);
        assert_eq!(
            log.time_base(),
            Some(TimeBase {
                gps_start_unix_ms: EXPECTED_UNIX_MS,
                ms_offset: 7000,
            })
        );
    }

    #[test]
    fn older_logs_use_week_timems_and_t() {
        let data = concat(&[
            fmt(1, "GPS", "BIHI", "Status,TimeMS,Week,T"),
            record(
                1,
                &concat(&[
                    vec![3],
                    WEEK_MS_IN.to_le_bytes().to_vec(),
                    WEEK.to_le_bytes().to_vec(),
                    12_345u32.to_le_bytes().to_vec(),
                ]),
            ),
        ]);
        let log = Log::from_bytes(&data);
        assert_eq!(
            log.time_base(),
            Some(TimeBase {
                gps_start_unix_ms: EXPECTED_UNIX_MS,
                ms_offset: 12_345,
            })
        );
    }

    #[test]
    fn a_record_without_status_qualifies_on_its_time_alone() {
        let data = concat(&[
            fmt(1, "GPS", "QIH", "TimeUS,GMS,GWk"),
            record(
                1,
                &concat(&[
                    2_000_000u64.to_le_bytes().to_vec(),
                    WEEK_MS_IN.to_le_bytes().to_vec(),
                    WEEK.to_le_bytes().to_vec(),
                ]),
            ),
        ]);
        let log = Log::from_bytes(&data);
        assert_eq!(log.time_base().map(|b| b.ms_offset), Some(2000));
    }

    #[test]
    fn every_gps_record_is_examined() {
        let mut parts = vec![gps_fmt(1, "GPS")];
        for i in 0..2500u64 {
            parts.push(gps(1, i * 1000, 1, 0, 0));
        }
        parts.push(gps(1, 9_000_000, 3, WEEK_MS_IN, WEEK));
        let log = Log::from_bytes(&concat(&parts));
        assert_eq!(log.time_base().map(|b| b.ms_offset), Some(9000));
    }

    #[test]
    fn unusable_records_give_no_base() {
        let cases = [
            ("no 3D fix", gps(1, 1_000_000, 2, WEEK_MS_IN, WEEK)),
            ("week zero", gps(1, 1_000_000, 3, WEEK_MS_IN, 0)),
            (
                "milliseconds past the week",
                gps(1, 1_000_000, 3, WEEK_MS as u32, WEEK),
            ),
        ];
        for (case, rec) in cases {
            let log = Log::from_bytes(&concat(&[gps_fmt(1, "GPS"), rec]));
            assert_eq!(log.time_base(), None, "{case}");
        }
    }

    #[test]
    fn a_log_without_gps_records_has_no_base() {
        let data = concat(&[fmt(1, "ATT", "Qf", "TimeUS,Roll"), record(1, &[0u8; 12])]);
        let log = Log::from_bytes(&data);
        assert_eq!(log.time_base(), None);
    }

    #[test]
    fn a_fix_without_board_time_gives_no_base() {
        let data = concat(&[
            fmt(1, "GPS", "BIH", "Status,GMS,GWk"),
            record(
                1,
                &concat(&[
                    vec![3],
                    WEEK_MS_IN.to_le_bytes().to_vec(),
                    WEEK.to_le_bytes().to_vec(),
                ]),
            ),
        ]);
        let log = Log::from_bytes(&data);
        assert_eq!(log.time_base(), None);
    }

    /// Pinned from the corpus; each log's first GPS record with a 3D fix.
    #[test]
    fn corpus_time_bases_are_stable() {
        for (name, unix_ms, ms_offset) in [
            ("copter.bin", 1_787_802_230_800, 9999),
            ("plane.bin", 1_787_802_256_400, 10_561),
            ("rover.bin", 1_787_802_280_800, 9851),
            ("copter-isbd.bin", 1_787_807_019_800, 9999),
        ] {
            let base = corpus(name).time_base().expect(name);
            assert_eq!(
                base,
                TimeBase {
                    gps_start_unix_ms: unix_ms,
                    ms_offset,
                },
                "{name}"
            );
            let t0 = base.wall_clock_unix_ms(base.ms_offset as f64);
            assert_eq!(t0 as i64, base.gps_start_unix_ms, "{name}");
        }
    }
}
