<#
.SYNOPSIS
Keeps rekordbox-db-helper's targeted statistics in your rekordbox library, on a schedule.

.DESCRIPTION
-Install copies the helper to %LOCALAPPDATA%\Programs\rekordbox-db-helper and registers the
scheduled task "rekordbox statistics check" for you (not for every user). The task runs
weekly and at logon:

    rekordbox-db-helper optimize --profile targeted --if-needed --keep-backups N

While rekordbox, rekordboxAgent or recordbox is running it skips without reading the library,
and while the rows are in place it changes nothing; the next run checks again. Each run is
added to schedule.log in the install folder.

-Status shows the task, the library and the end of the log. -RunNow starts the installed
task. -RunNow -Library PATH calls the helper directly and works without installation.
-Uninstall removes the task and the installed copy. Library backups are never removed by
-Uninstall.

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File .\schedule-windows.ps1 -Install

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File .\schedule-windows.ps1 -Install -KeepBackups 2 -Day Friday -At 18:30

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File .\schedule-windows.ps1 -RunNow
Start the installed task with its saved library path and backup count.

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File .\schedule-windows.ps1 -Status
#>
[CmdletBinding(DefaultParameterSetName = 'Status')]
param(
    [Parameter(ParameterSetName = 'Install', Mandatory)][switch]$Install,
    [Parameter(ParameterSetName = 'Uninstall', Mandatory)][switch]$Uninstall,
    [Parameter(ParameterSetName = 'RunNow', Mandatory)][switch]$RunNow,
    [Parameter(ParameterSetName = 'Status')][switch]$Status,
    # How many of the helper's own backups to keep beside master.db (at least 1).
    [Parameter(ParameterSetName = 'Install')][Parameter(ParameterSetName = 'RunNow')]
    [ValidateRange(1, 50)][int]$KeepBackups = 3,
    [Parameter(ParameterSetName = 'Install')]
    [ValidateSet('Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday')]
    [string]$Day = 'Sunday',
    # Local time, HH:mm.
    [Parameter(ParameterSetName = 'Install')][ValidatePattern('^([01]\d|2[0-3]):[0-5]\d$')][string]$At = '09:00',
    [Parameter(ParameterSetName = 'Install')][switch]$NoLogonRun,
    # A master.db other than rekordbox's usual one for this user.
    [Parameter(ParameterSetName = 'Install')][Parameter(ParameterSetName = 'RunNow')]
    [Parameter(ParameterSetName = 'Status')][string]$Library
)

$ErrorActionPreference = 'Stop'
$TaskName = 'rekordbox statistics check'
$InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\rekordbox-db-helper'
$Log = Join-Path $InstallDir 'schedule.log'

if ($PSBoundParameters.ContainsKey('Library')) {
    if ([string]::IsNullOrWhiteSpace($Library) -or $Library -match '["\r\n]') {
        throw 'Give a valid path to master.db with -Library.'
    }
    $provider = $drive = $null
    $Library = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Library, [ref]$provider, [ref]$drive)
    if ($provider.Name -ne 'FileSystem' -or -not $Library) { throw 'Give a filesystem path to master.db.' }
}

function Get-Helper([string]$Folder) {
    $exe = Join-Path $Folder 'rekordbox-db-helper.exe'
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw "rekordbox-db-helper.exe is not in $Folder. Run this script from the extracted folder."
    }
    $exe
}

function Write-Log([string[]]$Lines) {
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $stamp = Get-Date -Format 'yyyy-MM-dd HH:mm:ss'
    Add-Content -LiteralPath $Log -Encoding UTF8 -Value ($Lines | ForEach-Object { "$stamp  $_" })
    # Keep the log short: the last 2,000 lines are plenty for a weekly task.
    $all = @(Get-Content -LiteralPath $Log -Encoding UTF8)
    if ($all.Count -gt 2000) {
        Set-Content -LiteralPath $Log -Encoding UTF8 -Value $all[-2000..-1]
    }
}

function Invoke-Helper([string]$Exe, [string[]]$Arguments) {
    # Windows PowerShell 5.1 turns a native program's stderr into errors; the helper prints
    # its warnings there, so collect them as text instead of stopping.
    $ErrorActionPreference = 'Continue'
    $output = & $Exe @Arguments 2>&1 | ForEach-Object { "$_" }
    [pscustomobject]@{ Code = $LASTEXITCODE; Output = @($output) }
}

