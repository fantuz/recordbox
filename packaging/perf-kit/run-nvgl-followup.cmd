@echo off
setlocal
rem Recordbox performance kit, NVIDIA OpenGL follow-up on this PC (#97). Test-scoped: see README.md.
rem SHIM_MCCOMPAT=0x800000001 is set only in recordbox's own environment: on an Optimus laptop it
rem draws OpenGL on the NVIDIA GPU. No system, driver or NVIDIA Control Panel setting is changed.
rem Paced playback only (60 s each; no idle run, no forced bench), with throwaway profiles:
rem   out-host-nvgl-paced  each NVIDIA OpenGL memory workaround mode (off, unfiltered, muted)
rem   out-host-nvgl-join   mesh joining on and off
rem   out-host-nvgl-min    mesh joining on and off, the window minimised 20 s after the start
cd /d "%~dp0"
echo Recordbox performance kit (NVIDIA OpenGL follow-up). Takes about 9 minutes; do not use the PC meanwhile.
echo Results: out-host-nvgl-paced, out-host-nvgl-join and out-host-nvgl-min in "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0kit\run-perf.ps1" -Mode host -OutName host-nvgl-paced -Renderers opengl -PlaySeconds 60 -PlayOnly -GlModes -ExtraEnv "SHIM_MCCOMPAT=0x800000001"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0kit\run-perf.ps1" -Mode host -OutName host-nvgl-join -Renderers opengl -PlaySeconds 60 -PlayOnly -ExtraEnv "SHIM_MCCOMPAT=0x800000001"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0kit\run-perf.ps1" -Mode host -OutName host-nvgl-min -Renderers opengl -PlaySeconds 60 -PlayOnly -MinimizeAfterS 20 -ExtraEnv "SHIM_MCCOMPAT=0x800000001"
echo.
for %%d in (host-nvgl-paced host-nvgl-join host-nvgl-min) do (
  if exist "%~dp0out-%%d\done.txt" (type "%~dp0out-%%d\done.txt") else (echo out-%%d did not finish. See out-%%d\status.txt)
)
echo This window closes by itself in 30 seconds.
timeout /t 30 /nobreak >nul
endlocal
