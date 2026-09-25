#!/bin/sh
# Build the dflog Python extension module and run its functional tests, then
# the pymavlink oracle when pymavlink is installed. Linux and macOS
# counterpart of run-tests.bat. Needs a Python 3.9+ with numpy on PATH (or
# set DFLOG_PY=path/to/python). The abi3 cdylib is staged as dflog.so in a
# scratch dir on sys.path - no pip install, no maturin needed.
set -eu
cd "$(dirname "$0")"
PY="${DFLOG_PY:-python3}"

cargo build --release -p dflog-py

stage="${TMPDIR:-/tmp}/dflog-py-test"
mkdir -p "$stage"
case "$(uname)" in
    Darwin) built=../../target/release/libdflog_py.dylib ;;
    *) built=../../target/release/libdflog_py.so ;;
esac
cp "$built" "$stage/dflog.so"
export PYTHONPATH="$stage"

"$PY" tests/test_dflog.py

if "$PY" -c "import pymavlink" 2>/dev/null; then
    "$PY" tests/oracle_pymavlink.py
else
    echo "oracle skipped: pymavlink is not installed (pip install pymavlink)"
fi
