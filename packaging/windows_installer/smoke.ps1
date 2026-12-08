param(
    [Parameter(Mandatory=$true)] [string] $Setup,
    [Parameter(Mandatory=$true)] [string] $Version,
    [Parameter(Mandatory=$true)] [string] $PortableArchive
)
$ErrorActionPreference = 'Stop'
if ($Version -cnotmatch '^\d+\.\d+\.\d+$') { throw 'Invalid version' }
$Setup = (Resolve-Path -LiteralPath $Setup).Path
$PortableArchive = (Resolve-Path -LiteralPath $PortableArchive).Path
$parent = Join-Path $env:LOCALAPPDATA 'Programs\Recordbox'
$destination = Join-Path $parent $Version
$registration = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Recordbox'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Recordbox.lnk'
if ((Test-Path -LiteralPath $parent) -or (Test-Path -LiteralPath $registration) -or
    (Test-Path -LiteralPath $shortcut)) {
    throw 'Run the installer smoke on a fresh Windows user, not an existing installation'
}
$work = Join-Path ([IO.Path]::GetTempPath()) ('Recordbox installer smoke ' + [guid]::NewGuid())
$null = New-Item -ItemType Directory -Path $work
$oldData = $env:PREPDECK_DATA
$env:PREPDECK_DATA = Join-Path $work 'synthetic-profile'
$null = New-Item -ItemType Directory -Path $env:PREPDECK_DATA
$profileSentinel = Join-Path $env:PREPDECK_DATA 'untouched-demo-library.txt'
$unrelated = Join-Path $destination 'unrelated-local-file.txt'
[IO.File]::WriteAllText($profileSentinel, 'synthetic library sentinel')

function Invoke-CheckedProcess([string] $Path, [string] $Arguments, [string] $WorkingDirectory) {
    $p = Start-Process -FilePath $Path -ArgumentList $Arguments -WorkingDirectory $WorkingDirectory -PassThru
    if (-not $p.WaitForExit(120000)) {
        throw "Smoke process timed out: $Path"
    }
    if ($p.ExitCode -ne 0) {
        throw "Smoke process returned $($p.ExitCode): $Path"
    }
}

try {
    Expand-Archive -LiteralPath $PortableArchive -DestinationPath $work
    $original = Join-Path $work "Recordbox-$Version-windows-x86_64"
    $manifest = Get-Content -LiteralPath (Join-Path $original 'runtime-manifest.json') -Raw | ConvertFrom-Json
    Invoke-CheckedProcess $Setup '/S' $work
    $installed = Get-ItemProperty -LiteralPath $registration
    if ($installed.DisplayVersion -cne $Version -or $installed.InstallLocation -ine $destination) {
        throw 'Uninstall registration does not name the installed version'
    }
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut)
    $entry = Join-Path $destination 'recordbox.exe'
    if (-not (Test-Path -LiteralPath $shortcut) -or $link.TargetPath -ine $entry -or
        $link.WorkingDirectory -ine $destination) {
        throw 'Start Menu shortcut points to the wrong payload'
    }
    $paths = @($manifest.files | ForEach-Object { $_.path }) + @('runtime-manifest.json')
    foreach ($relative in $paths) {
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $destination $relative)).Hash -cne
            (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $original $relative)).Hash) {
            throw "Installer payload differs at $relative"
        }
    }
    Invoke-CheckedProcess $entry '--package-check' $destination
    [IO.File]::WriteAllText($unrelated, 'unrelated install-directory sentinel')
    $uninstaller = Join-Path $destination 'Uninstall.exe'
    Invoke-CheckedProcess $uninstaller '/S' $work
    # NSIS can copy the uninstaller to a temporary directory and return from
    # its original process before that new process finishes.
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while ((Test-Path -LiteralPath $uninstaller) -and [DateTime]::UtcNow -lt $deadline) {
        Start-Sleep -Milliseconds 200
    }
    if ((Test-Path -LiteralPath $uninstaller) -or (Test-Path -LiteralPath $shortcut) -or
        (Test-Path -LiteralPath $registration)) { throw 'Uninstall did not remove installer registration' }
    foreach ($relative in $paths) {
        if (Test-Path -LiteralPath (Join-Path $destination $relative)) {
            throw "Uninstall left packaged file $relative"
        }
    }
    if ([IO.File]::ReadAllText($unrelated) -cne 'unrelated install-directory sentinel' -or
        [IO.File]::ReadAllText($profileSentinel) -cne 'synthetic library sentinel') {
        throw 'Uninstall changed unrelated installed files or profile data'
    }
    Remove-Item -LiteralPath $unrelated
    [IO.Directory]::Delete($destination, $false)
    [IO.Directory]::Delete($parent, $false)
    Write-Output "Verified Recordbox $Version setup, exact payload, package check, and non-recursive uninstall."
} finally {
    $env:PREPDECK_DATA = $oldData
    Remove-Item -LiteralPath $work -Recurse -Force
}