switch ($PSCmdlet.ParameterSetName) {
    'Install' {
        # Every registered action names its target, so it cannot start itself recursively.
        if (-not $Library) { $Library = Join-Path $env:APPDATA 'Pioneer\rekordbox\master.db' }
        $source = Get-Helper $PSScriptRoot
        New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
        if ((Resolve-Path -LiteralPath $PSScriptRoot).Path -ne (Resolve-Path -LiteralPath $InstallDir).Path) {
            Get-ChildItem -LiteralPath $PSScriptRoot -File | Copy-Item -Destination $InstallDir -Force
        }
        # Files from a downloaded ZIP carry the internet zone mark; the copies are now yours.
        Get-ChildItem -LiteralPath $InstallDir -File | Unblock-File
        $exe = Get-Helper $InstallDir
        $check = Invoke-Helper $exe @('help')
        if ($check.Code -ne 0) { throw "The helper does not start: $($check.Output -join ' ')" }

        $script = Join-Path $InstallDir 'schedule-windows.ps1'
        $arguments = "-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$script`" -RunNow -KeepBackups $KeepBackups"
        $arguments += " -Library `"$Library`""
        $action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument $arguments -WorkingDirectory $InstallDir
        $triggers = @(New-ScheduledTaskTrigger -Weekly -DaysOfWeek $Day -At $At)
        if (-not $NoLogonRun) {
            $logon = New-ScheduledTaskTrigger -AtLogOn -User "$env:USERDOMAIN\$env:USERNAME"
            # Give rekordbox a chance not to be open yet, and the disk a moment after logon.
            $logon.Delay = 'PT2M'
            $triggers += $logon
        }
        $settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
            -ExecutionTimeLimit (New-TimeSpan -Minutes 30) -MultipleInstances IgnoreNew
        $principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive -RunLevel Limited
        Register-ScheduledTask -TaskName $TaskName -Action $action -Trigger $triggers -Settings $settings `
            -Principal $principal -Description 'Re-applies rekordbox-db-helper targeted statistics when they are missing.' -Force | Out-Null
        Write-Log "installed: weekly on $Day at $At$(if (-not $NoLogonRun) { ' and at logon' }), keeping $KeepBackups backups"
        Write-Host "Installed '$TaskName' in $InstallDir"
        Write-Host "It runs weekly on $Day at $At$(if (-not $NoLogonRun) { ' and 2 minutes after logon' }), keeping up to $KeepBackups backups."
        Write-Host "Check it with: powershell -ExecutionPolicy Bypass -File `"$script`" -Status"
    }
    'RunNow' {
        if (-not $Library) {
            if ($PSBoundParameters.ContainsKey('KeepBackups')) {
                throw 'Give -Library when overriding -KeepBackups for a direct run.'
            }
            Start-ScheduledTask -TaskName $TaskName -TaskPath '\' -ErrorAction Stop
            Write-Host "Started '$TaskName'. See $Log"
            return
        }
        $exe = Get-Helper $(if (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'rekordbox-db-helper.exe')) { $PSScriptRoot } else { $InstallDir })
        $arguments = @('optimize', $Library, '--profile', 'targeted', '--if-needed', '--keep-backups', "$KeepBackups")
        $result = Invoke-Helper $exe $arguments
        Write-Log (@("run: exit $($result.Code)") + ($result.Output | ForEach-Object { "  $_" }))
        $result.Output | ForEach-Object { Write-Host $_ }
        exit $result.Code
    }
    'Uninstall' {
        if (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
            Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
            Write-Host "Removed the task '$TaskName'."
        } else {
            Write-Host "No task named '$TaskName'."
        }
        if (Test-Path -LiteralPath $InstallDir) {
            Remove-Item -LiteralPath $InstallDir -Recurse -Force
            Write-Host "Removed $InstallDir. Library backups beside master.db were left in place."
        }
    }
    'Status' {
        $task = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
        if ($task) {
            $info = $task | Get-ScheduledTaskInfo
            Write-Host "Task:        $TaskName ($($task.State))"
            Write-Host "Last run:    $($info.LastRunTime) (result $($info.LastTaskResult))"
            Write-Host "Next run:    $($info.NextRunTime)"
        } else {
            Write-Host "Task:        not installed"
        }
        $folder = if (Test-Path -LiteralPath (Join-Path $InstallDir 'rekordbox-db-helper.exe')) { $InstallDir } else { $PSScriptRoot }
        $exe = Get-Helper $folder
        Write-Host ''
        $arguments = @('status'); if ($Library) { $arguments += $Library }
        (Invoke-Helper $exe $arguments).Output | ForEach-Object { Write-Host $_ }
        if (Test-Path -LiteralPath $Log) {
            Write-Host ''
            Write-Host "Last lines of ${Log}:"
            Get-Content -LiteralPath $Log -Tail 12 -Encoding UTF8 | ForEach-Object { Write-Host "  $_" }
        }
    }
}
