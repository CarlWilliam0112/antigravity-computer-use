<#
.SYNOPSIS
    Installs the Antigravity Computer Use plugin into the Antigravity plugins directory.
.DESCRIPTION
    Copies the staged plugin bundle (building/packaging first if needed) into
    %USERPROFILE%\.gemini\config\plugins\<PluginDirName> (or a custom -PluginsRoot).
    Installs computer-use.exe into a versioned directory (<plugin_dir>\bin\v<version>\computer-use.exe),
    updates mcp_config.json to point directly to that exact UTF-8 absolute path, and prunes older
    bin\v* directories best-effort without failing on locked files.
    Never reads or modifies ~/.gemini/config/config.json.
    Compatible with Windows PowerShell 5.1 and paths containing spaces or Unicode/Chinese characters.
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\install-plugin.ps1 -Force
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\install-plugin.ps1 -Build -Force
#>
[CmdletBinding()]
param(
    [string]$PluginDirName = 'antigravity-computer-use',
    [string]$PluginsRoot = '',
    [string]$SourceDir = '',
    [string]$BinaryPath = '',
    [switch]$Build,
    [switch]$ResolveAbsoluteCommand,
    [switch]$KeepPlaceholderCommand,
    [switch]$Force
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
        [Parameter(Mandatory = $true)][string]$FromDir,
        [Parameter(Mandatory = $true)][string]$ToDir,
        [string[]]$SkipTopLevelNames = @()
    )
    if (-not (Test-Path -LiteralPath $ToDir)) {
        $null = New-Item -ItemType Directory -Path $ToDir -Force
    }
    $items = Get-ChildItem -LiteralPath $FromDir -Force
    foreach ($item in $items) {
        if ($SkipTopLevelNames.Count -gt 0 -and ($SkipTopLevelNames -contains $item.Name)) {
            continue
        }
        $destPath = Join-Path $ToDir $item.Name
        if ($item.PSIsContainer) {
            Copy-DirectoryRecursive -FromDir $item.FullName -ToDir $destPath
        } else {
            Copy-Item -LiteralPath $item.FullName -Destination $destPath -Force
        }
    }
}

if ([string]::IsNullOrWhiteSpace($PluginDirName) -or $PluginDirName -match '[\\/:*?"<>|]') {
    throw "Invalid PluginDirName: '$PluginDirName'"
}

$repoRoot = [System.IO.Path]::GetFullPath((Split-Path -Parent $PSScriptRoot))

if ([string]::IsNullOrWhiteSpace($PluginsRoot)) {
    $PluginsRoot = Join-Path (Join-Path (Join-Path $env:USERPROFILE '.gemini') 'config') 'plugins'
}
$PluginsRoot = [System.IO.Path]::GetFullPath($PluginsRoot)

if ([string]::IsNullOrWhiteSpace($SourceDir)) {
    $siblingBundle = Join-Path $PSScriptRoot 'antigravity-computer-use'
    if (Test-Path -LiteralPath (Join-Path $siblingBundle 'plugin.json') -PathType Leaf) {
        $SourceDir = $siblingBundle
    } else {
        $SourceDir = Join-Path (Join-Path $repoRoot 'dist') 'antigravity-computer-use'
    }
}
$SourceDir = [System.IO.Path]::GetFullPath($SourceDir)

$stagedExeCheck = Join-Path (Join-Path $SourceDir 'bin') 'computer-use.exe'
$stagedManifestCheck = Join-Path $SourceDir 'plugin.json'

# Automatically stage the bundle if -Build was requested or if SourceDir is not staged yet.
if ($Build -or -not (Test-Path -LiteralPath $stagedExeCheck -PathType Leaf) -or -not (Test-Path -LiteralPath $stagedManifestCheck -PathType Leaf)) {
    $packageScript = Join-Path $PSScriptRoot 'package-plugin.ps1'
    if (-not (Test-Path -LiteralPath $packageScript -PathType Leaf)) {
        throw "Packaging script not found: $packageScript"
    }
    $pkgArgs = @{
        RepoRoot = $repoRoot
        OutDir   = $SourceDir
    }
    if (-not [string]::IsNullOrWhiteSpace($BinaryPath)) {
        $pkgArgs['BinaryPath'] = $BinaryPath
    }
    if ($Build) {
        $pkgArgs['Build'] = $true
    }
    & $packageScript @pkgArgs
}

# Verify source bundle completeness before touching destination.
$requiredFiles = @(
    'plugin.json',
    'mcp_config.json',
    'assets\logo.svg',
    'skills\computer-use\SKILL.md',
    'rules\AGENTS.md',
    'bin\computer-use.exe'
)
foreach ($rel in $requiredFiles) {
    $full = Join-Path $SourceDir $rel
    if (-not (Test-Path -LiteralPath $full -PathType Leaf)) {
        throw "Staged plugin bundle is missing required file: $full"
    }
}

