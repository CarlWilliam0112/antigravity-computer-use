<#
.SYNOPSIS
    Installs the Antigravity Computer Use plugin into the Antigravity plugins directory.
.DESCRIPTION
    Copies the staged plugin bundle (building/packaging first if needed) into
    %USERPROFILE%\.gemini\config\plugins\<PluginDirName> (or a custom -PluginsRoot).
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
        [Parameter(Mandatory = $true)][string]$ToDir
    )
    if (-not (Test-Path -LiteralPath $ToDir)) {
        $null = New-Item -ItemType Directory -Path $ToDir -Force
    }
    $items = Get-ChildItem -LiteralPath $FromDir -Force
    foreach ($item in $items) {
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

$targetDir = Join-Path $PluginsRoot $PluginDirName
if (Test-Path -LiteralPath $targetDir) {
    if (-not $Force) {
        throw "Plugin directory already exists: $targetDir`nRe-run with -Force to overwrite, or run scripts\uninstall-plugin.ps1 first."
    }
    # Prefer in-place file overwrite when Antigravity is running (its live file watcher holds directory handles on rules/skills).
    try {
        Remove-Item -LiteralPath $targetDir -Recurse -Force -ErrorAction Stop
    } catch {
        Write-Host "  Note: existing plugin directory is watched by Antigravity; performing clean in-place file update." -ForegroundColor Gray
    }
}

if (-not (Test-Path -LiteralPath $PluginsRoot)) {
    $null = New-Item -ItemType Directory -Path $PluginsRoot -Force
}

Copy-DirectoryRecursive -FromDir $SourceDir -ToDir $targetDir

# Default on Windows: resolve ${PLUGIN_ROOT}/bin/computer-use.exe into the exact UTF-8 absolute path
# in the installed mcp_config.json, because Antigravity's native stdio launcher (fork/exec) expands
# ${PLUGIN_ROOT} in args/env but does not expand placeholders inside `command`.
# Pass -KeepPlaceholderCommand to retain the raw `${PLUGIN_ROOT}` string.
$installedMcpPath = Join-Path $targetDir 'mcp_config.json'
$shouldResolveCommand = (-not $KeepPlaceholderCommand) -or $ResolveAbsoluteCommand
if ($shouldResolveCommand) {
    $installedExe = Join-Path (Join-Path $targetDir 'bin') 'computer-use.exe'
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

# Post-install JSON parse sanity check.
$installedManifestPath = Join-Path $targetDir 'plugin.json'
$manifest = ([System.IO.File]::ReadAllText($installedManifestPath, [System.Text.Encoding]::UTF8)) | ConvertFrom-Json
$null = ([System.IO.File]::ReadAllText($installedMcpPath, [System.Text.Encoding]::UTF8)) | ConvertFrom-Json

Write-Host ''
Write-Host 'Antigravity Computer Use plugin installed successfully.' -ForegroundColor Green
Write-Host "  Plugin Name  : $($manifest.name) ($($manifest.version))"
Write-Host "  Install Dir  : $targetDir"
Write-Host "  Antigravity  : customization://$PluginDirName"
Write-Host ''
Write-Host 'Next steps:' -ForegroundColor Cyan
Write-Host '  1. Antigravity discovers plugins under ~/.gemini/config/plugins/ automatically (config.json was not modified).'
Write-Host '  2. Open Additional Options (...) > MCP Servers or Customizations / Plugins to verify connection.'
Write-Host '  3. If the desktop UI cache has not surfaced the new plugin directory yet, refresh the UI or restart Antigravity.'
