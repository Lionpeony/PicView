@echo off
setlocal
cd /d "%~dp0"

rem The terminal may have been opened before Rust was installed; force cargo into PATH.
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"

rem Incremental release build each launch (<1s when nothing changed), so edits never run stale.
cargo build --release
if errorlevel 1 (
  echo.
  echo Build failed. See errors above.
  pause
  exit /b 1
)

rem Pass args through: drag an image or folder onto this .bat, or double-click to start empty.
start "" "target\release\picview.exe" %*
endlocal
