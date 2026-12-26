<#
.SYNOPSIS
    Packages the Antigravity Computer Use Windows plugin bundle for distribution or installation.
.DESCRIPTION
    Validates plugin/plugin.json, plugin/mcp_config.json, assets, rules, and skills, then stages
    the complete plugin directory (including bin/computer-use.exe) into OutDir.
    Compatible with Windows PowerShell 5.1 and paths containing spaces or Unicode/Chinese characters.
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\package-plugin.ps1
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\package-plugin.ps1 -Build -Zip
#>
[CmdletBinding()]
param(
    [string]$RepoRoot = '',
    [string]$OutDir = '',
    [string]$BinaryPath = '',
    [switch]$Build,
    [switch]$Zip,
    [switch]$ResolveAbsoluteCommand
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory = $true)][string]$LiteralPath,
        [Parameter(Mandatory = $true)][string]$Content
    )
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($LiteralPath, $Content, $utf8NoBom)
}

function Copy-DirectoryRecursive {
    param(
        [Parameter(Mandatory = $true)][string]$SourceDir,
        [Parameter(Mandatory = $true)][string]$DestinationDir
    )
    if (-not (Test-Path -LiteralPath $DestinationDir)) {
        $null = New-Item -ItemType Directory -Path $DestinationDir -Force
    }
    $items = Get-ChildItem -LiteralPath $SourceDir -Force
    foreach ($item in $items) {
        $targetPath = Join-Path $DestinationDir $item.Name
        if ($item.PSIsContainer) {
            Copy-DirectoryRecursive -SourceDir $item.FullName -DestinationDir $targetPath
        } else {
            Copy-Item -LiteralPath $item.FullName -Destination $targetPath -Force
        }
    }
}

if ([string]::IsNullOrWhiteSpace($RepoRoot)) {
    $RepoRoot = Split-Path -Parent $PSScriptRoot
}
$RepoRoot = [System.IO.Path]::GetFullPath($RepoRoot)

$pluginSourceDir = Join-Path $RepoRoot 'plugin'
if (-not (Test-Path -LiteralPath $pluginSourceDir -PathType Container)) {
    throw "Plugin template directory not found: $pluginSourceDir"
}

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path (Join-Path $RepoRoot 'dist') 'antigravity-computer-use'
}
$OutDir = [System.IO.Path]::GetFullPath($OutDir)

if ([string]::IsNullOrWhiteSpace($BinaryPath)) {
    $BinaryPath = Join-Path (Join-Path (Join-Path $RepoRoot 'target') 'release') 'computer-use.exe'
}
$BinaryPath = [System.IO.Path]::GetFullPath($BinaryPath)

# 1. Validate plugin.json against Antigravity's official allowed top-level fields.
$manifestPath = Join-Path $pluginSourceDir 'plugin.json'
if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
    throw "Missing required plugin manifest: $manifestPath"
}

$manifestRaw = [System.IO.File]::ReadAllText($manifestPath, [System.Text.Encoding]::UTF8)
$manifest = $manifestRaw | ConvertFrom-Json

$allowedTopLevelFields = @(
    'name', 'displayName', 'description', 'version', 'author',
    'homepage', 'repository', 'logo', 'suggestedPrompts', 'disabled'
)
$manifestProps = @($manifest.PSObject.Properties | ForEach-Object { $_.Name })
foreach ($prop in $manifestProps) {
    if ($allowedTopLevelFields -notcontains $prop) {
        throw "plugin.json contains unsupported top-level field '$prop'. Allowed fields: $($allowedTopLevelFields -join ', ')"
    }
}
if ([string]::IsNullOrWhiteSpace([string]$manifest.name)) {
    throw 'plugin.json must specify a non-empty "name" field.'
}
if ($manifest.name -notmatch '^[a-z0-9]+(-[a-z0-9]+)*$') {
    throw "plugin.json 'name' must be lowercase kebab-case; got '$($manifest.name)'."
}

if ($manifest.PSObject.Properties.Match('logo').Count -gt 0 -and -not [string]::IsNullOrWhiteSpace([string]$manifest.logo)) {
    $logoRel = ([string]$manifest.logo) -replace '/', '\'
    $logoFull = Join-Path $pluginSourceDir $logoRel
    if (-not (Test-Path -LiteralPath $logoFull -PathType Leaf)) {
        throw "Manifest logo file not found: $logoFull"
    }
}

