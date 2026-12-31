@echo off
setlocal
title PZL2 Tauri Dev (limited token)
cd /d "%~dp0.."
npm run tauri dev
echo.
echo Tauri dev exited with code %ERRORLEVEL%.
pause
