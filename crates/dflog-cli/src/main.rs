//! `dflog` - ArduPilot dataflash (.bin) log tool.
//!
//! Commands:
//!
//! ```text
//!   dflog info <log.bin>                     summary: records, types, formats
//!   dflog dump <log.bin> <TYPE> <F1,F2,..>   numeric columns as CSV to stdout
//!   dflog convert <log.bin> <out.log>        text conversion to the .log
//!                                            form ground stations write
//!                                            (M fields as mode numbers)
//!   dflog parquet <log.bin> <out-dir> [TYPES]  one parquet file per message
//!                                            type, or per instance value
//!                                            with --split-instances (builds
//!                                            with --features parquet)
//! ```

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;

use dflog::{Log, ScanStats, Source, columns, render};

/// Restores the default SIGPIPE disposition so `dflog info x | head` dies
/// quietly when the reader closes the pipe. Rust ignores SIGPIPE at startup,
/// which turns the closed pipe into an EPIPE panic inside `println!`.
#[cfg(unix)]
#[expect(unsafe_code, reason = "libc::signal is an FFI call")]
fn reset_sigpipe() {
    // SAFETY: replacing the disposition of SIGPIPE with the process default
    // before any other thread exists has no preconditions to uphold.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

#[cfg(not(unix))]
fn reset_sigpipe() {}

fn main() -> ExitCode {
    reset_sigpipe();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [cmd, log] if cmd == "info" => info(Path::new(log)),
        [cmd, log, type_name, fields] if cmd == "dump" => dump(Path::new(log), type_name, fields),
        [cmd, log, out] if cmd == "convert" => convert(Path::new(log), Path::new(out)),
        [cmd, rest @ ..] if cmd == "parquet" => parquet(rest),
        _ => {
            eprintln!("usage: dflog info <log.bin>");
            eprintln!("       dflog dump <log.bin> <TYPE> <FIELD1,FIELD2,...>");
            eprintln!("       dflog convert <log.bin> <out.log>");
            eprintln!(
                "       dflog parquet <log.bin> <out-dir> [TYPE1,TYPE2,...] [--split-instances]"
            );
            return ExitCode::from(2);
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("dflog: {message}");
            ExitCode::FAILURE
        }
    }
}

fn open(path: &Path) -> Result<Log, String> {
    Log::open(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// What the scan skipped, one note each; nothing for a clean log. Counts
/// follow a colon so the wording holds for one as for many.
fn skipped(stats: &ScanStats) -> Vec<String> {
    let mut notes = Vec::new();
    if stats.unknown_type_records > 0 {
        notes.push(format!(
            "unknown-type headers skipped: {}",
            stats.unknown_type_records
        ));
    }
    if stats.rejected_fmts > 0 {
        notes.push(format!("malformed FMT records: {}", stats.rejected_fmts));
    }
    if stats.truncated {
        notes.push("the last record is truncated".to_string());
    }
    notes
}

#[cfg(feature = "parquet")]
fn parquet(args: &[String]) -> Result<(), String> {
    let split_instances = args.iter().any(|a| a == "--split-instances");
    let args: Vec<&String> = args.iter().filter(|a| *a != "--split-instances").collect();
    let (log, out_dir, types) = match args.as_slice() {
        [log, out_dir] => (log, out_dir, None),
        [log, out_dir, types] => (log, out_dir, Some(types.split(',').collect::<Vec<_>>())),
        _ => {
            return Err(
                "usage: dflog parquet <log.bin> <out-dir> [TYPE1,TYPE2,...] [--split-instances]"
                    .into(),
            );
        }
    };
    let log = open(Path::new(log))?;
    let out_dir = Path::new(out_dir);
    let summary = dflog::parquet::export(&log, out_dir, types.as_deref(), split_instances)
        .map_err(|e| e.to_string())?;
    for file in &summary.files {
        eprintln!(
            "{}: {} rows",
            file.path.file_name().unwrap_or_default().display(),
            file.rows
        );
    }
    eprintln!("{} files in {}", summary.files.len(), out_dir.display());
    Ok(())
}

#[cfg(not(feature = "parquet"))]
fn parquet(_args: &[String]) -> Result<(), String> {
    Err("this build has no parquet support (rebuild with --features parquet)".into())
}

fn info(path: &Path) -> Result<(), String> {
    let log = open(path)?;

    let mut counts = [0u64; 256];
    for &t in &log.index.types {
        counts[t as usize] += 1;
    }

    println!("file: {}", path.display());
    println!("records: {}", log.index.len());
    println!();
    println!(
        "{:<6} {:<8} {:<6} {:<18} name",
        "id", "count", "len", "format"
    );

    let mut ids: Vec<u8> = log.fmts.keys().copied().collect();
    ids.sort_unstable();
    for id in ids {
        let fmt = &log.fmts[&id];
        if counts[id as usize] == 0 {
            continue;
        }
        println!(
            "{:<6} {:<8} {:<6} {:<18} {}",
            id, counts[id as usize], fmt.length, fmt.format, fmt.name
        );
    }

    let notes = skipped(&log.stats);
    if !notes.is_empty() {
        println!();
        for note in notes {
            println!("{note}");
        }
    }

    Ok(())
}

fn dump(path: &Path, type_name: &str, fields_csv: &str) -> Result<(), String> {
    let log = open(path)?;
    let fields: Vec<&str> = fields_csv.split(',').collect();

    let cols = columns::get_columns(&log, type_name, &fields).map_err(|e| e.to_string())?;

    let stdout = std::io::stdout();
    let mut out = BufWriter::new(stdout.lock());

    writeln!(out, "lineno,{}", fields.join(",")).map_err(|e| e.to_string())?;
    let rows = cols.rows as usize;
    for row in 0..rows {
        let mut line = cols.linenos[row].to_string();
        for col in 0..fields.len() {
            line.push(',');
            line.push_str(&render::format_significant(
                cols.values[col * rows + row],
                15,
            ));
        }
        writeln!(out, "{line}").map_err(|e| e.to_string())?;
    }

    Ok(())
}

fn convert(path: &Path, out_path: &Path) -> Result<(), String> {
    let source = Source::open(path).map_err(|e| format!("{}: {e}", path.display()))?;

    let out_file = File::create(out_path).map_err(|e| format!("{}: {e}", out_path.display()))?;
    let mut out = BufWriter::new(out_file);
    let stats = render::convert(&source, &mut out).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;

    eprint!("records: {}", stats.records);
    for note in skipped(&stats.scan) {
        eprint!(", {note}");
    }
    eprintln!();
    Ok(())
}
