@echo off
setlocal
cd /d "%~dp0"
set "DEST=%LOCALAPPDATA%\PicView"

if not exist "target\release\picview.exe" (
  echo Release build not found. Run run.bat once first to build.
  pause
  exit /b 1
)

if not exist "%DEST%" mkdir "%DEST%"
copy /y "target\release\picview.exe" "%DEST%\picview.exe" >nul
if errorlevel 1 (
  echo Copy failed.
  pause
  exit /b 1
)

"%DEST%\picview.exe" --register

powershell -NoProfile -Command "$s=(New-Object -ComObject WScript.Shell).CreateShortcut([Environment]::GetFolderPath('Programs')+'\PicView.lnk'); $s.TargetPath='%DEST%\picview.exe'; $s.WorkingDirectory='%DEST%'; $s.Save()"

echo.
echo Installed to %DEST%
echo Open Settings ^> Apps ^> Default apps to set PicView as your default image viewer.
pause