# Read plugin version from staged plugin.json for versioned binary placement.
$sourceManifest = ([System.IO.File]::ReadAllText($stagedManifestCheck, [System.Text.Encoding]::UTF8)) | ConvertFrom-Json
$rawVersion = if ($sourceManifest.PSObject.Properties.Match('version').Count -gt 0 -and -not [string]::IsNullOrWhiteSpace([string]$sourceManifest.version)) {
    [string]$sourceManifest.version
} else {
    '0.0.0'
}
$safeVersion = ($rawVersion.Trim() -replace '[\\/:*?"<>|\s]+', '_')
if ([string]::IsNullOrWhiteSpace($safeVersion)) {
    $safeVersion = '0.0.0'
}
$versionDirName = "v$safeVersion"

$targetDir = Join-Path $PluginsRoot $PluginDirName
if (Test-Path -LiteralPath $targetDir) {
    if (-not $Force) {
        throw "Plugin directory already exists: $targetDir`nRe-run with -Force to overwrite, or run scripts\uninstall-plugin.ps1 first."
    }
    # Clean non-bin items best-effort so stale assets/skills are removed while active bin\v* executables remain untouched during upgrade.
    $existingItems = @(Get-ChildItem -LiteralPath $targetDir -Force -ErrorAction SilentlyContinue)
    foreach ($existing in $existingItems) {
        if ($existing.Name -eq 'bin') {
            continue
        }
        try {
            Remove-Item -LiteralPath $existing.FullName -Recurse -Force -ErrorAction Stop
        } catch {
            Write-Host "  Note: existing item '$($existing.Name)' is watched by Antigravity; performing clean in-place file update." -ForegroundColor Gray
        }
    }
}

if (-not (Test-Path -LiteralPath $PluginsRoot)) {
    $null = New-Item -ItemType Directory -Path $PluginsRoot -Force
}

# Copy all non-binary plugin files (manifest, mcp_config, assets, skills, rules, docs).
Copy-DirectoryRecursive -FromDir $SourceDir -ToDir $targetDir -SkipTopLevelNames @('bin')

# Install computer-use.exe into versioned directory <plugin_dir>\bin\v<version>\computer-use.exe.
$sourceBinDir = Join-Path $SourceDir 'bin'
$targetBinDir = Join-Path $targetDir 'bin'
if (-not (Test-Path -LiteralPath $targetBinDir)) {
    $null = New-Item -ItemType Directory -Path $targetBinDir -Force
}

# Copy any non-primary files from SourceDir\bin (if present) into target bin root.
$otherBinItems = @(Get-ChildItem -LiteralPath $sourceBinDir -Force | Where-Object { $_.Name -ne 'computer-use.exe' })
foreach ($binItem in $otherBinItems) {
    $destBinItem = Join-Path $targetBinDir $binItem.Name
    if ($binItem.PSIsContainer) {
        Copy-DirectoryRecursive -FromDir $binItem.FullName -ToDir $destBinItem
    } else {
        try {
            Copy-Item -LiteralPath $binItem.FullName -Destination $destBinItem -Force -ErrorAction Stop
        } catch {
            Write-Host "  Note: skipped locked helper binary '$($binItem.Name)'." -ForegroundColor Gray
        }
    }
}

$activeVersionDirName = $versionDirName
$versionedBinDir = Join-Path $targetBinDir $activeVersionDirName
if (-not (Test-Path -LiteralPath $versionedBinDir)) {
    $null = New-Item -ItemType Directory -Path $versionedBinDir -Force
}

$installedExe = [System.IO.Path]::GetFullPath((Join-Path $versionedBinDir 'computer-use.exe'))
$sourceHash = (Get-FileHash -LiteralPath $stagedExeCheck -Algorithm SHA256).Hash

try {
    Copy-Item -LiteralPath $stagedExeCheck -Destination $installedExe -Force -ErrorAction Stop
} catch {
    $sameBinary = $false
    if (Test-Path -LiteralPath $installedExe -PathType Leaf) {
        try {
            $existingHash = (Get-FileHash -LiteralPath $installedExe -Algorithm SHA256).Hash
            $sameBinary = $existingHash.Equals($sourceHash, [System.StringComparison]::OrdinalIgnoreCase)
        } catch {
            $sameBinary = $false
        }
    }
    if ($sameBinary) {
        Write-Host "  Note: $installedExe is currently running and already matches SHA-256; keeping active binary." -ForegroundColor Gray
    } else {
        # Same version rebuilt while running: try renaming locked exe in place, or fall back to hash-suffixed version dir.
        $renamedAndCopied = $false
        try {
            $backupPath = Join-Path $versionedBinDir ("computer-use.exe.old.$PID")
            Move-Item -LiteralPath $installedExe -Destination $backupPath -Force -ErrorAction Stop
            Copy-Item -LiteralPath $stagedExeCheck -Destination $installedExe -Force -ErrorAction Stop
            $renamedAndCopied = $true
        } catch {
            $renamedAndCopied = $false
        }
        if (-not $renamedAndCopied) {
            $shortHash = $sourceHash.Substring(0, 8).ToLowerInvariant()
            $activeVersionDirName = "${versionDirName}-${shortHash}"
            $versionedBinDir = Join-Path $targetBinDir $activeVersionDirName
            if (-not (Test-Path -LiteralPath $versionedBinDir)) {
                $null = New-Item -ItemType Directory -Path $versionedBinDir -Force
            }
            $installedExe = [System.IO.Path]::GetFullPath((Join-Path $versionedBinDir 'computer-use.exe'))
            Copy-Item -LiteralPath $stagedExeCheck -Destination $installedExe -Force -ErrorAction Stop
            Write-Host "  Note: existing $versionDirName binary is locked; installed new build at $installedExe." -ForegroundColor Gray
        }
    }
}

