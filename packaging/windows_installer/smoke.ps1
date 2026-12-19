param(
    [Parameter(Mandatory=$true)] [string] $Setup,
    [Parameter(Mandatory=$true)] [string] $Version,
    [Parameter(Mandatory=$true)] [string] $PortableArchive,
    # build.py --upgrade-test: the same payload registered as an earlier version, plus one extra file.
    [Parameter(Mandatory=$true)] [string] $PreviousSetup,
    [Parameter(Mandatory=$true)] [string] $PreviousVersion,
    # Where to write installer.json for release verification (optional).
    [string] $Evidence = ''
)
$ErrorActionPreference = 'Stop'
if ($Version -cnotmatch '^\d+\.\d+\.\d+$' -or $PreviousVersion -cnotmatch '^\d+\.\d+\.\d+$') { throw 'Invalid version' }
if ([version]$PreviousVersion -ge [version]$Version) { throw 'The upgrade check needs an earlier version' }
$Setup = (Resolve-Path -LiteralPath $Setup).Path
$PreviousSetup = (Resolve-Path -LiteralPath $PreviousSetup).Path
$PortableArchive = (Resolve-Path -LiteralPath $PortableArchive).Path
$destination = Join-Path $env:LOCALAPPDATA 'Programs\Recordbox'
$registration = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Recordbox'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Recordbox.lnk'
$previousOnly = Join-Path $destination 'upgrade-test-previous-only.txt'
if ((Test-Path -LiteralPath $destination) -or (Test-Path -LiteralPath $registration) -or
    (Test-Path -LiteralPath $shortcut)) {
    throw 'Run the installer smoke on a fresh Windows user, not an existing installation'
}
$work = Join-Path ([IO.Path]::GetTempPath()) ('Recordbox installer smoke ' + [guid]::NewGuid())
$null = New-Item -ItemType Directory -Path $work
$oldData = $env:PREPDECK_DATA
$env:PREPDECK_DATA = Join-Path $work 'synthetic-profile'
$null = New-Item -ItemType Directory -Path $env:PREPDECK_DATA
$profileSentinel = Join-Path $env:PREPDECK_DATA 'untouched-demo-library.txt'
[IO.File]::WriteAllText($profileSentinel, 'synthetic library sentinel')
# The default library and settings folder must survive too; add one marker file to it.
$defaultData = Join-Path $env:APPDATA 'Recordbox'
$createdDefaultData = -not (Test-Path -LiteralPath $defaultData)
$null = New-Item -ItemType Directory -Force -Path $defaultData
$defaultSentinel = Join-Path $defaultData ('installer-smoke-' + [guid]::NewGuid() + '.txt')
[IO.File]::WriteAllText($defaultSentinel, 'default data folder sentinel')
$unrelated = Join-Path $destination 'unrelated-local-file.txt'

function Invoke-Setup([string] $Path, [string] $Arguments, [string] $WorkingDirectory) {
    $p = Start-Process -FilePath $Path -ArgumentList $Arguments -WorkingDirectory $WorkingDirectory -PassThru
    $null = $p.Handle  # keep the handle so ExitCode is available after a timed wait
    if (-not $p.WaitForExit(300000)) {
        throw "Smoke process timed out: $Path"
    }
    return $p.ExitCode
}

function Invoke-CheckedProcess([string] $Path, [string] $Arguments, [string] $WorkingDirectory) {
    $code = Invoke-Setup $Path $Arguments $WorkingDirectory
    if ($code -ne 0) {
        throw "Smoke process returned ${code}: $Path"
    }
}

function Assert-Installed([string] $Expected) {
    $installed = Get-ItemProperty -LiteralPath $registration
    if ($installed.DisplayVersion -cne $Expected -or $installed.InstallLocation -ine $destination) {
        throw "Uninstall registration does not name Recordbox $Expected in $destination"
    }
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut)
    if (-not (Test-Path -LiteralPath $shortcut) -or $link.TargetPath -ine (Join-Path $destination 'recordbox.exe') -or
        $link.WorkingDirectory -ine $destination) {
        throw 'Start Menu shortcut points to the wrong payload'
    }
}

function Assert-Payload {
    foreach ($relative in $paths) {
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $destination $relative)).Hash -cne
            (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $original $relative)).Hash) {
            throw "Installer payload differs at $relative"
        }
    }
}

