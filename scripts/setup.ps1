<#
.SYNOPSIS
    One-click setup & health check for Antigravity Computer Use (Windows 11 x64).
.DESCRIPTION
    Automatically detects Windows display language (Simplified Chinese / English),
    signals any running computer-use.exe to exit gracefully via Local\AcuGracefulShutdown
    (falling back to forced stop for pre-v0.5 binaries), installs the plugin into
    %USERPROFILE%\.gemini\config\plugins\antigravity-computer-use\ (never touching
    config.json), verifies all 10 MCP tools via --self-test-headless, and checks
    installed Windows OCR language packs.
#>
[CmdletBinding()]
param(
    [switch]$Build,
    [switch]$NoPause
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

try {
    [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
} catch {}

$uiCulture = [System.Globalization.CultureInfo]::CurrentUICulture.Name
$sysCulture = [System.Globalization.CultureInfo]::CurrentCulture.Name
$installedUi = [System.Globalization.CultureInfo]::InstalledUICulture.Name
$isZh = ($uiCulture -like 'zh*') -or ($sysCulture -like 'zh*') -or ($installedUi -like 'zh*')

function Msg([string]$zh, [string]$en) {
    if ($isZh) { return $zh } else { return $en }
}

Write-Host '================================================================' -ForegroundColor Cyan
Write-Host (Msg '  Antigravity Computer Use (v0.5 Preview) — 一键配置工具' '  Antigravity Computer Use (v0.5 Preview) — One-Click Setup') -ForegroundColor Cyan
Write-Host '================================================================' -ForegroundColor Cyan
Write-Host ''

# 1. Verify 64-bit Windows
if (-not [Environment]::Is64BitOperatingSystem) {
    throw (Msg '仅支持 Windows 64 位系统。' 'Windows x64 is required.')
}

$scriptDir = $PSScriptRoot
$installScript = Join-Path $scriptDir 'install-plugin.ps1'
if (-not (Test-Path -LiteralPath $installScript -PathType Leaf)) {
    throw (Msg "未找到安装脚本：$installScript" "install-plugin.ps1 not found at: $installScript")
}

# 2. Gracefully signal any running computer-use.exe via per-PID Win32 named event before falling back to Stop-Process
Write-Host (Msg '[1/4] 检查并平滑停止正在运行的旧版插件服务...' '[1/4] Checking for running computer-use.exe instances...') -ForegroundColor Yellow
$running = @(Get-Process -Name 'computer-use' -ErrorAction SilentlyContinue)
if ($running.Count -gt 0) {
    $targetPids = @($running | ForEach-Object { $_.Id })
    $gracefulSignaled = $false
    foreach ($procId in $targetPids) {
        try {
            [System.Threading.EventWaitHandle]$ev = $null
            if ([System.Threading.EventWaitHandle]::TryOpenExisting("Local\AcuGracefulShutdown_$procId", [ref]$ev)) {
                try {
                    $null = $ev.Set()
                    $gracefulSignaled = $true
                } finally {
                    if ($null -ne $ev) { $ev.Dispose() }
                }
            }
        } catch {}
    }
    # Legacy fallback for any older binary using global Local\AcuGracefulShutdown
    try {
        [System.Threading.EventWaitHandle]$legacyEv = $null
        if ([System.Threading.EventWaitHandle]::TryOpenExisting('Local\AcuGracefulShutdown', [ref]$legacyEv)) {
            try {
                $null = $legacyEv.Set()
                $gracefulSignaled = $true
            } finally {
                if ($null -ne $legacyEv) { $legacyEv.Dispose() }
            }
        }
    } catch {}

    if ($gracefulSignaled) {
        Write-Host (Msg '      已触发按 PID 隔离的平滑退出信号，等待旧服务安全关闭...' '      Signaled per-PID graceful shutdown event; waiting up to 2500ms for clean exit...') -ForegroundColor Gray
        $deadline = [DateTime]::UtcNow.AddMilliseconds(2500)
        while ([DateTime]::UtcNow -lt $deadline) {
            $stillRunning = @($targetPids | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue })
            if ($stillRunning.Count -eq 0) {
                break
            }
            Start-Sleep -Milliseconds 100
        }
    }

    $remaining = @(Get-Process -Name 'computer-use' -ErrorAction SilentlyContinue)
    if ($remaining.Count -gt 0) {
        $remaining | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 500
        Write-Host (Msg '      旧版进程未在超时内退出，已安全终止以继续升级。' '      Older process did not exit within timeout; stopped for clean upgrade.') -ForegroundColor Gray
    } else {
        Write-Host (Msg '      旧版插件服务已平滑退出（退出码 0）。' '      Existing computer-use.exe exited gracefully.') -ForegroundColor Gray
    }
} else {
    Write-Host (Msg '      无冲突进程。' '      No running instance found.') -ForegroundColor Gray
}

# 3. Run install-plugin.ps1 -Force (installs into bin\v<version>\computer-use.exe & updates mcp_config.json)
Write-Host (Msg '[2/4] 安装插件至 Antigravity 插件目录（版本隔离目录，不修改 config.json）...' '[2/4] Installing plugin into Antigravity plugins directory (versioned bin, config.json untouched)...') -ForegroundColor Yellow
$installArgs = @{ Force = $true }
if ($Build) { $installArgs['Build'] = $true }
& $installScript @installArgs

# 4. Resolve installed versioned binary path from installed plugin.json (with fallback to mcp_config.json / bin\computer-use.exe)
$installedDir = Join-Path (Join-Path (Join-Path $env:USERPROFILE '.gemini') 'config') 'plugins\antigravity-computer-use'
$installedExe = $null

$installedManifestPath = Join-Path $installedDir 'plugin.json'
if (Test-Path -LiteralPath $installedManifestPath -PathType Leaf) {
    try {
        $installedManifest = ([System.IO.File]::ReadAllText($installedManifestPath, [System.Text.Encoding]::UTF8)) | ConvertFrom-Json
        if ($installedManifest.PSObject.Properties.Match('version').Count -gt 0 -and -not [string]::IsNullOrWhiteSpace([string]$installedManifest.version)) {
            $safeVer = (([string]$installedManifest.version).Trim() -replace '[\\/:*?"<>|\s]+', '_')
            $candidateVersionedExe = Join-Path (Join-Path (Join-Path $installedDir 'bin') "v$safeVer") 'computer-use.exe'
            if (Test-Path -LiteralPath $candidateVersionedExe -PathType Leaf) {
                $installedExe = $candidateVersionedExe
            }
        }
    } catch {}
}

if ([string]::IsNullOrWhiteSpace($installedExe)) {
    $installedMcpPath = Join-Path $installedDir 'mcp_config.json'
    if (Test-Path -LiteralPath $installedMcpPath -PathType Leaf) {
        try {
            $installedMcp = ([System.IO.File]::ReadAllText($installedMcpPath, [System.Text.Encoding]::UTF8)) | ConvertFrom-Json
            foreach ($srvProp in $installedMcp.mcpServers.PSObject.Properties) {
                $cmd = [string]$srvProp.Value.command
                if (-not [string]::IsNullOrWhiteSpace($cmd) -and (Test-Path -LiteralPath $cmd -PathType Leaf)) {
                    $installedExe = $cmd
                    break
                }
            }
        } catch {}
    }
}

if ([string]::IsNullOrWhiteSpace($installedExe)) {
    $installedExe = Join-Path (Join-Path $installedDir 'bin') 'computer-use.exe'
}

if (-not (Test-Path -LiteralPath $installedExe -PathType Leaf)) {
    throw (Msg "未找到已安装的插件可执行文件：$installedExe" "Installed computer-use.exe not found at: $installedExe")
}

Write-Host ''
Write-Host (Msg '[3/4] 验证已安装 MCP 服务自检（10 个工具 / DPI V2 / stdio 洁净度）...' '[3/4] Running headless self-test on installed computer-use.exe (10 tools / DPI V2 / clean stdio)...') -ForegroundColor Yellow
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $installedExe
$psi.Arguments = '--self-test-headless'
$psi.UseShellExecute = $false
$psi.RedirectStandardOutput = $true
$psi.RedirectStandardError = $true
$psi.CreateNoWindow = $true
$proc = [System.Diagnostics.Process]::Start($psi)
$stdoutText = $proc.StandardOutput.ReadToEnd()
$stderrText = $proc.StandardError.ReadToEnd()
$null = $proc.WaitForExit(10000)
if (-not $proc.HasExited) {
    $proc.Kill()
    throw (Msg '插件自检超时。' 'Self-test timed out.')
}
if ($proc.ExitCode -ne 0 -or $stdoutText.Length -ne 0) {
    Write-Host $stderrText -ForegroundColor Red
    throw (Msg "自检失败（ExitCode=$($proc.ExitCode), StdoutBytes=$($stdoutText.Length)）。" "Self-test failed (ExitCode=$($proc.ExitCode), StdoutBytes=$($stdoutText.Length)).")
}
Write-Host (Msg '      自检通过：10 个 MCP 工具就绪（含受控浏览器/Electron 启动与 OCR SoM），Per-Monitor DPI V2 正常，stdout 零污染！' '      Self-test PASSED: 10 MCP tools ready (incl. launch_browser, launch_electron_app & OCR SoM), Per-Monitor DPI V2 active, 0 stdout leaks!') -ForegroundColor Green

# 5. Check installed Windows OCR language packs (informational)
Write-Host (Msg '[4/4] 检查本机 Windows OCR 语言包...' '[4/4] Checking installed Windows OCR language packs...') -ForegroundColor Yellow
try {
    $null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation.UniversalApiContract, ContentType = WindowsRuntime]
    $langs = @([Windows.Media.Ocr.OcrEngine]::AvailableRecognizerLanguages | ForEach-Object { $_.LanguageTag })
    if ($langs.Count -gt 0) {
        Write-Host (Msg "      已安装 OCR 语言包：$($langs -join ', ')" "      Installed OCR packs: $($langs -join ', ')") -ForegroundColor Green
        if (-not ($langs -contains 'en-US')) {
            Write-Host (Msg '      提示：未检测到 en-US 英文 OCR 语言包；如需更高精度英文网页/界面 OCR，可在「设置 -> 时间和语言 -> 语言和区域」添加英语（美国），或以管理员运行：Add-WindowsCapability -Online -Name Language.OCR~~~en-US~0.0.1.0' '      Tip: en-US OCR pack not installed. For sharper English UI OCR, add English (US) in Windows Settings or run as Admin: Add-WindowsCapability -Online -Name Language.OCR~~~en-US~0.0.1.0') -ForegroundColor DarkYellow
        }
    } else {
        Write-Host (Msg '      未检测到 Windows OCR 语言包（可在系统“语言设置”中安装，不影响 UIA/CDP 操控）。' '      No Windows OCR packs detected (optional; UIA/CDP work without OCR).') -ForegroundColor DarkYellow
    }
} catch {
    Write-Host (Msg '      跳过 OCR 语言包检测。' '      Skipped OCR language pack probe.') -ForegroundColor Gray
}

Write-Host ''
Write-Host '================================================================' -ForegroundColor Green
Write-Host (Msg '  配置完成！Antigravity Computer Use v0.5 Preview 已就绪' '  Setup Complete! Antigravity Computer Use v0.5 Preview is ready') -ForegroundColor Green
Write-Host '================================================================' -ForegroundColor Green
Write-Host (Msg "  安装目录 : $installedDir" "  Installed: $installedDir")
Write-Host (Msg "  程序路径 : $installedExe" "  Binary   : $installedExe")
Write-Host (Msg '  紧急停止 : Ctrl+Alt+Shift+Esc 或将鼠标甩至屏幕左上角' '  Stop Key : Ctrl+Alt+Shift+Esc or move mouse to top-left corner')
Write-Host (Msg '  下一步   : 打开或重启 Antigravity，在插件页确认 Computer Use (Windows) 与 acu (10 tools) 已启用' '  Next Step: Open/refresh Antigravity and confirm Computer Use (Windows) + acu (10 tools) are enabled')
Write-Host (Msg '  建议反馈 : yar3176697354@gmail.com' '  Feedback : yar3176697354@gmail.com')
Write-Host ''
