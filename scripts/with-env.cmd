@echo off
set "RUSTUP_HOME=I:\RustCache\rustup"
set "CARGO_HOME=I:\RustCache\cargo-home"
if not defined CARGO_TARGET_DIR set "CARGO_TARGET_DIR=I:\RustCache\cargo-target"
set "TEMP=I:\RustCache\temp"
set "TMP=I:\RustCache\temp"
set "PATH=I:\RustCache\cargo-home\bin;%PATH%"
call "Y:\VSTOOLS2026\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
%*