# Maintain a best-effort fallback copy at <plugin_dir>\bin\computer-use.exe for compatibility
# with package-plugin.ps1 and -KeepPlaceholderCommand; ignore if an older process holds a lock.
$fallbackExe = Join-Path $targetBinDir 'computer-use.exe'
try {
    Copy-Item -LiteralPath $stagedExeCheck -Destination $fallbackExe -Force -ErrorAction Stop
} catch {
    Write-Host "  Note: legacy bin\computer-use.exe is currently in use; leaving it undisturbed while mcp_config.json points to $installedExe." -ForegroundColor Gray
}

# Default on Windows: resolve ${PLUGIN_ROOT}/bin/computer-use.exe into the exact UTF-8 absolute path
# of the versioned binary in the installed mcp_config.json, because Antigravity's native stdio launcher
# (fork/exec) expands ${PLUGIN_ROOT} in args/env but does not expand placeholders inside `command`.
# Pass -KeepPlaceholderCommand to retain the raw `${PLUGIN_ROOT}` string.
$installedMcpPath = Join-Path $targetDir 'mcp_config.json'
$shouldResolveCommand = (-not $KeepPlaceholderCommand) -or $ResolveAbsoluteCommand
if ($shouldResolveCommand) {
    $mcpObj = ([System.IO.File]::ReadAllText($installedMcpPath, [System.Text.Encoding]::UTF8)) | ConvertFrom-Json
    foreach ($srvProp in $mcpObj.mcpServers.PSObject.Properties) {
        $srv = $srvProp.Value
        if ($null -ne $srv -and $srv.PSObject.Properties.Match('command').Count -gt 0) {
            if ([string]$srv.command -like '*computer-use.exe') {
                $srv.command = $installedExe
            }
        }
        if ($null -ne $srv -and $srv.PSObject.Properties.Match('cwd').Count -gt 0) {
            if ([string]$srv.cwd -like '*${PLUGIN_ROOT}*') {
                $srv.cwd = $targetDir
            }
        }
    }
    $updatedJson = ($mcpObj | ConvertTo-Json -Depth 10) + "`n"
    Write-Utf8NoBom -LiteralPath $installedMcpPath -Content $updatedJson
}

# Prune older <plugin_dir>\bin\v* directories best-effort (never fail if an older MCP pipe is still open).
$oldVersionDirs = @(Get-ChildItem -LiteralPath $targetBinDir -Directory -Filter 'v*' -ErrorAction SilentlyContinue | Where-Object { $_.Name -ne $activeVersionDirName })
foreach ($oldDir in $oldVersionDirs) {
    try {
        Remove-Item -LiteralPath $oldDir.FullName -Recurse -Force -ErrorAction Stop
    } catch {
        Write-Host "  Note: old version directory '$($oldDir.Name)' is still in use; will be pruned on a future upgrade." -ForegroundColor Gray
    }
}
$staleBackups = @(Get-ChildItem -LiteralPath $versionedBinDir -File -Filter 'computer-use.exe.old.*' -ErrorAction SilentlyContinue)
foreach ($stale in $staleBackups) {
    try {
        Remove-Item -LiteralPath $stale.FullName -Force -ErrorAction Stop
    } catch {}
}

# Post-install JSON parse & binary sanity check.
$installedManifestPath = Join-Path $targetDir 'plugin.json'
$manifest = ([System.IO.File]::ReadAllText($installedManifestPath, [System.Text.Encoding]::UTF8)) | ConvertFrom-Json
$null = ([System.IO.File]::ReadAllText($installedMcpPath, [System.Text.Encoding]::UTF8)) | ConvertFrom-Json
if (-not (Test-Path -LiteralPath $installedExe -PathType Leaf)) {
    throw "Installed versioned binary not found after copy: $installedExe"
}

Write-Host ''
Write-Host 'Antigravity Computer Use plugin installed successfully.' -ForegroundColor Green
Write-Host "  Plugin Name  : $($manifest.name) ($($manifest.version))"
Write-Host "  Install Dir  : $targetDir"
Write-Host "  Binary       : $installedExe"
Write-Host "  Antigravity  : customization://$PluginDirName"
Write-Host ''
Write-Host 'Next steps:' -ForegroundColor Cyan
Write-Host '  1. Antigravity discovers plugins under ~/.gemini/config/plugins/ automatically (config.json was not modified).'
Write-Host '  2. Open Additional Options (...) > MCP Servers or Customizations / Plugins to verify connection.'
Write-Host '  3. If the desktop UI cache has not surfaced the new plugin directory yet, refresh the UI or restart Antigravity.'
