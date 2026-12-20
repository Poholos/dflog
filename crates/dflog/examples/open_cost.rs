//! What a memory-mapped open saves over reading a log into memory. Run it
//! once per mode, since a process keeps its peak memory:
//!
//! ```text
//! cargo run --release -p dflog --features mmap --example open_cost -- read <log.bin>
//! cargo run --release -p dflog --features mmap --example open_cost -- map <log.bin>
//! ```
//!
//! It prints the time to open and scan the log, the scan touching every
//! byte, and on Linux the process's memory afterwards: private (`RssAnon`),
//! shared with the file cache (`RssFile`), and the peak (`VmHWM`).

use std::path::PathBuf;
use std::time::Instant;

use dflog::Log;

const USAGE: &str = "usage: open_cost read|map <log.bin>";

#[expect(unsafe_code, reason = "measures the mapped open")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or(USAGE)?;
    let path = PathBuf::from(args.next().ok_or(USAGE)?);

    let start = Instant::now();
    let log = match mode.as_str() {
        "read" => Log::open(&path)?,
        // SAFETY: nothing writes the log while the benchmark runs
        "map" => unsafe { Log::open_mapped(&path)? },
        _ => return Err(USAGE.into()),
    };
    let elapsed = start.elapsed();

    println!(
        "{mode}: {} MiB, {} records",
        log.data().len() >> 20,
        log.index.len()
    );
    println!("open and scan: {:.3} s", elapsed.as_secs_f64());
    match std::fs::read_to_string("/proc/self/status") {
        Ok(status) => {
            for line in status.lines() {
                if ["VmHWM", "RssAnon", "RssFile"]
                    .iter()
                    .any(|key| line.starts_with(key))
                {
                    println!("{line}");
                }
            }
        }
        Err(_) => println!("memory: measured on Linux only, from /proc/self/status"),
    }
    Ok(())
}
