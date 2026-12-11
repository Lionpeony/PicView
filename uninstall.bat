@echo off
setlocal
set "DEST=%LOCALAPPDATA%\PicView"

if exist "%DEST%\picview.exe" "%DEST%\picview.exe" --unregister

del /q "%DEST%\picview.exe" 2>nul
rmdir "%DEST%" 2>nul
powershell -NoProfile -Command "Remove-Item ([Environment]::GetFolderPath('Programs')+'\PicView.lnk') -ErrorAction SilentlyContinue"

echo PicView uninstalled.
pause
