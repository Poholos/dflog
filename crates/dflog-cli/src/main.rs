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
//!   dflog files <log.bin> [out-dir]          the files the autopilot stored
//!                                            in the log: listed, or written
//!                                            into out-dir
//! ```

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use dflog::files::StoredFile;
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
        [cmd, log] if cmd == "files" => files(Path::new(log), None),
        [cmd, log, out] if cmd == "files" => files(Path::new(log), Some(Path::new(out))),
        _ => {
            eprintln!("usage: dflog info <log.bin>");
            eprintln!("       dflog dump <log.bin> <TYPE> <FIELD1,FIELD2,...>");
            eprintln!("       dflog convert <log.bin> <out.log>");
            eprintln!(
                "       dflog parquet <log.bin> <out-dir> [TYPE1,TYPE2,...] [--split-instances]"
            );
            eprintln!("       dflog files <log.bin> [out-dir]");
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

/// List the files stored in the log, or with `out_dir` write them there.
/// Standard output takes one line per copy of a file: its size, then its
/// name, or the path written under `out_dir`. A copy equal to an earlier
/// one of the same name is listed and not written again.
///
/// A file that cannot be written is reported and the others still are:
/// a log can hold a name that is a file and also the folder of another.
/// The command then fails once it is through.
fn files(path: &Path, out_dir: Option<&Path>) -> Result<(), String> {
    let log = open(path)?;
    let found = dflog::files::stored(&log);
    // with every record damaged, the count at the end says it all
    if found.files.is_empty() && found.rejected == 0 {
        eprintln!("no files are stored in this log");
    }
    let mut taken = Taken::default();
    let mut seen = HashSet::new();
    let (mut written, mut repeats, mut failed) = (0, 0, 0);
    for file in &found.files {
        let copy = (file.name.as_str(), file.data.as_slice());
        let repeat = !seen.insert(copy);
        let mut line = format!("{:>9}  ", file.data.len());
        match out_dir {
            Some(_) if repeat => {
                repeats += 1;
                continue;
            }
            Some(dir) => {
                let relative = free_path(&file.name, &mut taken);
                if let Err(message) = write_file(&dir.join(&relative), file) {
                    eprintln!("dflog: {message}");
                    failed += 1;
                    // not written, so an equal copy later is not a repeat
                    seen.remove(&copy);
                    continue;
                }
                written += 1;
                line.push_str(&relative.display().to_string().replace('\\', "/"));
            }
            None => {
                line.push_str(&printable(&file.name));
                if repeat {
                    line.push_str("  (same as an earlier copy)");
                }
            }
        }
        if file.missing > 0 {
            println!(
                "{line}  ({} bytes missing, zeros in their place)",
                file.missing
            );
        } else {
            println!("{line}");
        }
    }
    if let Some(dir) = out_dir.filter(|_| !found.files.is_empty()) {
        eprint!("{written} files in {}", dir.display());
        if repeats > 0 {
            eprint!(", unchanged copies left out: {repeats}");
        }
        eprintln!();
    }
    if found.rejected > 0 {
        eprintln!("damaged FILE records left out: {}", found.rejected);
    }
    if failed > 0 {
        return Err(format!("files not written: {failed}"));
    }
    Ok(())
}

fn write_file(path: &Path, file: &StoredFile) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    std::fs::write(path, &file.data).map_err(failed)
}

/// A logged file name as text for a terminal: control characters as `?`.
fn printable(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// The paths given out under the output folder, in lower case, since
/// Windows and macOS take `A.txt` and `a.txt` for one file.
#[derive(Default)]
struct Taken {
    paths: HashSet<String>,
    /// How many copies each path has been asked for, so the next copy's
    /// number is known without trying every one before it.
    copies: HashMap<String, usize>,
}

/// A path under the output folder for a file logged as `name`, one that no
/// earlier file took: `uarts.txt`, then `uarts.2.txt`, `uarts.3.txt`.
fn free_path(name: &str, taken: &mut Taken) -> PathBuf {
    let base = safe_path(name);
    let key = base.to_string_lossy().to_lowercase();
    let copy = taken.copies.entry(key).or_insert(0);
    loop {
        *copy += 1;
        let path = if *copy == 1 {
            base.clone()
        } else {
            let stem = base.file_stem().unwrap_or_default().to_string_lossy();
            base.with_file_name(match base.extension() {
                Some(extension) => format!("{stem}.{copy}.{}", extension.to_string_lossy()),
                None => format!("{stem}.{copy}"),
            })
        };
        // a number can be taken too: by a file logged under that very name
        if taken.paths.insert(path.to_string_lossy().to_lowercase()) {
            return path;
        }
    }
}

/// A logged file name as a relative path that stays inside the folder it
/// is joined to and that every system can create. The name's folders are
/// kept: `@SYS/uarts.txt` is `uarts.txt` in a folder `@SYS`. The same on
/// every system, so one log gives the same paths everywhere.
///
/// A name comes from the log, which may be damaged or hostile: `..` and
/// empty components are dropped, so no path climbs out or starts at a
/// root, and what Windows refuses in a name is replaced by `_`.
fn safe_path(name: &str) -> PathBuf {
    let path: PathBuf = name
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && part.chars().any(|c| c != '.'))
        .map(safe_component)
        .collect();
    if path.as_os_str().is_empty() {
        PathBuf::from("unnamed")
    } else {
        path
    }
}

