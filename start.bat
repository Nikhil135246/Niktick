@echo off
cd /d "%~dp0"
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
rem A short build folder: long paths break the build on Windows.
set "CARGO_TARGET_DIR=%USERPROFILE%\.niktick-build"
rem Rebuild when Rust is installed, so changes to the code take effect.
where cargo >nul 2>nul && cargo build --release -q && copy /y "%CARGO_TARGET_DIR%\release\niktick.exe" niktick.exe >nul
if not exist niktick.exe (
  echo Install Rust from https://rustup.rs, then run this again.
  pause
  exit /b 1
)
start "" niktick.exe
