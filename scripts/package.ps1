#Requires -Version 5.1
<#
.SYNOPSIS
Build the Vaultkey Windows release artifacts.

.DESCRIPTION
Builds the release executable, a portable ZIP and a per-user NSIS installer
into dist\. The installer layout lives in installer\vaultkey.nsi. NSIS 3.x
(makensis.exe) is required for the installer; the portable ZIP needs no
extra tools.

.PARAMETER SkipBuild
Use the existing target\release\vaultkey.exe instead of running cargo.

.PARAMETER SkipZip
Do not produce the portable ZIP.

.PARAMETER SkipInstaller
Do not produce the NSIS Setup EXE.

.PARAMETER NsisPath
Explicit path to makensis.exe. Auto-detected on PATH, Program Files (x86)
and Program Files when omitted.

.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package.ps1
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$SkipZip,
    [switch]$SkipInstaller,
    [string]$NsisPath
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($root)) {
    throw 'Could not resolve the repository root from the script location.'
}

function Invoke-NativeChecked {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [string[]]$Arguments = @()
    )
    # PowerShell 5.1 can turn native stderr into a terminating error when
    # ErrorActionPreference is Stop, so relax it only around the invocation.
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $FilePath @Arguments
    } finally {
        $ErrorActionPreference = $previous
    }
    if ($LASTEXITCODE -ne 0) {
        throw "$FilePath exited with code $LASTEXITCODE"
    }
}

$cargoToml = Join-Path $root 'Cargo.toml'
$cargoText = [System.IO.File]::ReadAllText($cargoToml, [System.Text.Encoding]::UTF8)
if ($cargoText -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
    throw 'Could not read the package version from Cargo.toml.'
}
$version = $Matches[1]
if ($version -notmatch '^\d+\.\d+\.\d+$') {
    throw "Cargo.toml version '$version' is not a three-part numeric version."
}

$exePath = Join-Path $root 'target\release\vaultkey.exe'
$distDir = Join-Path $root 'dist'

if (-not $SkipBuild) {
    Write-Host '==> cargo build --release --locked'
    Push-Location $root
    try {
        Invoke-NativeChecked -FilePath 'cargo' -Arguments @('build', '--release', '--locked')
    } finally {
        Pop-Location
    }
}
if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
    throw "Release executable not found: $exePath (run without -SkipBuild first)."
}

New-Item -ItemType Directory -Force -Path $distDir | Out-Null
$built = @()

if (-not $SkipZip) {
    Write-Host '==> portable ZIP'
    $stageRoot = Join-Path $root '.tmp\package'
    $stageFull = [System.IO.Path]::GetFullPath($stageRoot)
    $expectedStage = [System.IO.Path]::GetFullPath((Join-Path $root '.tmp\package'))
    if ($stageFull -ne $expectedStage) {
        throw "Refusing to clean unexpected staging path: $stageFull"
    }
    if (Test-Path -LiteralPath $stageFull) {
        Remove-Item -LiteralPath $stageFull -Recurse -Force
    }
    $portableDir = Join-Path $stageFull "Vaultkey-$version"
    New-Item -ItemType Directory -Force -Path $portableDir | Out-Null
    Copy-Item -LiteralPath $exePath -Destination (Join-Path $portableDir 'vaultkey.exe') -Force
    Copy-Item -LiteralPath (Join-Path $root 'README.md') -Destination $portableDir -Force
    Copy-Item -LiteralPath (Join-Path $root 'docs') -Destination $portableDir -Recurse -Force
    $zipPath = Join-Path $distDir "Vaultkey-$version-portable.zip"
    if (Test-Path -LiteralPath $zipPath) {
        Remove-Item -LiteralPath $zipPath -Force
    }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $portableDir,
        $zipPath,
        [System.IO.Compression.CompressionLevel]::Optimal,
        $true
    )
    Remove-Item -LiteralPath $stageFull -Recurse -Force
    $built += $zipPath
}

if (-not $SkipInstaller) {
    Write-Host '==> NSIS installer'
    if ([string]::IsNullOrWhiteSpace($NsisPath)) {
        $candidates = @(
            (Join-Path ${env:ProgramFiles(x86)} 'NSIS\makensis.exe'),
            (Join-Path $env:ProgramFiles 'NSIS\makensis.exe')
        )
        $command = Get-Command 'makensis.exe' -ErrorAction SilentlyContinue
        if ($null -ne $command) {
            $NsisPath = $command.Source
        } else {
            foreach ($candidate in $candidates) {
                if (-not [string]::IsNullOrWhiteSpace($candidate) -and (Test-Path -LiteralPath $candidate -PathType Leaf)) {
                    $NsisPath = $candidate
                    break
                }
            }
        }
    }
    if ([string]::IsNullOrWhiteSpace($NsisPath) -or -not (Test-Path -LiteralPath $NsisPath -PathType Leaf)) {
        throw 'makensis.exe (NSIS 3.x) was not found. Install NSIS or pass -NsisPath.'
    }
    $installerPath = Join-Path $distDir "Vaultkey-Setup-$version.exe"
    if (Test-Path -LiteralPath $installerPath) {
        Remove-Item -LiteralPath $installerPath -Force
    }
    $nsisScript = Join-Path $root 'installer\vaultkey.nsi'
    Invoke-NativeChecked -FilePath $NsisPath -Arguments @(
        '/V2',
        "/DSOURCE_EXE=$exePath",
        "/DOUTPUT_EXE=$installerPath",
        "/DROOT=$root",
        "/DAPP_VERSION=$version",
        $nsisScript
    )
    if (-not (Test-Path -LiteralPath $installerPath -PathType Leaf)) {
        throw "NSIS did not produce $installerPath"
    }
    $built += $installerPath
}

if ($built.Count -eq 0) {
    Write-Host 'Nothing to do (all artifacts were skipped).'
    exit 0
}

$manifestPath = Join-Path $distDir 'SHA256SUMS.txt'
$manifestLines = @()
foreach ($file in $built) {
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
    $manifestLines += "$hash  $(Split-Path -Leaf $file)"
}
[System.IO.File]::WriteAllText(
    $manifestPath,
    (($manifestLines -join "`r`n") + "`r`n"),
    (New-Object System.Text.UTF8Encoding($false))
)

Write-Host ''
Write-Host "Vaultkey $version packaging complete:"
foreach ($file in $built) {
    $sizeMb = (Get-Item -LiteralPath $file).Length / 1MB
    Write-Host ("  {0}  ({1:N1} MB)" -f $file, $sizeMb)
}
Write-Host "  $manifestPath"