function Assert-DataKept {
    if ([IO.File]::ReadAllText($profileSentinel) -cne 'synthetic library sentinel' -or
        [IO.File]::ReadAllText($defaultSentinel) -cne 'default data folder sentinel') {
        throw 'Setup changed the library or settings folder'
    }
    if ((Test-Path -LiteralPath $unrelated) -and
        [IO.File]::ReadAllText($unrelated) -cne 'unrelated install-directory sentinel') {
        throw 'Setup changed an unrelated file in the installation folder'
    }
}

try {
    Expand-Archive -LiteralPath $PortableArchive -DestinationPath $work
    $original = Join-Path $work "Recordbox-$Version-windows-x86_64"
    $manifest = Get-Content -LiteralPath (Join-Path $original 'runtime-manifest.json') -Raw | ConvertFrom-Json
    $paths = @($manifest.files | ForEach-Object { $_.path }) + @('runtime-manifest.json')

    # 1. A simulated earlier Setup installation, with a file this version does not ship.
    Invoke-CheckedProcess $PreviousSetup '/S' $work
    Assert-Installed $PreviousVersion
    if (-not (Test-Path -LiteralPath $previousOnly)) { throw 'The earlier Setup did not install its extra file' }
    [IO.File]::WriteAllText($unrelated, 'unrelated install-directory sentinel')

    # 2. Upgrade in place.
    Invoke-CheckedProcess $Setup '/S' $work
    Assert-Installed $Version
    Assert-Payload
    if (Test-Path -LiteralPath $previousOnly) { throw 'The upgrade left a file only the earlier version installed' }
    if (-not (Test-Path -LiteralPath $unrelated)) { throw 'The upgrade removed an unrelated file' }
    Assert-DataKept
    Invoke-CheckedProcess (Join-Path $destination 'recordbox.exe') '--package-check' $destination

    # 3. The earlier Setup must refuse to replace this version (exit code 3) and change nothing.
    $code = Invoke-Setup $PreviousSetup '/S' $work
    if ($code -ne 3) { throw "The earlier Setup returned $code instead of refusing the downgrade (3)" }
    Assert-Installed $Version
    Assert-Payload
    if (Test-Path -LiteralPath $previousOnly) { throw 'The refused downgrade installed files' }
    Assert-DataKept

    # 4. Running the same Setup again repairs the same payload.
    Invoke-CheckedProcess $Setup '/S' $work
    Assert-Installed $Version
    Assert-Payload
    Assert-DataKept

    # 5. Uninstall removes exactly the packaged files and the registration.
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
    if (-not (Test-Path -LiteralPath $unrelated)) { throw 'Uninstall removed an unrelated file' }
    Assert-DataKept
    Remove-Item -LiteralPath $unrelated
    [IO.Directory]::Delete($destination, $false)

    if ($Evidence) {
        $setupName = Split-Path -Leaf $Setup
        $report = [ordered]@{
            schema = 1
            kind = 'windows-setup'
            installer = $setupName
            installer_sha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $Setup).Hash.ToLowerInvariant()
            archive = (Split-Path -Leaf $PortableArchive)
            archive_sha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $PortableArchive).Hash.ToLowerInvariant()
            source_commit = [string]$manifest.source.commit
            version = $Version
            target = [ordered]@{ platform = 'windows'; architecture = 'x86_64' }
            previous_version = $PreviousVersion
            checks = [ordered]@{
                per_user_install = $true
                start_menu_shortcut = $true
                payload_matches_archive = $true
                package_check = $true
                upgrade_in_place = $true
                previous_only_file_removed = $true
                user_data_kept = $true
                downgrade_refused = $true
                repair_reinstall = $true
                uninstall_keeps_unrelated_files = $true
            }
        }
        # UTF-8 without a byte order mark, as the release verifier reads it.
        [IO.File]::WriteAllText($Evidence, ($report | ConvertTo-Json -Depth 4), (New-Object Text.UTF8Encoding $false))
    }
    Write-Output "Verified Recordbox $Version setup: upgrade from $PreviousVersion, exact payload, package check, refused downgrade, repair and non-recursive uninstall."
} finally {
    $env:PREPDECK_DATA = $oldData
    Remove-Item -LiteralPath $defaultSentinel -ErrorAction SilentlyContinue
    if ($createdDefaultData) { try { [IO.Directory]::Delete($defaultData, $false) } catch { } }
    Remove-Item -LiteralPath $work -Recurse -Force
}
