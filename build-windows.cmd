@echo off
setlocal
powershell.exe -NoProfile -ExecutionPolicy RemoteSigned -File "%~dp0scripts\build-windows.ps1" %*
exit /b %errorlevel%
