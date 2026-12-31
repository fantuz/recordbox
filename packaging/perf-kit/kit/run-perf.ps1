<#
Recordbox performance kit (packaging/perf-kit, #330): unattended frame-timing and memory captures.

  -Mode sandbox   started by rb-perf.wsb (LogonCommand) inside Windows Sandbox
  -Mode host      started by run-host.cmd on this PC (test-scoped, see README.md)

Everything it writes stays in the kit folder (the parent of kit\):
  app\<zip name>\            the release ZIP, extracted once and reused
  out-sandbox\ or out-host\  results, one folder per run under runs\, done.txt at the end

What it writes for sharing (status, summary, system and run files, the app's stderr, stdout and
log) names the kit folder <kit> and has this PC's user profile, user name and computer name
replaced, so one results folder can be attached to an issue. The throwaway profiles under data\
and the tmp\ and cache\ folders are not cleaned: leave them out.

It uses only Recordbox's own automation (docs/FRAME-TIMING.md, packaging/memory_growth.py):
  --screenshot <png>        screenshot mode: synthetic profile, no library sync, no model downloads
  PREPDECK_BENCH=<frames>   load the first demo track (or PREPDECK_SHOT_TRACK), play it muted at
                            frame 60, draw every frame; exits after 120 + <frames> frames
  PREPDECK_IDLE_PROBE=<s>   from frame 150 stop forcing frames: only the app's own schedules draw;
                            the app exits by itself after <s> seconds
  RECORDBOX_FRAME_STATS     CSV of every main-window update, flushed every second
  PREPDECK_MIDI=off         no MIDI or HID device is opened
Windows PowerShell 5.1 compatible (no PowerShell 7 syntax).
#>
param(
    [ValidateSet('sandbox', 'host')][string]$Mode = 'sandbox',
    # Results folder name after "out-" (default: the mode), so configurations don't mix.
    [string]$OutName = '',
    # Extra environment for every run, "NAME=VALUE;NAME2=VALUE2". Example for an Optimus laptop:
    # "SHIM_MCCOMPAT=0x800000001" draws OpenGL on the NVIDIA GPU (docs/PLAYBACK-PERFORMANCE.md).
    [string]$ExtraEnv = '',
    [ValidateSet('d3d12', 'opengl')][string[]]$Renderers = @('d3d12', 'opengl'),
    # Length of each paced playback probe in seconds. Recordbox accepts PREPDECK_IDLE_PROBE only
    # from 0 to 60 s (feel_selftest.rs) and silently ignores larger values, which turns the run
    # into a forced redraw; so 60 is the maximum here.
    [ValidateRange(20, 60)][int]$PlaySeconds = 35,
    # OpenGL only: paced playback and the forced bench once per NVIDIA OpenGL memory workaround
    # mode (RECORDBOX_GL_DEBUG_OUTPUT off, unfiltered, muted) instead of the joining comparison.
    [switch]$GlModes,
    # Only the paced play-* runs: no idle run, no forced bench and no normal start.
    [switch]$PlayOnly,
    # Minimise the Recordbox window this many seconds after its start (0 = never). run.json records
    # when it was minimised (minimized_s); the analyser measures such a run from then on (#97).
    [ValidateRange(0, 60)][int]$MinimizeAfterS = 0
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$Inv = [Globalization.CultureInfo]::InvariantCulture

function F([string]$Format, [object[]]$Values) {
    return [string]::Format($Inv, $Format, $Values)
}

$Root = Split-Path -Parent $PSScriptRoot
if ($OutName -notmatch '^[A-Za-z0-9-]*$') { throw "OutName may contain only letters, digits and '-'" }
if ($OutName -eq '') { $OutName = $Mode }
$Out = Join-Path $Root ('out-' + $OutName)
$Extra = @{}
foreach ($pair in ($ExtraEnv -split ';')) {
    if ($pair.Trim() -eq '') { continue }
    $kv = $pair.Split('=', 2)
    if ($kv.Count -ne 2 -or $kv[0].Trim() -notmatch '^[A-Za-z_][A-Za-z0-9_]*$') { throw "ExtraEnv entry '$pair' is not NAME=VALUE" }
    # The kit sets the data folder, frame statistics and temp folder itself, as
    # packaging/memory_growth.py does, so that nothing is written outside the kit folder.
    if ($kv[0].Trim() -match '^(PREPDECK_.*|RECORDBOX_FRAME_STATS|TEMP|TMP)$') { throw "ExtraEnv may not set $($kv[0].Trim()): the kit sets it" }
    $Extra[$kv[0].Trim()] = $kv[1].Trim()
}
if (Test-Path -LiteralPath $Out) {
    # Keep an earlier result instead of mixing two runs in one folder.
    $stamp = (Get-Item -LiteralPath $Out).LastWriteTime.ToString('yyyyMMdd-HHmmss')
    Rename-Item -LiteralPath $Out -NewName ('out-' + $OutName + '-prev-' + $stamp)
}
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$RunsDir = Join-Path $Out 'runs'
New-Item -ItemType Directory -Force -Path $RunsDir | Out-Null
$StatusFile = Join-Path $Out 'status.txt'
$KitStart = Get-Date

# Paths and names that identify this PC or its user, replaced in everything the kit writes for
# sharing. The kit folder first: it is often inside the user profile.
$PrivatePaths = @()
foreach ($pair in @(@($Root, '<kit>'), @($env:USERPROFILE, '<user-profile>'))) {
    if ($pair[0]) { $PrivatePaths += , $pair }
}
$PrivateWords = @($env:COMPUTERNAME, $env:USERNAME) | Where-Object { $_ -and $_.Length -ge 3 }

function Hide-Private([string]$Text) {
    if ([string]::IsNullOrEmpty($Text)) { return $Text }
    foreach ($pair in $script:PrivatePaths) {
        $Text = [regex]::Replace($Text, [regex]::Escape($pair[0]), $pair[1], 'IgnoreCase')
    }
    # Any other profile folder, then the computer and user names as whole words.
    $Text = [regex]::Replace($Text, '(?i)([A-Z]:\\Users\\)[^\\/:*?"<>|\r\n]+', '$1<user>')
    foreach ($word in $script:PrivateWords) {
        $Text = [regex]::Replace($Text, '(?<![A-Za-z0-9])' + [regex]::Escape($word) + '(?![A-Za-z0-9])', '<redacted>', 'IgnoreCase')
    }
    # A new string: Windows PowerShell 5.1 would otherwise serialise a line read by Get-Content
    # with its provider properties (PSPath and so on, which hold the folder) in run.json.
    return [string]::new($Text.ToCharArray())
}

# Rewrite a text file the app wrote (UTF-8) with the private paths and names replaced.
function Hide-PrivateFile([string]$Path) {
    try {
        $text = [System.IO.File]::ReadAllText($Path)
        $clean = Hide-Private $text
        if ($clean -ne $text) {
            [System.IO.File]::WriteAllText($Path, $clean, (New-Object System.Text.UTF8Encoding($false)))
        }
    } catch {
        Note ("Could not clean " + $Path + ": " + $_.Exception.Message)
    }
}

function Note([string]$Message) {
    $line = (Get-Date).ToString('HH:mm:ss', $Inv) + ' ' + (Hide-Private $Message)
    Write-Host $line
    Add-Content -LiteralPath $StatusFile -Value $line
}

# No PowerShell transcript: its header names the user and the computer. status.txt has the steps.
Note "Recordbox performance kit, mode $Mode, root $Root"

# Sandbox: data on the sandbox's own disk (SQLite WAL on the mapped folder is avoided); logs
# are copied out. Host: data in the kit folder, so nothing is written outside it.
if ($Mode -eq 'sandbox') {
    $DataRoot = Join-Path $env:USERPROFILE 'rb-perf-data'
} else {
    $DataRoot = Join-Path $Out 'data'
}
$TmpDir = Join-Path $Out 'tmp'
$CacheDir = Join-Path $Out 'cache'
New-Item -ItemType Directory -Force -Path $DataRoot, $TmpDir, $CacheDir | Out-Null

$Summary = [ordered]@{ mode = $Mode; started = $KitStart.ToString('s', $Inv); runs = @() }
$Failed = $false

try {
    # ------------------------------------------------------------ the release ZIP
    $zips = @(Get-ChildItem -LiteralPath $Root -File | Where-Object { $_.Name -match '^Recordbox-.+-windows-x86_64\.zip$' } |
            Sort-Object LastWriteTime -Descending)
    if ($zips.Count -eq 0) { throw "No Recordbox-<version>-windows-x86_64.zip in $Root" }
    $zip = $zips[0]
    if ($zips.Count -gt 1) { Note ("Several ZIPs found; using the newest: " + $zip.Name) }
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip.FullName).Hash.ToLowerInvariant()
    $check = 'not checked: no SHA256SUMS beside the ZIP'
    $sums = Join-Path $Root 'SHA256SUMS'
    if (Test-Path -LiteralPath $sums) {
        $line = Get-Content -LiteralPath $sums | Where-Object { $_ -match ('\s\*?' + [regex]::Escape($zip.Name) + '\s*$') } |
            Select-Object -First 1
        if (-not $line) {
            $check = 'ZIP name not listed in SHA256SUMS'
        } else {
            $expected = ($line.Trim() -split '\s+')[0].ToLowerInvariant()
            if ($expected -ne $hash) { throw "SHA-256 of $($zip.Name) is $hash; SHA256SUMS says $expected" }
            $check = 'matches SHA256SUMS'
        }
    }
    Note "ZIP $($zip.Name) sha256 $hash ($check)"

    $appDir = Join-Path (Join-Path $Root 'app') $zip.BaseName
    $marker = Join-Path $appDir 'kit-extracted-from.txt'
    $want = $zip.Name + ' ' + $hash
    $reuse = (Test-Path -LiteralPath $marker) -and ((Get-Content -LiteralPath $marker -Raw).Trim() -eq $want)
    if (-not $reuse) {
        if (Test-Path -LiteralPath $appDir) {
            # An interrupted or different extraction: set it aside, never delete it.
            Rename-Item -LiteralPath $appDir -NewName ($zip.BaseName + '-stale-' + (Get-Date).ToString('yyyyMMddHHmmss', $Inv))
        }
        New-Item -ItemType Directory -Force -Path $appDir | Out-Null
        Note "Extracting to $appDir"
        try {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            [System.IO.Compression.ZipFile]::ExtractToDirectory($zip.FullName, $appDir)
        } catch {
            Note "ZipFile extraction failed ($($_.Exception.Message)); trying Expand-Archive"
            Expand-Archive -LiteralPath $zip.FullName -DestinationPath $appDir -Force
        }
        Set-Content -LiteralPath $marker -Value $want
    }
    $exeItem = Get-ChildItem -LiteralPath $appDir -Recurse -File -Filter 'recordbox.exe' | Select-Object -First 1
    if (-not $exeItem) { throw "recordbox.exe not found under $appDir" }
    $Exe = $exeItem.FullName
    Note "Executable $Exe"

    # ------------------------------------------------------------ system description (read-only)
    $sys = [ordered]@{ mode = $Mode; zip = $zip.Name; zip_sha256 = $hash; zip_check = $check; exe = (Hide-Private $Exe) }
    try {
        $manifestFile = Get-ChildItem -LiteralPath $appDir -Recurse -File -Filter 'runtime-manifest.json' | Select-Object -First 1
        if ($manifestFile) {
            $manifest = Get-Content -LiteralPath $manifestFile.FullName -Raw | ConvertFrom-Json
            $sys.version = $manifest.version
            $sys.source_commit = $manifest.source.commit
        }
    } catch { $sys.manifest_error = Hide-Private $_.Exception.Message }
    try {
        $os = Get-CimInstance Win32_OperatingSystem
        $sys.os = (F '{0} {1} (build {2})' @($os.Caption, $os.Version, $os.BuildNumber))
        $cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
        $sys.cpu = (F '{0}, {1} cores, {2} logical' @($cpu.Name.Trim(), $cpu.NumberOfCores, $cpu.NumberOfLogicalProcessors))
        $sys.memory_gb = [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB, 1)
        $sys.gpus = @(Get-CimInstance Win32_VideoController | ForEach-Object {
                F '{0} | driver {1} | {2}x{3} @ {4} Hz' @($_.Name, $_.DriverVersion, $_.CurrentHorizontalResolution, $_.CurrentVerticalResolution, $_.CurrentRefreshRate)
            })
    } catch { $sys.cim_error = Hide-Private $_.Exception.Message }
    $sys.logical_processors = [Environment]::ProcessorCount
    $sys | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $Out 'system.json')
    $Summary.system = $sys

    # ------------------------------------------------------------ memory reader (psapi, read-only)
    $script:MemReader = $false
    try {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class RbProcMem {
    [StructLayout(LayoutKind.Sequential)]
    public struct Counters {
        public uint cb;
        public uint PageFaultCount;
        public UIntPtr PeakWorkingSetSize;
        public UIntPtr WorkingSetSize;
        public UIntPtr QuotaPeakPagedPoolUsage;
        public UIntPtr QuotaPagedPoolUsage;
        public UIntPtr QuotaPeakNonPagedPoolUsage;
        public UIntPtr QuotaNonPagedPoolUsage;
        public UIntPtr PagefileUsage;
        public UIntPtr PeakPagefileUsage;
        public UIntPtr PrivateUsage;
    }
    [DllImport("psapi.dll", SetLastError = true)]
    private static extern bool GetProcessMemoryInfo(IntPtr process, ref Counters counters, uint size);
    public static ulong[] Read(IntPtr process) {
        Counters c = new Counters();
        c.cb = (uint)Marshal.SizeOf(typeof(Counters));
        if (!GetProcessMemoryInfo(process, ref c, c.cb)) { return null; }
        return new ulong[] { c.PageFaultCount, c.PrivateUsage.ToUInt64(), c.WorkingSetSize.ToUInt64(), c.PeakWorkingSetSize.ToUInt64() };
    }
    // -MinimizeAfterS: SW_MINIMIZE (6) on the main window, and whether it is minimised.
    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr window, int command);
    [DllImport("user32.dll")]
    public static extern bool IsIconic(IntPtr window);
}
'@
        $script:MemReader = $true
    } catch {
        Note "No psapi reader ($($_.Exception.Message)); memory from Get-Process, no page faults, no minimising"
    }

    # ------------------------------------------------------------ the synthetic track
    # Same signal as packaging/memory_growth.py write_playback_track: 124 BPM kick over a chord,
    # 16-bit stereo 44.1 kHz, long enough that the transport never stops during a run.
    $Wav = Join-Path $CacheDir 'night-drive-150s.wav'
    $rate = 44100
    $beat = [int][math]::Round($rate * 60.0 / 124.0)
    $one = New-Object byte[] ($beat * 4)
    for ($i = 0; $i -lt $beat; $i++) {
        $t = $i / $rate
        $decay = 1.0 - $t / 0.08
        if ($decay -lt 0) { $decay = 0.0 }
        $kick = [math]::Sin(2 * [math]::PI * 55 * $t) * $decay
        $chord = 0.15 * ([math]::Sin(2 * [math]::PI * 220 * $t) + [math]::Sin(2 * [math]::PI * 277.2 * $t))
        $l = [BitConverter]::GetBytes([int16][math]::Truncate(9000 * ($kick + $chord)))
        $r = [BitConverter]::GetBytes([int16][math]::Truncate(9000 * (0.9 * $kick + $chord)))
        $o = $i * 4
        $one[$o] = $l[0]; $one[$o + 1] = $l[1]; $one[$o + 2] = $r[0]; $one[$o + 3] = $r[1]
    }
    $dataLen = [int](150 * $rate) * 4
    $stream = [System.IO.File]::Open($Wav, [System.IO.FileMode]::Create)
    $w = New-Object System.IO.BinaryWriter($stream)
    $ascii = [System.Text.Encoding]::ASCII
    $w.Write($ascii.GetBytes('RIFF')); $w.Write([uint32](36 + $dataLen)); $w.Write($ascii.GetBytes('WAVEfmt '))
    $w.Write([uint32]16); $w.Write([uint16]1); $w.Write([uint16]2); $w.Write([uint32]$rate)
    $w.Write([uint32]($rate * 4)); $w.Write([uint16]4); $w.Write([uint16]16)
    $w.Write($ascii.GetBytes('data')); $w.Write([uint32]$dataLen)
    $left = $dataLen
    while ($left -gt 0) {
        $n = [math]::Min($left, $one.Length)
        $w.Write($one, 0, $n)
        $left -= $n
    }
    $w.Flush(); $w.Close()
    Note ("Synthetic track written: " + (Get-Item -LiteralPath $Wav).Length + ' bytes')
} catch {
    Note ("SETUP FAILED: " + $_.Exception.Message)
    $Failed = $true
}

