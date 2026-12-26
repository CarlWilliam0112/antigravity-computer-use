<#
.SYNOPSIS
    Uninstalls the Antigravity Computer Use plugin from the Antigravity plugins directory.
.DESCRIPTION
    Removes %USERPROFILE%\.gemini\config\plugins\<PluginDirName> (or custom -PluginsRoot) cleanly.
    Never reads or modifies ~/.gemini/config/config.json.
    Compatible with Windows PowerShell 5.1 and paths containing spaces or Unicode/Chinese characters.
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\uninstall-plugin.ps1
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\uninstall-plugin.ps1 -StopRunningServer
#>
[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$PluginDirName = 'antigravity-computer-use',
    [string]$PluginsRoot = '',
    [switch]$StopRunningServer
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($PluginDirName) -or $PluginDirName -match '[\\/:*?"<>|]') {
    throw "Invalid PluginDirName: '$PluginDirName'"
}

if ([string]::IsNullOrWhiteSpace($PluginsRoot)) {
    $PluginsRoot = Join-Path (Join-Path (Join-Path $env:USERPROFILE '.gemini') 'config') 'plugins'
}
$PluginsRoot = [System.IO.Path]::GetFullPath($PluginsRoot)

$targetDir = [System.IO.Path]::GetFullPath((Join-Path $PluginsRoot $PluginDirName))

# Guard: ensure targetDir is strictly a child of PluginsRoot.
$rootWithSep = $PluginsRoot.TrimEnd('\', '/') + '\'
if (-not $targetDir.StartsWith($rootWithSep, [System.StringComparison]::OrdinalIgnoreCase)) {
    throw "Refusing to remove directory outside PluginsRoot: $targetDir"
}

if (-not (Test-Path -LiteralPath $targetDir -PathType Container)) {
    Write-Host "Plugin is not installed at: $targetDir" -ForegroundColor Yellow
    return
}

# Guard: verify directory looks like an Antigravity plugin before removing.
$manifestPath = Join-Path $targetDir 'plugin.json'
if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
    throw "Refusing to remove '$targetDir' because it does not contain plugin.json."
}

$expectedExe = [System.IO.Path]::GetFullPath((Join-Path (Join-Path $targetDir 'bin') 'computer-use.exe'))

if ($StopRunningServer) {
    $procs = Get-CimInstance -ClassName Win32_Process -Filter "Name = 'computer-use.exe'" -ErrorAction SilentlyContinue
    foreach ($proc in $procs) {
        if (-not [string]::IsNullOrWhiteSpace($proc.ExecutablePath)) {
            $procPath = [System.IO.Path]::GetFullPath($proc.ExecutablePath)
            if ($procPath.Equals($expectedExe, [System.StringComparison]::OrdinalIgnoreCase)) {
                if ($PSCmdlet.ShouldProcess("PID $($proc.ProcessId) ($procPath)", 'Stop running MCP server')) {
                    Stop-Process -Id $proc.ProcessId -Force -ErrorAction Stop
                    Start-Sleep -Milliseconds 300
                }
            }
        }
    }
}

if ($PSCmdlet.ShouldProcess($targetDir, 'Remove installed Antigravity plugin directory')) {
    try {
        Remove-Item -LiteralPath $targetDir -Recurse -Force
    } catch {
        throw "Failed to remove '$targetDir'. If bin\computer-use.exe is currently running under Antigravity, re-run with -StopRunningServer or disable the plugin in Antigravity first.`nDetails: $($_.Exception.Message)"
    }

    Write-Host ''
    Write-Host 'Antigravity Computer Use plugin uninstalled successfully.' -ForegroundColor Green
    Write-Host "  Removed: $targetDir"
    Write-Host '  Note   : ~/.gemini/config/config.json was not modified.'
}
