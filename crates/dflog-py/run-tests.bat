@echo off
rem Build the dflog Python extension module and run its functional tests,
rem then the pymavlink oracle when pymavlink is installed. Needs a Python
rem 3.9+ with numpy on PATH (or set DFLOG_PY=path\to\python). The abi3
rem cdylib is staged as dflog.pyd in a scratch dir on sys.path - no pip
rem install, no maturin needed for local testing. run-tests.sh is the
rem Linux and macOS counterpart.
setlocal
cd /d "%~dp0"
if "%DFLOG_PY%"=="" set DFLOG_PY=python

cargo build --release -p dflog-py || exit /b 1
if not exist "%TEMP%\dflog-py-test" mkdir "%TEMP%\dflog-py-test"
copy /y ..\..\target\release\dflog_py.dll "%TEMP%\dflog-py-test\dflog.pyd" >nul || exit /b 1

set PYTHONPATH=%TEMP%\dflog-py-test
"%DFLOG_PY%" tests\test_dflog.py || exit /b 1

"%DFLOG_PY%" -c "import pymavlink" >nul 2>&1
if errorlevel 1 (
    echo oracle skipped: pymavlink is not installed ^(pip install pymavlink^)
) else (
    "%DFLOG_PY%" tests\oracle_pymavlink.py || exit /b 1
)