# ------------------------------------------------------------ one run
function Invoke-Run {
    param(
        [string]$Name,
        [string]$Renderer,
        [hashtable]$Vars,
        [bool]$Screenshot = $true,
        [bool]$Track = $false,
        [int]$TimeoutS = 150,
        [int]$CloseAfterS = 0,
        # idle (nothing loaded), paced (playback, only the app's own redraw schedule), forced
        # (the bench redraws every frame) or normal (a normal start); the analyser compares
        # memory per frame only between runs of one kind.
        [ValidateSet('idle', 'paced', 'forced', 'normal')][string]$Kind = 'forced'
    )
    $dir = Join-Path $RunsDir $Name
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $data = Join-Path $DataRoot $Name
    if (Test-Path -LiteralPath $data) {
        Rename-Item -LiteralPath $data -NewName ($Name + '-old-' + (Get-Date).ToString('HHmmss', $Inv))
    }
    New-Item -ItemType Directory -Force -Path $data | Out-Null
    if ($Track) {
        $tracks = Join-Path $data 'Demo Tracks'
        New-Item -ItemType Directory -Force -Path $tracks | Out-Null
        Copy-Item -LiteralPath $Wav -Destination (Join-Path $tracks 'Demo Loop 1 - Night Drive.wav')
    }
    $csv = Join-Path $dir 'frame-stats.csv'
    foreach ($k in @('PREPDECK_BENCH', 'PREPDECK_IDLE_PROBE', 'PREPDECK_SHOT_TRACK', 'PREPDECK_SHOT_VIEW',
            'PREPDECK_SHOT_DECKS', 'PREPDECK_SHOT_STEMS', 'PREPDECK_SHOT_SYNC', 'RECORDBOX_MESH_BATCHING',
            'RECORDBOX_GL_DEBUG_OUTPUT', 'SHIM_MCCOMPAT') + @($Extra.Keys)) {
        Remove-Item -LiteralPath ('Env:' + $k) -ErrorAction SilentlyContinue
    }
    $env:PREPDECK_DATA = $data
    $env:PREPDECK_MIDI = 'off'
    $env:RECORDBOX_FRAME_STATS = $csv
    # The run's own variables win over -ExtraEnv; both are recorded in run.json.
    $all = @{}
    foreach ($k in $Extra.Keys) { $all[$k] = $Extra[$k] }
    foreach ($k in $Vars.Keys) { $all[$k] = $Vars[$k] }
    $Vars = $all
    foreach ($k in $Vars.Keys) { Set-Item -LiteralPath ('Env:' + $k) -Value $Vars[$k] }
    $argList = @('--renderer', $Renderer)
    if ($Screenshot) { $argList += @('--screenshot', (Join-Path $dir 'window.png')) }
    $quoted = @($argList | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } })
    $shownVars = [ordered]@{}
    foreach ($k in ($Vars.Keys | Sort-Object)) { $shownVars[$k] = Hide-Private ([string]$Vars[$k]) }
    $run = [ordered]@{ name = $Name; kind = $Kind; renderer = $Renderer; screenshot_mode = $Screenshot; vars = $shownVars
        args = (Hide-Private ($quoted -join ' ')) }
    Note ("Run $Name : " + $run.args + ' ' + (($Vars.Keys | ForEach-Object { $_ + '=' + $Vars[$_] }) -join ' '))

    # Child temp files stay inside the kit folder.
    $oldTemp = $env:TEMP; $oldTmp = $env:TMP
    $env:TEMP = $TmpDir; $env:TMP = $TmpDir
    $memCsv = Join-Path $dir 'memory.csv'
    Set-Content -LiteralPath $memCsv -Value 't_s,private_mb,working_set_mb,peak_working_set_mb,page_faults,cpu_s,handles,threads'
    $t0 = Get-Date
    try {
        $p = Start-Process -FilePath $Exe -ArgumentList $quoted -WorkingDirectory $dir -PassThru `
            -RedirectStandardOutput (Join-Path $dir 'stdout.txt') -RedirectStandardError (Join-Path $dir 'stderr.txt')
    } finally {
        $env:TEMP = $oldTemp; $env:TMP = $oldTmp
    }
    $null = $p.Handle  # keeps the handle so ExitCode stays readable
    $firstCsv = $null
    $closeSent = $null
    $forced = $false
    $lastSample = -1.0
    $minimized = $null
    $minimizeTries = 0
    while (-not $p.HasExited) {
        $el = ((Get-Date) - $t0).TotalSeconds
        if ($null -eq $firstCsv -and (Test-Path -LiteralPath $csv)) { $firstCsv = $el }
        if ($el - $lastSample -ge 1.0) {
            $lastSample = $el
            try {
                $p.Refresh()
                $m = $null
                if ($script:MemReader) { $m = [RbProcMem]::Read($p.Handle) }
                if ($m) {
                    $faults = $m[0]; $priv = $m[1]; $ws = $m[2]; $peak = $m[3]
                } else {
                    $faults = ''; $priv = $p.PrivateMemorySize64; $ws = $p.WorkingSet64; $peak = $p.PeakWorkingSet64
                }
                Add-Content -LiteralPath $memCsv -Value (F '{0:F1},{1:F2},{2:F2},{3:F2},{4},{5:F3},{6},{7}' @(
                        $el, ($priv / 1MB), ($ws / 1MB), ($peak / 1MB), $faults, $p.TotalProcessorTime.TotalSeconds,
                        $p.HandleCount, $p.Threads.Count))
            } catch { }
        }
        if ($MinimizeAfterS -gt 0 -and $script:MemReader -and $null -eq $minimized -and $minimizeTries -lt 20 -and
            $el -ge $MinimizeAfterS) {
            # The main window can appear late: try again on the next passes, at most 20 times.
            $minimizeTries++
            $p.Refresh()
            $window = $p.MainWindowHandle
            if ($window -ne [IntPtr]::Zero) {
                [void][RbProcMem]::ShowWindow($window, 6)
                Start-Sleep -Milliseconds 300
                if ([RbProcMem]::IsIconic($window)) {
                    $minimized = [math]::Round(((Get-Date) - $t0).TotalSeconds, 1)
                    Note (F 'Run {0}: window minimised at {1} s' @($Name, $minimized))
                }
            }
        }
        if ($CloseAfterS -gt 0 -and $null -eq $closeSent -and $el -ge $CloseAfterS) {
            # Graceful close: WM_CLOSE to the main window; Recordbox saves the frame stats on exit.
            $closeSent = $el
            [void]$p.CloseMainWindow()
        }
        if ($el -ge $TimeoutS) {
            if ($null -eq $closeSent) {
                $closeSent = $el
                [void]$p.CloseMainWindow()
            }
            if ($el -ge $TimeoutS + 15) {
                $forced = $true
                Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
                break
            }
        }
        Start-Sleep -Milliseconds 250
    }
    $p.WaitForExit(10000) | Out-Null
    if ($p.HasExited) { $run.exit_code = $p.ExitCode } else { $run.exit_code = 'still running' }
    $run.seconds = [math]::Round(((Get-Date) - $t0).TotalSeconds, 1)
    $run.first_frame_stats_s = $firstCsv
    $run.close_sent_s = $closeSent
    $run.forced_stop = $forced
    if ($MinimizeAfterS -gt 0) {
        # Requested and when it happened (null: the window was never minimised).
        $run.minimize_after_s = $MinimizeAfterS
        $run.minimized_s = $minimized
    }
    # The app's own lines: startup time, idle probe, bench summary, saved frame stats.
    $err = Join-Path $dir 'stderr.txt'
    if (Test-Path -LiteralPath $err) {
        $run.app_lines = @(Get-Content -LiteralPath $err -ErrorAction SilentlyContinue | Where-Object {
                $_ -match '^(bench:|idle:|Frame stats|renderer:|graphics:)'
            } | Select-Object -First 30 | ForEach-Object { Hide-Private ([string]$_) })
    }
    $logs = Join-Path $data 'logs'
    if (Test-Path -LiteralPath $logs) {
        Copy-Item -LiteralPath $logs -Destination (Join-Path $dir 'logs') -Recurse -Force -ErrorAction SilentlyContinue
    }
    # The copies to share: no user profile, user name, computer name or kit location.
    foreach ($text in @('stderr.txt', 'stdout.txt')) {
        $file = Join-Path $dir $text
        if (Test-Path -LiteralPath $file) { Hide-PrivateFile $file }
    }
    $logCopy = Join-Path $dir 'logs'
    if (Test-Path -LiteralPath $logCopy) {
        Get-ChildItem -LiteralPath $logCopy -Recurse -File -Filter '*.log' | ForEach-Object { Hide-PrivateFile $_.FullName }
    }
    # The throwaway profile keeps its library and logs; only the large WAVs go.
    $demo = Join-Path $data 'Demo Tracks'
    if (Test-Path -LiteralPath $demo) { Remove-Item -LiteralPath $demo -Recurse -Force -ErrorAction SilentlyContinue }
    $run | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $dir 'run.json')
    Note (F 'Run {0} ended: exit {1}, {2} s, forced {3}' @($Name, $run.exit_code, $run.seconds, $forced))
    $script:Summary.runs += , $run
    Start-Sleep -Seconds 2
}

# ------------------------------------------------------------ the runs
# Per renderer, about 3.5 minutes: idle (no deck loaded), capped playback with the default and
# the other mesh joining, forced-redraw bench. Sandbox adds a normal start (about 1 minute).
$PlayS = [string]$PlaySeconds
$PlayTo = $PlaySeconds + 115
$BudgetS = 13 * 60 + 4 * [math]::Max(0, $PlaySeconds - 35) + $(if ($GlModes) { 6 * 60 } else { 0 })
if ($Extra.Count -gt 0) { Note ('Extra environment for every run: ' + (($Extra.Keys | ForEach-Object { $_ + '=' + $Extra[$_] }) -join ' ')) }
if ($PlayOnly) { Note 'Paced play-* runs only (-PlayOnly)' }
if ($MinimizeAfterS -gt 0) { Note "Each Recordbox window is minimised $MinimizeAfterS s after its start (-MinimizeAfterS)" }
if (-not $Failed) {
    foreach ($r in $Renderers) {
        if ($r -eq 'd3d12') { $alt = '1'; $altName = 'joined' } else { $alt = '0'; $altName = 'nobatch' }
        $play = @{ PREPDECK_BENCH = '36000'; PREPDECK_IDLE_PROBE = $PlayS; PREPDECK_SHOT_TRACK = 'Night Drive'; PREPDECK_SHOT_VIEW = 'performance' }
        $bench = @{ PREPDECK_BENCH = '900'; PREPDECK_SHOT_TRACK = 'Night Drive'; PREPDECK_SHOT_VIEW = 'performance' }
        $plan = @(
            @{ n = "idle-$r"; v = @{ PREPDECK_BENCH = '36000'; PREPDECK_IDLE_PROBE = '25'; PREPDECK_SHOT_TRACK = 'zz-no-such-track'; PREPDECK_SHOT_VIEW = 'performance' }; t = $false; to = 120; k = 'idle' }
        )
        if ($GlModes -and $r -eq 'opengl') {
            foreach ($m in @('off', 'unfiltered', 'muted')) {
                $pv = $play.Clone(); $pv['RECORDBOX_GL_DEBUG_OUTPUT'] = $m
                $bv = $bench.Clone(); $bv['RECORDBOX_GL_DEBUG_OUTPUT'] = $m
                $plan += @{ n = "play-$r-gl-$m"; v = $pv; t = $true; to = $PlayTo; k = 'paced' }
                $plan += @{ n = "bench-$r-gl-$m"; v = $bv; t = $true; to = 150; k = 'forced' }
            }
        } else {
            $altv = $play.Clone(); $altv['RECORDBOX_MESH_BATCHING'] = $alt
            $plan += @{ n = "play-$r"; v = $play.Clone(); t = $true; to = $PlayTo; k = 'paced' }
            $plan += @{ n = "play-$r-$altName"; v = $altv; t = $true; to = $PlayTo; k = 'paced' }
            $plan += @{ n = "bench-$r"; v = $bench.Clone(); t = $true; to = 150; k = 'forced' }
        }
        if ($PlayOnly) { $plan = @($plan | Where-Object { $_.n -like 'play-*' }) }
        foreach ($item in $plan) {
            if (((Get-Date) - $KitStart).TotalSeconds -gt $BudgetS) { Note "Time budget reached; skipping $($item.n)"; continue }
            try {
                Invoke-Run -Name $item.n -Renderer $r -Vars $item.v -Track $item.t -TimeoutS $item.to -Kind $item.k
            } catch {
                Note ("Run $($item.n) FAILED: " + $_.Exception.Message)
            }
        }
    }
    if ($Mode -eq 'sandbox' -and -not $PlayOnly -and ((Get-Date) - $KitStart).TotalSeconds -le $BudgetS) {
        # A normal start in a front window: demo import and background analysis, then idle.
        # Sandbox only: on a real PC a normal start could do more than this test should.
        try {
            Invoke-Run -Name 'normal-start-d3d12' -Renderer 'd3d12' -Vars @{} -Screenshot $false -TimeoutS 75 -CloseAfterS 50 -Kind 'normal'
        } catch {
            Note ("Run normal-start-d3d12 FAILED: " + $_.Exception.Message)
        }
    }
}

$Summary.finished = (Get-Date).ToString('s', $Inv)
$Summary.total_seconds = [math]::Round(((Get-Date) - $KitStart).TotalSeconds, 1)
$Summary.setup_failed = $Failed
$Summary | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $Out 'summary.json')
Note (F 'Finished in {0} s' @($Summary.total_seconds))
Set-Content -LiteralPath (Join-Path $Out 'done.txt') -Value (F 'done {0} after {1} s, setup_failed={2}, runs={3}' @(
        $Summary.finished, $Summary.total_seconds, $Failed, $Summary.runs.Count))

if ($Mode -eq 'sandbox' -and $env:USERNAME -eq 'WDAGUtilityAccount' -and
    -not (Test-Path -LiteralPath (Join-Path $Root 'keep-sandbox-open.txt'))) {
    # Results are in the mapped folder; the sandbox itself is discarded. WDAGUtilityAccount is
    # the account Windows Sandbox runs as, so a run started by mistake on a real PC never shuts it down.
    shutdown.exe /s /t 20
}
