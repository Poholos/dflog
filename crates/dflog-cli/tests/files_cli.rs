//! `dflog files` lists the files an autopilot stored in a log and writes
//! them out: every copy that differs, under a path that stays inside the
//! output folder.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use dflog::access::Value;
use dflog::write::LogWriter;

fn piece(w: &mut LogWriter, name: &str, offset: usize, bytes: &[u8]) {
    w.record(
        "FILE",
        &[
            Value::Str(name.into()),
            Value::U64(offset as u64),
            Value::U64(bytes.len() as u64),
            Value::Bytes(bytes.to_vec()),
        ],
    )
    .unwrap();
}

fn whole(w: &mut LogWriter, name: &str, contents: &[u8]) {
    for (i, chunk) in contents.chunks(64).enumerate() {
        piece(w, name, i * 64, chunk);
    }
}

/// Bytes that text decoding would change: zeros and high bytes.
fn blob() -> Vec<u8> {
    (0..150).map(|i| (i * 37 + 200) as u8).collect()
}

const UARTS: &[u8] = b"UARTV1\nSERIAL0 TX=0 RX=0\n";
const UARTS_LATER: &[u8] = b"UARTV1\nSERIAL0 TX=9 RX=4\n";

/// A log as two armings leave it: a binary file and a text file, then
/// both again, the text one changed; a file with a record lost; and a
/// name that tries to leave the output folder.
fn log_with_files(tag: &str) -> PathBuf {
    let mut w = LogWriter::new();
    w.define(1, "FILE", "NIBZ", &["FileName", "Offset", "Length", "Data"])
        .unwrap();
    whole(&mut w, "@SYS/blob.bin", &blob());
    whole(&mut w, "@SYS/uarts.txt", UARTS);
    whole(&mut w, "@SYS/blob.bin", &blob());
    whole(&mut w, "@SYS/uarts.txt", UARTS_LATER);
    piece(&mut w, "gap.bin", 0, &[1; 64]);
    piece(&mut w, "gap.bin", 128, &[2; 8]);
    whole(&mut w, "../escaped.txt", b"inside");
    let path =
        std::env::temp_dir().join(format!("dflog-cli-files-{tag}-{}.bin", std::process::id()));
    std::fs::write(&path, w.into_bytes()).unwrap();
    path
}