# 2. Validate mcp_config.json and required skill file.
$mcpConfigPath = Join-Path $pluginSourceDir 'mcp_config.json'
if (-not (Test-Path -LiteralPath $mcpConfigPath -PathType Leaf)) {
    throw "Missing required MCP config: $mcpConfigPath"
}
$mcpRaw = [System.IO.File]::ReadAllText($mcpConfigPath, [System.Text.Encoding]::UTF8)
$mcpConfig = $mcpRaw | ConvertFrom-Json
if ($null -eq $mcpConfig.mcpServers) {
    throw 'mcp_config.json must contain an "mcpServers" object.'
}

$skillPath = Join-Path (Join-Path (Join-Path $pluginSourceDir 'skills') 'computer-use') 'SKILL.md'
if (-not (Test-Path -LiteralPath $skillPath -PathType Leaf)) {
    throw "Missing required skill file: $skillPath"
}

# 3. Optional Cargo release build.
if ($Build) {
    $cargoBin = Join-Path (Join-Path $env:USERPROFILE '.cargo') 'bin'
    if ((Test-Path -LiteralPath $cargoBin -PathType Container) -and ($env:PATH -notlike "*$cargoBin*")) {
        $env:PATH = "$cargoBin;$env:PATH"
    }
    Write-Host "Building release binary in $RepoRoot ..." -ForegroundColor Cyan
    Push-Location -LiteralPath $RepoRoot
    try {
        & cargo build --release --bin computer-use
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE."
        }
    } finally {
        Pop-Location
    }
}

if (-not (Test-Path -LiteralPath $BinaryPath -PathType Leaf)) {
    throw "Release binary not found: $BinaryPath`nBuild it first with 'cargo build --release --bin computer-use' or pass -Build / -BinaryPath."
}

# 4. Stage plugin bundle into OutDir cleanly.
if (Test-Path -LiteralPath $OutDir) {
    Remove-Item -LiteralPath $OutDir -Recurse -Force
}
$null = New-Item -ItemType Directory -Path $OutDir -Force

Copy-DirectoryRecursive -SourceDir $pluginSourceDir -DestinationDir $OutDir

$binDir = Join-Path $OutDir 'bin'
$null = New-Item -ItemType Directory -Path $binDir -Force
$stagedBinary = Join-Path $binDir 'computer-use.exe'
Copy-Item -LiteralPath $BinaryPath -Destination $stagedBinary -Force

# Optional: rewrite mcp_config.json command to resolved absolute path (UTF-8 without BOM).
if ($ResolveAbsoluteCommand) {
    $stagedMcpPath = Join-Path $OutDir 'mcp_config.json'
    $stagedMcp = ([System.IO.File]::ReadAllText($stagedMcpPath, [System.Text.Encoding]::UTF8)) | ConvertFrom-Json
    $resolvedExe = ($stagedBinary -replace '\\', '/')
    foreach ($srvProp in $stagedMcp.mcpServers.PSObject.Properties) {
        $srv = $srvProp.Value
        if ($null -ne $srv -and $srv.PSObject.Properties.Match('command').Count -gt 0) {
            if ([string]$srv.command -like '*computer-use.exe') {
                $srv.command = $resolvedExe
            }
        }
    }
    $updatedJson = ($stagedMcp | ConvertTo-Json -Depth 10) + "`n"
    Write-Utf8NoBom -LiteralPath $stagedMcpPath -Content $updatedJson
}

# 5. Optional ZIP archive.
$zipPath = $null
if ($Zip) {
    $version = if ($manifest.PSObject.Properties.Match('version').Count -gt 0 -and -not [string]::IsNullOrWhiteSpace([string]$manifest.version)) {
        [string]$manifest.version
    } else {
        '0.1.0'
    }
    $parentOut = Split-Path -Parent $OutDir
    $zipName = "$($manifest.name)-$version-win-x64.zip"
    $zipPath = Join-Path $parentOut $zipName
    if (Test-Path -LiteralPath $zipPath) {
        Remove-Item -LiteralPath $zipPath -Force
    }
    Compress-Archive -LiteralPath $OutDir -DestinationPath $zipPath -CompressionLevel Optimal
}

$binInfo = Get-Item -LiteralPath $stagedBinary
$binHash = (Get-FileHash -LiteralPath $stagedBinary -Algorithm SHA256).Hash

Write-Host ''
Write-Host 'Plugin package staged successfully.' -ForegroundColor Green
Write-Host "  Name    : $($manifest.name) ($($manifest.version))"
Write-Host "  OutDir  : $OutDir"
Write-Host "  Binary  : $stagedBinary ($($binInfo.Length) bytes)"
Write-Host "  SHA-256 : $binHash"
if ($null -ne $zipPath) {
    Write-Host "  Archive : $zipPath"
}
