@echo off
setlocal
rem Recordbox performance kit, run on this PC. Test-scoped: see README.md.
rem Runs the portable ZIP from this folder with a throwaway profile in out-host\data.
cd /d "%~dp0"
echo Recordbox performance kit (host run). Takes about 7 minutes; do not use the PC meanwhile.
echo Results: "%~dp0out-host"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0kit\run-perf.ps1" -Mode host
echo.
if exist "%~dp0out-host\done.txt" (
  type "%~dp0out-host\done.txt"
) else (
  echo The run did not finish. See out-host\status.txt
)
echo This window closes by itself in 60 seconds.
timeout /t 60 /nobreak >nul
endlocal