fn dflog(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dflog"))
        .args(args)
        .output()
        .expect("run dflog")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// Every file under `dir`, as paths relative to it with `/`, sorted.
fn tree(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                let relative = path.strip_prefix(root).unwrap();
                out.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn files_lists_every_copy_and_writes_those_that_differ() {
    let log = log_with_files("write");
    let log_arg = log.to_str().unwrap();

    // listed: every copy, in log order, nothing written
    let out = dflog(&["files", log_arg]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        "      150  @SYS/blob.bin\n\
         \x20      25  @SYS/uarts.txt\n\
         \x20     150  @SYS/blob.bin  (same as an earlier copy)\n\
         \x20      25  @SYS/uarts.txt\n\
         \x20     136  gap.bin  (64 bytes missing, zeros in their place)\n\
         \x20       6  ../escaped.txt\n"
    );
    assert_eq!(text(&out.stderr), "");

    // written: under a folder of their own, which the command creates
    let parent = log.with_extension("out");
    let dir = parent.join("files");
    let _ = std::fs::remove_dir_all(&parent);
    let out = dflog(&["files", log_arg, dir.to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        "      150  @SYS/blob.bin\n\
         \x20      25  @SYS/uarts.txt\n\
         \x20      25  @SYS/uarts.2.txt\n\
         \x20     136  gap.bin  (64 bytes missing, zeros in their place)\n\
         \x20       6  escaped.txt\n"
    );
    assert_eq!(
        text(&out.stderr),
        format!(
            "5 files in {}, unchanged copies left out: 1\n",
            dir.display()
        )
    );
    // nothing beside the folder: the name with `..` stayed inside it
    assert_eq!(
        tree(&parent),
        [
            "files/@SYS/blob.bin",
            "files/@SYS/uarts.2.txt",
            "files/@SYS/uarts.txt",
            "files/escaped.txt",
            "files/gap.bin",
        ]
    );
    assert_eq!(std::fs::read(dir.join("@SYS/blob.bin")).unwrap(), blob());
    assert_eq!(std::fs::read(dir.join("@SYS/uarts.txt")).unwrap(), UARTS);
    assert_eq!(
        std::fs::read(dir.join("@SYS/uarts.2.txt")).unwrap(),
        UARTS_LATER
    );
    let mut gap = vec![1u8; 64];
    gap.extend_from_slice(&[0; 64]);
    gap.extend_from_slice(&[2; 8]);
    assert_eq!(std::fs::read(dir.join("gap.bin")).unwrap(), gap);
    assert_eq!(std::fs::read(dir.join("escaped.txt")).unwrap(), b"inside");

    // a second run writes the same files over the first
    let out = dflog(&["files", log_arg, dir.to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(tree(&parent).len(), 5);

    std::fs::remove_dir_all(&parent).unwrap();
    std::fs::remove_file(&log).unwrap();
}

#[test]
fn a_file_that_cannot_be_written_is_named_and_the_others_are_written() {
    // `a` is a file, and the folder of `a/b`: the second cannot be made
    let mut w = LogWriter::new();
    w.define(1, "FILE", "NIBZ", &["FileName", "Offset", "Length", "Data"])
        .unwrap();
    whole(&mut w, "a", b"file");
    whole(&mut w, "a/b", b"inner");
    whole(&mut w, "later.txt", b"later");
    // a second copy, then one equal to the first, which failed: tried
    // again, not left out as unchanged
    whole(&mut w, "a/b", b"other");
    whole(&mut w, "a/b", b"inner");
    let log =
        std::env::temp_dir().join(format!("dflog-cli-files-clash-{}.bin", std::process::id()));
    std::fs::write(&log, w.into_bytes()).unwrap();
    let dir = log.with_extension("out");
    let _ = std::fs::remove_dir_all(&dir);

    let out = dflog(&["files", log.to_str().unwrap(), dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "        4  a\n        5  later.txt\n");
    let stderr = text(&out.stderr);
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines.len(), 5, "{stderr}");
    let failed = |name: &str| format!("dflog: {}: ", dir.join("a").join(name).display());
    assert!(lines[0].starts_with(&failed("b")), "{stderr}");
    assert!(lines[1].starts_with(&failed("b.2")), "{stderr}");
    assert!(lines[2].starts_with(&failed("b.3")), "{stderr}");
    assert_eq!(lines[3], format!("2 files in {}", dir.display()));
    assert_eq!(lines[4], "dflog: files not written: 3");
    assert_eq!(tree(&dir), ["a", "later.txt"]);

    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_file(&log).unwrap();
}

#[test]
fn a_log_whose_records_are_all_damaged_is_not_said_to_have_none() {
    let mut w = LogWriter::new();
    w.define(1, "FILE", "NIBZ", &["FileName", "Offset", "Length", "Data"])
        .unwrap();
    // offsets past the end of the log itself
    piece(&mut w, "a", 1_000_000, b"far");
    piece(&mut w, "b", 2_000_000, b"far");
    let log = std::env::temp_dir().join(format!(
        "dflog-cli-files-damaged-{}.bin",
        std::process::id()
    ));
    std::fs::write(&log, w.into_bytes()).unwrap();
    let dir = log.with_extension("out");
    let _ = std::fs::remove_dir_all(&dir);

    for args in [
        vec!["files", log.to_str().unwrap()],
        vec!["files", log.to_str().unwrap(), dir.to_str().unwrap()],
    ] {
        let out = dflog(&args);
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert_eq!(text(&out.stdout), "");
        assert_eq!(text(&out.stderr), "damaged FILE records left out: 2\n");
    }
    assert!(!dir.exists(), "no folder for nothing");

    std::fs::remove_file(&log).unwrap();
}

#[test]
fn a_log_without_files_says_so_and_writes_nothing() {
    let mut w = LogWriter::new();
    w.define(1, "AAA", "B", &["A"]).unwrap();
    w.record("AAA", &[Value::U64(5)]).unwrap();
    let log = std::env::temp_dir().join(format!("dflog-cli-files-none-{}.bin", std::process::id()));
    std::fs::write(&log, w.into_bytes()).unwrap();
    let dir = log.with_extension("out");
    let _ = std::fs::remove_dir_all(&dir);

    for args in [
        vec!["files", log.to_str().unwrap()],
        vec!["files", log.to_str().unwrap(), dir.to_str().unwrap()],
    ] {
        let out = dflog(&args);
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert_eq!(text(&out.stdout), "");
        assert_eq!(text(&out.stderr), "no files are stored in this log\n");
    }
    assert!(!dir.exists(), "no folder for nothing");

    // a log that is not there fails with its name
    let gone = log.with_extension("gone");
    let out = dflog(&["files", gone.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).starts_with(&format!("dflog: {}: ", gone.display())),
        "{}",
        text(&out.stderr)
    );

    std::fs::remove_file(&log).unwrap();
}
