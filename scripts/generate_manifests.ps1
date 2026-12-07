<#
.SYNOPSIS
    Computes SHA256 checksums and renders ready-to-submit Scoop and WinGet manifests
    from the repository templates in packaging/.

.DESCRIPTION
    Given a release version and paths to the built portable ZIP and NSIS installer,
    this script:
      1. Computes real SHA256 hashes for both release artifacts.
      2. Writes GNU-compatible SHA256SUMS.txt into -OutDir.
      3. Renders -OutDir\scoop\rustmgr.json with real version, download URL, and SHA256.
      4. Renders -OutDir\winget\Angina830.rustmgr*.yaml (WinGet v1.6.0) with real
         version, release date, installer URL, and uppercase SHA256.

.EXAMPLE
    .\scripts\generate_manifests.ps1 `
        -Version 0.1.0 `
        -ZipPath dist\rustmgr-v0.1.0-windows-x64.zip `
        -InstallerPath dist\rustmgr-v0.1.0-windows-x64-setup.exe `
        -OutDir dist
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Version,

    [Parameter(Mandatory = $true)]
    [string]$ZipPath,

    [Parameter(Mandatory = $true)]
    [string]$InstallerPath,

    [Parameter(Mandatory = $false)]
    [string]$OutDir = "dist",

    [Parameter(Mandatory = $false)]
    [string]$ReleaseDate = (Get-Date).ToUniversalTime().ToString('yyyy-MM-dd'),

    [Parameter(Mandatory = $false)]
    [string]$Repository = "Angina830/rustmgr"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Content
    )
    $parent = Split-Path -Path $Path -Parent
    if ($parent -and -not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }
    $normalized = ($Content -replace "`r`n", "`n").TrimEnd("`n") + "`n"
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $normalized, $utf8NoBom)
}

function Resolve-ExistingFile {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Label
    )
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "$Label not found: $Path"
    }
    return (Resolve-Path -LiteralPath $Path).Path
}

# Normalize and validate version ("v0.1.0" or "0.1.0" -> SemVer "0.1.0", Tag "v0.1.0")
$SemVer = $Version.Trim() -replace '^[vV]', ''
if ($SemVer -notmatch '^\d+\.\d+\.\d+([-.][0-9A-Za-z.]+)?$') {
    throw "Invalid -Version '$Version'. Expected semantic version like '0.1.0' or 'v0.1.0'."
}
$Tag = "v$SemVer"

if ($ReleaseDate -notmatch '^\d{4}-\d{2}-\d{2}$') {
    throw "Invalid -ReleaseDate '$ReleaseDate'. Expected ISO date YYYY-MM-DD."
}

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$ZipFull = Resolve-ExistingFile -Path $ZipPath -Label 'Portable ZIP'
$InstallerFull = Resolve-ExistingFile -Path $InstallerPath -Label 'NSIS Installer'

if ([System.IO.Path]::IsPathRooted($OutDir)) {
    $OutFull = $OutDir
} else {
    $OutFull = [System.IO.Path]::GetFullPath((Join-Path (Get-Location).Path $OutDir))
}
New-Item -ItemType Directory -Path $OutFull -Force | Out-Null

$ZipName = [System.IO.Path]::GetFileName($ZipFull)
$InstallerName = [System.IO.Path]::GetFileName($InstallerFull)

$ZipHashUpper = (Get-FileHash -LiteralPath $ZipFull -Algorithm SHA256).Hash.ToUpperInvariant()
$ZipHashLower = $ZipHashUpper.ToLowerInvariant()
$InstallerHashUpper = (Get-FileHash -LiteralPath $InstallerFull -Algorithm SHA256).Hash.ToUpperInvariant()
$InstallerHashLower = $InstallerHashUpper.ToLowerInvariant()

$ReleaseBaseUrl = "https://github.com/$Repository/releases/download/$Tag"
$ZipUrl = "$ReleaseBaseUrl/$ZipName"
$InstallerUrl = "$ReleaseBaseUrl/$InstallerName"
$ReleaseNotesUrl = "https://github.com/$Repository/releases/tag/$Tag"

# ----------------------------------------------------------------------------
# 1. Write SHA256SUMS.txt (GNU sha256sum & Scoop autoupdate compatible)
# ----------------------------------------------------------------------------
$ChecksumsPath = Join-Path $OutFull 'SHA256SUMS.txt'
$ChecksumsContent = @(
    "$ZipHashLower  $ZipName"
    "$InstallerHashLower  $InstallerName"
) -join "`n"
Write-Utf8NoBom -Path $ChecksumsPath -Content $ChecksumsContent

