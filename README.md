# dflog

Fast reader for ArduPilot dataflash (`.bin`) logs: a Rust library, a
command-line tool, a C ABI and a Python extension, from one workspace.

The library indexes a log in a single pass over its bytes, read into
memory or, behind the `mmap` feature, memory-mapped, then serves
records lazily and fields as typed columns, so a plotting tool or a
notebook gets `f64` arrays straight from the file instead of parsing text.
Units, multipliers and instance fields come from the log's own `FMT`,
`FMTU`, `UNIT` and `MULT` records; GPS messages give the wall-clock time
base.

## Crates

- `crates/dflog` - the library: scan and index, record access, typed
  columns, text rendering, units, time base, a log writer for fixtures
  and tools that produce logs, and Parquet export behind the `parquet`
  feature, which pulls the arrow dependency tree.
- `crates/dflog-cli` - the `dflog` binary: `info` (records, types,
  formats), `dump` (numeric columns as CSV), `convert` (the log as text),
  and `parquet` (one file per message type with line number and UTC
  timestamp columns, or one per instance value with `--split-instances`;
  built with `--features parquet`).
- `crates/dflog-ffi` - `cdylib` with a C ABI for non-Rust hosts. Panics
  never cross the boundary; errors are codes plus a per-thread
  `dflog_last_error` message.
- `crates/dflog-py` - the `dflog` Python module: columns as numpy arrays
  and a message iterator. Not in the default build; see its README.

## Building and testing

```bash
cargo build --release
cargo test              # includes the deterministic mutation-fuzz smoke test
# with the memory map and the parquet exporter, as CI runs it
cargo test --workspace --exclude dflog-py --all-features
```

The toolchain is pinned in `rust-toolchain.toml`. CI runs `cargo fmt
--check` on the workspace and on `fuzz/`, `cargo clippy --workspace
--all-targets --all-features` and `cargo doc --workspace --all-features
--no-deps` with warnings as errors, and `cargo deny check`; all of them
must pass. It also checks the workspace on the minimum Rust version, the
`rust-version` in `Cargo.toml`. The Python extension has its own runner,
`crates/dflog-py/run-tests.bat` (`run-tests.sh` on Linux and macOS); with
pymavlink installed it also compares every record, field value and
timestamp of the SITL corpus against pymavlink's `DFReader`, an
independent implementation of the format. CI runs that comparison too.

A tag `v<version>` builds and tests the Python wheels and the source
distribution and drafts a GitHub release with them
(`.github/workflows/release.yml`); publishing the draft sends them to
PyPI (`publish-pypi.yml`). The crates go to crates.io by hand.

## Fuzzing

`fuzz/` holds cargo-fuzz targets (`scan`, `convert`, `columns`, `access`),
excluded from the workspace since libFuzzer needs nightly and prefers
Linux; run under WSL:

```bash
rustup toolchain install nightly && cargo install cargo-fuzz
mkdir -p fuzz/corpus/scan
head -c 8192 testdata/copter.bin > fuzz/corpus/scan/seed
cargo +nightly fuzz run scan -- -max_total_time=300 -max_len=65536
```

Crashing inputs land in `fuzz/artifacts/<target>/`; distill every finding
into `crates/dflog/tests/fuzz_smoke.rs` as a permanent regression case.

## License

MIT OR Apache-2.0; see [LICENSING.md](LICENSING.md).
