@echo off
setlocal
rem Recordbox performance kit, NVIDIA OpenGL on this PC (#97). Test-scoped: see README.md.
rem SHIM_MCCOMPAT=0x800000001 is set only in recordbox's own environment: on an Optimus laptop it
rem draws OpenGL on the NVIDIA GPU. No system, driver or NVIDIA Control Panel setting is changed.
rem Runs: idle, then paced playback (60 s) and the forced 900-frame bench once per NVIDIA OpenGL
rem memory workaround mode (off, unfiltered, muted). Throwaway profile in out-host-nvgl\data.
cd /d "%~dp0"
echo Recordbox performance kit (NVIDIA OpenGL). Takes about 7 minutes; do not use the PC meanwhile.
echo Results: "%~dp0out-host-nvgl"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0kit\run-perf.ps1" -Mode host -OutName host-nvgl -Renderers opengl -GlModes -PlaySeconds 60 -ExtraEnv "SHIM_MCCOMPAT=0x800000001"
echo.
if exist "%~dp0out-host-nvgl\done.txt" (
  type "%~dp0out-host-nvgl\done.txt"
) else (
  echo The run did not finish. See out-host-nvgl\status.txt
)
echo This window closes by itself in 60 seconds.
timeout /t 60 /nobreak >nul
endlocal