# ----------------------------------------------------------------------------
# 2. Render Scoop manifest
# ----------------------------------------------------------------------------
$ScoopTemplatePath = Resolve-ExistingFile `
    -Path (Join-Path $RepoRoot 'packaging\scoop\rustmgr.json') `
    -Label 'Scoop template'
$ScoopOutPath = Join-Path $OutFull 'scoop\rustmgr.json'

$ScoopObj = Get-Content -LiteralPath $ScoopTemplatePath -Raw | ConvertFrom-Json
if ($ScoopObj.PSObject.Properties['##']) {
    $ScoopObj.PSObject.Properties.Remove('##')
}
$ScoopObj.version = $SemVer
$ScoopObj.architecture.'64bit'.url = $ZipUrl
$ScoopObj.architecture.'64bit'.hash = $ZipHashLower

$ScoopJson = $ScoopObj | ConvertTo-Json -Depth 10
# Windows PowerShell 5.1 escapes apostrophes and angle brackets as \u0027 / \u003e / \u003c / \u0026.
$ScoopJson = $ScoopJson `
    -replace '\\u0027', "'" `
    -replace '\\u003e', '>' `
    -replace '\\u003c', '<' `
    -replace '\\u0026', '&'
Write-Utf8NoBom -Path $ScoopOutPath -Content $ScoopJson

# ----------------------------------------------------------------------------
# 3. Render WinGet v1.6.0 multi-file manifests
# ----------------------------------------------------------------------------
$WingetTemplateDir = Join-Path $RepoRoot 'packaging\winget'
$WingetOutDir = Join-Path $OutFull 'winget'
New-Item -ItemType Directory -Path $WingetOutDir -Force | Out-Null

# 3a. Version manifest
$VersionTemplate = Get-Content -LiteralPath (Resolve-ExistingFile -Path (Join-Path $WingetTemplateDir 'Angina830.rustmgr.yaml') -Label 'WinGet version template') -Raw
$VersionRendered = $VersionTemplate `
    -replace '(?m)^# Created using .*$', "# Created using scripts/generate_manifests.ps1 for $Tag" `
    -replace '(?m)^PackageVersion: .*$', "PackageVersion: $SemVer"
$WingetVersionOut = Join-Path $WingetOutDir 'Angina830.rustmgr.yaml'
Write-Utf8NoBom -Path $WingetVersionOut -Content $VersionRendered

# 3b. Installer manifest
$InstallerTemplate = Get-Content -LiteralPath (Resolve-ExistingFile -Path (Join-Path $WingetTemplateDir 'Angina830.rustmgr.installer.yaml') -Label 'WinGet installer template') -Raw
$InstallerRendered = $InstallerTemplate `
    -replace '(?m)^# Created using .*$', "# Created using scripts/generate_manifests.ps1 for $Tag" `
    -replace '(?m)^PackageVersion: .*$', "PackageVersion: $SemVer" `
    -replace '(?m)^ReleaseDate: .*$', "ReleaseDate: $ReleaseDate" `
    -replace '(?m)^(\s*)InstallerUrl: .*$', "`${1}InstallerUrl: $InstallerUrl" `
    -replace '(?m)^(\s*)InstallerSha256: .*$', "`${1}InstallerSha256: $InstallerHashUpper"
$WingetInstallerOut = Join-Path $WingetOutDir 'Angina830.rustmgr.installer.yaml'
Write-Utf8NoBom -Path $WingetInstallerOut -Content $InstallerRendered

# 3c. Default locale manifest
$LocaleTemplate = Get-Content -LiteralPath (Resolve-ExistingFile -Path (Join-Path $WingetTemplateDir 'Angina830.rustmgr.locale.en-US.yaml') -Label 'WinGet locale template') -Raw
$LocaleRendered = $LocaleTemplate `
    -replace '(?m)^# Created using .*$', "# Created using scripts/generate_manifests.ps1 for $Tag" `
    -replace '(?m)^PackageVersion: .*$', "PackageVersion: $SemVer" `
    -replace '(?m)^ReleaseNotesUrl: .*$', "ReleaseNotesUrl: $ReleaseNotesUrl"
$WingetLocaleOut = Join-Path $WingetOutDir 'Angina830.rustmgr.locale.en-US.yaml'
Write-Utf8NoBom -Path $WingetLocaleOut -Content $LocaleRendered

# ----------------------------------------------------------------------------
# Summary
# ----------------------------------------------------------------------------
Write-Host "Generated release manifests for rustmgr $Tag ($ReleaseDate):"
Write-Host "  ZIP SHA256       : $ZipHashLower  ($ZipName)"
Write-Host "  Installer SHA256 : $InstallerHashLower  ($InstallerName)"
Write-Host "  Checksums        : $ChecksumsPath"
Write-Host "  Scoop manifest   : $ScoopOutPath"
Write-Host "  WinGet manifests : $WingetOutDir"
