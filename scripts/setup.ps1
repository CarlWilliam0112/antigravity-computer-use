<#
.SYNOPSIS
    One-click setup & health check for Antigravity Computer Use (Windows 11 x64).
.DESCRIPTION
    Automatically detects Windows display language (Simplified Chinese / English),
    stops any running older computer-use.exe, installs the plugin into
    %USERPROFILE%\.gemini\config\plugins\antigravity-computer-use\ (never touching
    config.json), verifies all 8 MCP tools via --self-test-headless, and checks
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
Write-Host (Msg '  Antigravity Computer Use (v0.3 Preview) — 一键配置工具' '  Antigravity Computer Use (v0.3 Preview) — One-Click Setup') -ForegroundColor Cyan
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

# 2. Gracefully stop any running computer-use.exe so binary upgrade never locks
Write-Host (Msg '[1/4] 检查并停止正在运行的旧版插件服务...' '[1/4] Checking for running computer-use.exe instances...') -ForegroundColor Yellow
$running = Get-Process -Name 'computer-use' -ErrorAction SilentlyContinue
if ($running) {
    $running | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
    Write-Host (Msg '      已停止旧进程，准备覆盖升级。' '      Stopped existing process for clean upgrade.') -ForegroundColor Gray
} else {
    Write-Host (Msg '      无冲突进程。' '      No running instance found.') -ForegroundColor Gray
}

# 3. Run install-plugin.ps1 -Force (resolves exact UTF-8 absolute path in mcp_config.json)
Write-Host (Msg '[2/4] 安装插件至 Antigravity 插件目录（不修改 config.json）...' '[2/4] Installing plugin into Antigravity plugins directory (config.json untouched)...') -ForegroundColor Yellow
$installArgs = @{ Force = $true }
if ($Build) { $installArgs['Build'] = $true }
& $installScript @installArgs

# 4. Run live --self-test-headless on installed binary
$installedDir = Join-Path (Join-Path (Join-Path $env:USERPROFILE '.gemini') 'config') 'plugins\antigravity-computer-use'
$installedExe = Join-Path $installedDir 'bin\computer-use.exe'

Write-Host ''
Write-Host (Msg '[3/4] 验证已安装 MCP 服务自检（8 个工具 / DPI V2 / stdio 洁净度）...' '[3/4] Running headless self-test on installed computer-use.exe...') -ForegroundColor Yellow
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
Write-Host (Msg '      自检通过：8/8 MCP 工具就绪，Per-Monitor DPI V2 正常，stdout 零污染！' '      Self-test PASSED: 8/8 MCP tools ready, Per-Monitor DPI V2 active, 0 stdout leaks!') -ForegroundColor Green

# 5. Check installed Windows OCR language packs (informational)
Write-Host (Msg '[4/4] 检查本机 Windows OCR 语言包...' '[4/4] Checking installed Windows OCR language packs...') -ForegroundColor Yellow
try {
    $null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation.UniversalApiContract, ContentType = WindowsRuntime]
    $langs = @([Windows.Media.Ocr.OcrEngine]::AvailableRecognizerLanguages | ForEach-Object { $_.LanguageTag })
    if ($langs.Count -gt 0) {
        Write-Host (Msg "      已安装 OCR 语言包：$($langs -join ', ')" "      Installed OCR packs: $($langs -join ', ')") -ForegroundColor Green
    } else {
        Write-Host (Msg '      未检测到 Windows OCR 语言包（可在系统“语言设置”中安装，不影响 UIA/CDP 操控）。' '      No Windows OCR packs detected (optional; UIA/CDP work without OCR).') -ForegroundColor DarkYellow
    }
} catch {
    Write-Host (Msg '      跳过 OCR 语言包检测。' '      Skipped OCR language pack probe.') -ForegroundColor Gray
}

Write-Host ''
Write-Host '================================================================' -ForegroundColor Green
Write-Host (Msg '  配置完成！Antigravity Computer Use v0.3 Preview 已就绪' '  Setup Complete! Antigravity Computer Use v0.3 Preview is ready') -ForegroundColor Green
Write-Host '================================================================' -ForegroundColor Green
Write-Host (Msg "  安装目录 : $installedDir" "  Installed: $installedDir")
Write-Host (Msg '  紧急停止 : Ctrl+Alt+Shift+Esc 或将鼠标甩至屏幕左上角' '  Stop Key : Ctrl+Alt+Shift+Esc or move mouse to top-left corner')
Write-Host (Msg '  下一步   : 打开或重启 Antigravity，在插件页确认 Computer Use (Windows) 与 acu (8 tools) 已启用' '  Next Step: Open/refresh Antigravity and confirm Computer Use (Windows) + acu (8 tools) are enabled')
Write-Host (Msg '  建议反馈 : yar3176697354@gmail.com' '  Feedback : yar3176697354@gmail.com')
Write-Host ''
