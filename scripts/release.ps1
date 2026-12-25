<#
.SYNOPSIS
    WorDF automated release packaging script for Windows.
    Builds optimized release binaries, bundles documentation, and computes SHA-256 checksums.

.PARAMETER Flavor
    Which flavor to build: 'all' (default), 'default' (with embedded CJK font), or 'lite' (no embedded font).
#>

[CmdletBinding()]
param (
    [ValidateSet("all", "default", "lite")]
    [string]$Flavor = "all"
)

$ErrorActionPreference = "Stop"

$ProjectRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $ProjectRoot

$CargoToml = Get-Content (Join-Path $ProjectRoot "Cargo.toml") -Raw
if ($CargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
    $Version = $matches[1]
} else {
    Write-Error "Failed to parse package version from Cargo.toml"
    exit 1
}

$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $ProjectRoot "target" }
$ArchName = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "aarch64" } else { "x86_64" }

$DistDir = Join-Path $ProjectRoot "dist"
if (Test-Path $DistDir) {
    Remove-Item -Recurse -Force $DistDir
}
New-Item -ItemType Directory -Path $DistDir | Out-Null

$ChecksumsPath = Join-Path $DistDir "SHA256SUMS.txt"
$Utf8NoBom = [System.Text.UTF8Encoding]::new($false)

Write-Host "==================================================" -ForegroundColor Cyan
Write-Host " WorDF Release Packager - v$Version (windows-$ArchName)" -ForegroundColor Cyan
Write-Host "==================================================" -ForegroundColor Cyan

function Package-Binary([string]$FlavorName, [string[]]$CargoArgs, [string]$ArchiveSuffix) {
    $DisplayFlags = if ($CargoArgs.Count -gt 0) { " " + ($CargoArgs -join " ") } else { "" }
    Write-Host "`n>> Building [$FlavorName] flavor: cargo build --release --locked$DisplayFlags..." -ForegroundColor Yellow
    & cargo build --release --locked @CargoArgs
    if ($LASTEXITCODE -ne 0) {
        Write-Error "Build failed for flavor [$FlavorName]"
        exit $LASTEXITCODE
    }

    $TargetExe = Join-Path $TargetDir "release\wordf.exe"
    if (-not (Test-Path $TargetExe)) {
        Write-Error "Release executable not found: $TargetExe"
        exit 1
    }

    $SizeMb = [math]::Round(((Get-Item $TargetExe).Length / 1MB), 2)
    Write-Host ">> Build succeeded. Binary size: $SizeMb MB" -ForegroundColor Green

    $StagingDir = Join-Path $DistDir "stage_$FlavorName"
    $ThirdPartyDir = Join-Path $StagingDir "THIRD_PARTY_LICENSES"
    New-Item -ItemType Directory -Path $ThirdPartyDir | Out-Null

    Copy-Item $TargetExe -Destination (Join-Path $StagingDir "wordf.exe")
    Copy-Item (Join-Path $ProjectRoot "README.md") -Destination (Join-Path $StagingDir "README.md")
    Copy-Item (Join-Path $ProjectRoot "LICENSE") -Destination (Join-Path $StagingDir "LICENSE")
    Copy-Item (Join-Path $ProjectRoot "patches\docxide-pdf\LICENSE") -Destination (Join-Path $ThirdPartyDir "docxide-pdf-APACHE-2.0.txt")

    if ($ArchiveSuffix -eq "full") {
        Copy-Item (Join-Path $ProjectRoot "assets\fonts\OFL.txt") -Destination (Join-Path $ThirdPartyDir "LXGW-WenKai-Lite-OFL-1.1.txt")
        Copy-Item (Join-Path $ProjectRoot "assets\fonts\NOTICE.txt") -Destination (Join-Path $ThirdPartyDir "LXGW-WenKai-Lite-NOTICE.txt")
    }

    $ZipName = "wordf-$ArchiveSuffix-v$Version-windows-$ArchName.zip"
    $ZipPath = Join-Path $DistDir $ZipName

    Write-Host ">> Creating archive: $ZipName..." -ForegroundColor Yellow
    Compress-Archive -Path "$StagingDir\*" -DestinationPath $ZipPath -Force
    Remove-Item -Recurse -Force $StagingDir

    $ZipSizeMb = [math]::Round(((Get-Item $ZipPath).Length / 1MB), 2)
    $Hash = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToLower()

    Write-Host ">> Package ready: $ZipName ($ZipSizeMb MB) SHA256: $Hash" -ForegroundColor Green
    [System.IO.File]::AppendAllText($ChecksumsPath, "$Hash  $ZipName`n", $Utf8NoBom)
}

if ($Flavor -eq "all" -or $Flavor -eq "default") {
    Package-Binary -FlavorName "default" -CargoArgs @() -ArchiveSuffix "full"
}

if ($Flavor -eq "all" -or $Flavor -eq "lite") {
    Package-Binary -FlavorName "lite" -CargoArgs @("--no-default-features") -ArchiveSuffix "lite"
}

Write-Host "`n==================================================" -ForegroundColor Cyan
Write-Host " Distribution packages generated in: $DistDir" -ForegroundColor Cyan
Get-ChildItem -Path $DistDir | Format-Table Name, Length, LastWriteTime
Write-Host "`nSHA256SUMS:" -ForegroundColor Cyan
Get-Content $ChecksumsPath
Write-Host "==================================================" -ForegroundColor Cyan