/// One component of a logged name as a file name Windows accepts, the
/// strictest of the systems: none of its reserved characters, no control
/// character, no dot or space at the end, and not a device name.
fn safe_component(part: &str) -> String {
    const DEVICES: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let mut out: String = part
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    if out.ends_with(['.', ' ']) {
        out.pop();
        out.push('_');
    }
    // a device name stays one with an extension: `NUL.txt` is the device
    let stem = out.split('.').next().unwrap_or_default();
    if DEVICES
        .iter()
        .any(|d| d.eq_ignore_ascii_case(stem.trim_end()))
    {
        out.insert(0, '_');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn safe(name: &str) -> String {
        safe_path(name).to_string_lossy().replace('\\', "/")
    }

    #[test]
    fn a_logged_name_keeps_its_folders_and_stays_inside_the_output_folder() {
        assert_eq!(safe("@SYS/uarts.txt"), "@SYS/uarts.txt");
        assert_eq!(safe("@ROMFS/hwdef.dat"), "@ROMFS/hwdef.dat");
        assert_eq!(safe("defaults.parm"), "defaults.parm");
        // nothing climbs out or starts at a root
        assert_eq!(safe("../../etc/passwd"), "etc/passwd");
        assert_eq!(safe("/etc/passwd"), "etc/passwd");
        assert_eq!(safe("\\\\server\\share"), "server/share");
        assert_eq!(safe("C:\\x.txt"), "C_/x.txt");
        assert_eq!(safe("a/./.../b"), "a/b");
        assert_eq!(safe(""), "unnamed");
        assert_eq!(safe("../.."), "unnamed");
        for name in [
            "../../etc/passwd",
            "/etc/passwd",
            "C:\\x.txt",
            "..",
            "a/../b",
        ] {
            let path = safe_path(name);
            assert!(path.is_relative(), "{name}");
            assert!(
                path.components()
                    .all(|c| matches!(c, std::path::Component::Normal(_))),
                "{name}"
            );
        }
    }

    #[test]
    fn a_logged_name_becomes_one_that_windows_accepts() {
        assert_eq!(safe("a<b>c:d\"e|f?g*h"), "a_b_c_d_e_f_g_h");
        assert_eq!(safe("tab\there"), "tab_here");
        assert_eq!(safe("dot."), "dot_");
        assert_eq!(safe("space "), "space_");
        assert_eq!(safe("NUL"), "_NUL");
        assert_eq!(safe("nul.txt"), "_nul.txt");
        assert_eq!(safe("@SYS/com1"), "@SYS/_com1");
        assert_eq!(safe("NULL.txt"), "NULL.txt");
    }

    #[test]
    fn a_name_taken_gets_a_number_before_its_extension() {
        let mut taken = Taken::default();
        let mut next = |name: &str| {
            free_path(name, &mut taken)
                .to_string_lossy()
                .replace('\\', "/")
        };
        assert_eq!(next("@SYS/uarts.txt"), "@SYS/uarts.txt");
        assert_eq!(next("@SYS/uarts.txt"), "@SYS/uarts.2.txt");
        assert_eq!(next("@SYS/uarts.txt"), "@SYS/uarts.3.txt");
        // a system that ignores case takes these for the first
        assert_eq!(next("@sys/UARTS.TXT"), "@sys/UARTS.4.TXT");
        // a logged name that is itself a numbered one
        assert_eq!(next("@SYS/uarts.2.txt"), "@SYS/uarts.2.2.txt");
        assert_eq!(next("noext"), "noext");
        assert_eq!(next("noext"), "noext.2");
        // a number another file took by its own name is passed over
        assert_eq!(next("@SYS/uarts.txt"), "@SYS/uarts.5.txt");
        assert_eq!(next("b.3.txt"), "b.3.txt");
        for expected in ["b.txt", "b.2.txt", "b.4.txt"] {
            assert_eq!(next("b.txt"), expected);
        }
    }
}
