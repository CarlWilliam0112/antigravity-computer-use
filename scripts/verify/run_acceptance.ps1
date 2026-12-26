param(
    [string]$ProjectRoot = "C:\Users\Ray\.gemini\antigravity\scratch\antigravity-computer-use",
    [string]$ArtifactDir = "C:\Users\Ray\.gemini\antigravity\brain\3441a935-91a6-4702-93d9-a988dc06ff0a",
    [int]$StabilityRuns = 20,
    [switch]$SkipStability
)

$ErrorActionPreference = "Stop"

Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Net.Http
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

$csharp = @"
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Automation;

public static class AcuWin32 {
    public static readonly IntPtr DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = new IntPtr(-4);

    public const int GWL_EXSTYLE = -20;
    public const uint WS_EX_TOPMOST = 0x00000008;
    public const uint WS_EX_TRANSPARENT = 0x00000020;
    public const uint WS_EX_TOOLWINDOW = 0x00000080;
    public const uint WS_EX_LAYERED = 0x00080000;
    public const uint WS_EX_NOACTIVATE = 0x08000000;

    public const uint WDA_EXCLUDEFROMCAPTURE = 0x00000011;
    public const uint WM_NCHITTEST = 0x0084;
    public const uint WM_MOUSEACTIVATE = 0x0021;
    public const uint WM_HOTKEY = 0x0312;
    public const uint WM_GETTEXT = 0x000D;
    public const uint WM_GETTEXTLENGTH = 0x000E;

    public const int HTTRANSPARENT = -1;
    public const int MA_NOACTIVATE = 3;

    public const uint SWP_NOSIZE = 0x0001;
    public const uint SWP_NOMOVE = 0x0002;
    public const uint SWP_NOZORDER = 0x0004;
    public const uint SWP_NOACTIVATE = 0x0010;
    public const uint SWP_SHOWWINDOW = 0x0040;

    public const int SW_RESTORE = 9;

    public const uint INPUT_KEYBOARD = 1;
    public const uint KEYEVENTF_KEYUP = 0x0002;
    public const uint KEYEVENTF_UNICODE = 0x0004;

    [StructLayout(LayoutKind.Sequential)]
    public struct POINT {
        public int X;
        public int Y;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct RECT {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct INPUT {
        public uint type;
        public InputUnion u;
    }

    [StructLayout(LayoutKind.Explicit)]
    public struct InputUnion {
        [FieldOffset(0)] public MOUSEINPUT mi;
        [FieldOffset(0)] public KEYBDINPUT ki;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct MOUSEINPUT {
        public int dx;
        public int dy;
        public uint mouseData;
        public uint dwFlags;
        public uint time;
        public IntPtr dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct KEYBDINPUT {
        public ushort wVk;
        public ushort wScan;
        public uint dwFlags;
        public uint time;
        public IntPtr dwExtraInfo;
    }

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool SetProcessDpiAwarenessContext(IntPtr value);

    [DllImport("user32.dll")]
    public static extern bool GetCursorPos(out POINT lpPoint);

    [DllImport("user32.dll")]
    public static extern bool SetCursorPos(int X, int Y);

    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();

    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool BringWindowToTop(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);

    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool IsWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

    [DllImport("user32.dll")]
    public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);

    [DllImport("user32.dll")]
    public static extern bool MoveWindow(IntPtr hWnd, int X, int Y, int nWidth, int nHeight, bool bRepaint);

    [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")]
    public static extern IntPtr GetWindowLongPtr(IntPtr hWnd, int nIndex);

    [DllImport("user32.dll")]
    public static extern bool GetWindowDisplayAffinity(IntPtr hWnd, out uint pdwAffinity);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern IntPtr SendMessageW(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern IntPtr SendMessageW(IntPtr hWnd, uint Msg, IntPtr wParam, StringBuilder lParam);

    [DllImport("user32.dll")]
    public static extern bool PostMessageW(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool EnumChildWindows(IntPtr hWndParent, EnumWindowsProc lpEnumFunc, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetClassNameW(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetWindowTextW(IntPtr hWnd, StringBuilder lpString, int nMaxCount);

    [DllImport("user32.dll")]
    public static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);

    [DllImport("user32.dll")]
    public static extern IntPtr GetDlgItem(IntPtr hDlg, int nIDDlgItem);

    [DllImport("user32.dll")]
    public static extern uint GetDpiForWindow(IntPtr hwnd);

    [DllImport("kernel32.dll")]
    public static extern uint GetCurrentThreadId();

    [DllImport("user32.dll")]
    public static extern bool AttachThreadInput(uint idAttach, uint idAttachTo, bool fAttach);

    [DllImport("user32.dll")]
    public static extern IntPtr SetFocus(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);

    public static bool ForceForeground(IntPtr hwnd) {
        if (hwnd == IntPtr.Zero || !IsWindow(hwnd)) return false;
        ShowWindow(hwnd, SW_RESTORE);
        // Alt-key trick helps Windows allow SetForegroundWindow from console scripts
        keybd_event(0x12, 0, 0, UIntPtr.Zero);
        keybd_event(0x12, 0, KEYEVENTF_KEYUP, UIntPtr.Zero);
        uint fgPid;
        IntPtr fg = GetForegroundWindow();
        uint fgTid = fg != IntPtr.Zero ? GetWindowThreadProcessId(fg, out fgPid) : 0;
        uint curTid = GetCurrentThreadId();
        uint tgtPid;
        uint tgtTid = GetWindowThreadProcessId(hwnd, out tgtPid);
        bool attachedFg = false;
        bool attachedTgt = false;
        try {
            if (fgTid != 0 && fgTid != curTid) attachedFg = AttachThreadInput(curTid, fgTid, true);
            if (tgtTid != 0 && tgtTid != curTid) attachedTgt = AttachThreadInput(curTid, tgtTid, true);
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
        } finally {
            if (attachedTgt) AttachThreadInput(curTid, tgtTid, false);
            if (attachedFg) AttachThreadInput(curTid, fgTid, false);
        }
        Thread.Sleep(80);
        return GetForegroundWindow() == hwnd;
    }

    public static string GetClassNameStr(IntPtr hwnd) {
        var sb = new StringBuilder(256);
        GetClassNameW(hwnd, sb, sb.Capacity);
        return sb.ToString();
    }

    public static string GetWindowTextStr(IntPtr hwnd) {
        var sb = new StringBuilder(512);
        GetWindowTextW(hwnd, sb, sb.Capacity);
        return sb.ToString();
    }

    public static string GetDlgItemText(IntPtr parent, int id) {
        IntPtr child = GetDlgItem(parent, id);
        if (child == IntPtr.Zero) return "";
        int len = (int)SendMessageW(child, WM_GETTEXTLENGTH, IntPtr.Zero, IntPtr.Zero);
        var sb = new StringBuilder(len + 4);
        SendMessageW(child, WM_GETTEXT, new IntPtr(sb.Capacity), sb);
        return sb.ToString();
    }

    public static RECT GetDlgItemRect(IntPtr parent, int id) {
        IntPtr child = GetDlgItem(parent, id);
        RECT rc = new RECT();
        if (child != IntPtr.Zero) GetWindowRect(child, out rc);
        return rc;
    }

    public static List<IntPtr> FindWindowsByPidAndClass(uint pid, string className) {
        var list = new List<IntPtr>();
        EnumWindows((h, lp) => {
            uint wp;
            GetWindowThreadProcessId(h, out wp);
            if (wp == pid) {
                if (string.IsNullOrEmpty(className) || GetClassNameStr(h) == className) {
                    list.Add(h);
                }
            }
            return true;
        }, IntPtr.Zero);
        return list;
    }

    public static IntPtr FindMainWindowByClass(string className, uint? pidFilter) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, lp) => {
            if (!IsWindowVisible(h)) return true;
            if (pidFilter.HasValue) {
                uint wp;
                GetWindowThreadProcessId(h, out wp);
                if (wp != pidFilter.Value) return true;
            }
            if (GetClassNameStr(h) == className) {
                found = h;
                return false;
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static void SendUnicodeChar(char ch) {
        INPUT[] inputs = new INPUT[2];
        inputs[0].type = INPUT_KEYBOARD;
        inputs[0].u.ki.wVk = 0;
        inputs[0].u.ki.wScan = (ushort)ch;
        inputs[0].u.ki.dwFlags = KEYEVENTF_UNICODE;

        inputs[1].type = INPUT_KEYBOARD;
        inputs[1].u.ki.wVk = 0;
        inputs[1].u.ki.wScan = (ushort)ch;
        inputs[1].u.ki.dwFlags = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP;

        SendInput(2, inputs, Marshal.SizeOf(typeof(INPUT)));
    }

    public static string ReadNotepadText(IntPtr notepadHwnd) {
        // 1. Try UIA TextPattern on Document/Edit descendant (works on Windows 11 modern Notepad)
        try {
            var root = AutomationElement.FromHandle(notepadHwnd);
            if (root != null) {
                var cond = new OrCondition(
                    new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.Document),
                    new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.Edit)
                );
                var el = root.FindFirst(TreeScope.Descendants, cond);
                if (el != null) {
                    object pat;
                    if (el.TryGetCurrentPattern(TextPattern.Pattern, out pat)) {
                        return ((TextPattern)pat).DocumentRange.GetText(-1);
                    }
                    if (el.TryGetCurrentPattern(ValuePattern.Pattern, out pat)) {
                        return ((ValuePattern)pat).Current.Value;
                    }
                }
            }
        } catch { }

        // 2. Fallback: WM_GETTEXT on RichEditD2DPT or Edit child
        string found = "";
        EnumChildWindows(notepadHwnd, (ch, lp) => {
            string cls = GetClassNameStr(ch);
            if (cls == "RichEditD2DPT" || cls == "Edit") {
                int len = (int)SendMessageW(ch, WM_GETTEXTLENGTH, IntPtr.Zero, IntPtr.Zero);
                if (len > 0) {
                    var sb = new StringBuilder(len + 4);
                    SendMessageW(ch, WM_GETTEXT, new IntPtr(sb.Capacity), sb);
                    found = sb.ToString();
                    return false;
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static bool FocusNotepadEditor(IntPtr notepadHwnd) {
        bool fg = ForceForeground(notepadHwnd);
        try {
            var root = AutomationElement.FromHandle(notepadHwnd);
            if (root != null) {
                var cond = new OrCondition(
                    new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.Document),
                    new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.Edit)
                );
                var el = root.FindFirst(TreeScope.Descendants, cond);
                if (el != null) {
                    el.SetFocus();
                    Thread.Sleep(50);
                }
            }
        } catch { }
        return GetForegroundWindow() == notepadHwnd && fg;
    }

    public class BackgroundTyper {
        private volatile bool _stop;
        private Thread _thread;
        public string TypedText { get; private set; }
        public int ForegroundMismatchCount { get; private set; }
        public int CursorDriftCount { get; private set; }

        public BackgroundTyper() {
            TypedText = "";
        }

        public string ThreadError { get; private set; }

        public void Start(IntPtr expectedFgHwnd, POINT expectedCursor, string payload, int intervalMs) {
            _stop = false;
            TypedText = "";
            ThreadError = null;
            ForegroundMismatchCount = 0;
            CursorDriftCount = 0;
            _thread = new Thread(() => {
                try {
                    var sb = new StringBuilder();
                    int idx = 0;
                    while (!_stop && idx < payload.Length) {
                        if (GetForegroundWindow() != expectedFgHwnd) {
                            ForegroundMismatchCount++;
                        }
                        POINT cur;
                        if (GetCursorPos(out cur)) {
                            if (cur.X != expectedCursor.X || cur.Y != expectedCursor.Y) {
                                CursorDriftCount++;
                            }
                        }
                        char ch = payload[idx++];
                        SendUnicodeChar(ch);
                        sb.Append(ch);
                        Thread.Sleep(intervalMs);
                    }
                    TypedText = sb.ToString();
                } catch (Exception ex) {
                    ThreadError = ex.ToString();
                }
            });
            _thread.IsBackground = true;
            _thread.Start();
        }

        public void StopAndWait() {
            _stop = true;
            if (_thread != null && _thread.IsAlive) {
                _thread.Join(3000);
            }
        }
    }

    public static bool CheckRegionSolidBlack(byte[] pngBytes, int x, int y, int w, int h, out int nonBlackCount, out int totalChecked) {
        nonBlackCount = 0;
        totalChecked = 0;
        using (var ms = new System.IO.MemoryStream(pngBytes))
        using (var bmp = new Bitmap(ms)) {
            int x0 = Math.Max(0, x + 4);
            int y0 = Math.Max(0, y + 4);
            int x1 = Math.Min(bmp.Width - 1, x + w - 4);
            int y1 = Math.Min(bmp.Height - 1, y + h - 4);
            if (x1 <= x0 || y1 <= y0) return false;
            for (int py = y0; py <= y1; py += 2) {
                for (int px = x0; px <= x1; px += 2) {
                    Color c = bmp.GetPixel(px, py);
                    totalChecked++;
                    if (c.R > 4 || c.G > 4 || c.B > 4) {
                        nonBlackCount++;
                    }
                }
            }
            return totalChecked > 0 && nonBlackCount == 0;
        }
    }

    public static int CountCyanCursorPixels(byte[] pngBytes) {
        // Overlay AI cursor uses vivid cyan RGB(0, 229, 255) / RGB(0, 180..255, 220..255)
        int count = 0;
        using (var ms = new System.IO.MemoryStream(pngBytes))
        using (var bmp = new Bitmap(ms)) {
            for (int y = 0; y < bmp.Height; y += 2) {
                for (int x = 0; x < bmp.Width; x += 2) {
                    Color c = bmp.GetPixel(x, y);
                    if (c.R <= 20 && c.G >= 210 && c.B >= 240) {
                        count++;
                    }
                }
            }
        }
        return count;
    }

    public class LocalHtmlServer : IDisposable {
        private System.Net.HttpListener _listener;
        private Thread _thread;
        public LocalHtmlServer(int port, string html) {
            _listener = new System.Net.HttpListener();
            _listener.Prefixes.Add("http://127.0.0.1:" + port + "/");
            _listener.Start();
            byte[] bytes = Encoding.UTF8.GetBytes(html);
            _thread = new Thread(() => {
                while (_listener.IsListening) {
                    try {
                        var ctx = _listener.GetContext();
                        ctx.Response.ContentType = "text/html; charset=utf-8";
                        ctx.Response.ContentLength64 = bytes.Length;
                        ctx.Response.OutputStream.Write(bytes, 0, bytes.Length);
                        ctx.Response.Close();
                    } catch { break; }
                }
            });
            _thread.IsBackground = true;
            _thread.Start();
        }
        public void Dispose() {
            try { _listener.Stop(); } catch {}
            try { _listener.Close(); } catch {}
        }
    }
}
"@

Add-Type -TypeDefinition $csharp -ReferencedAssemblies System.Drawing, System.Net, UIAutomationClient, UIAutomationTypes

[void][AcuWin32]::SetProcessDpiAwarenessContext([AcuWin32]::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)

$serverExe = Join-Path $ProjectRoot "target\release\computer-use.exe"
$testAppExe = Join-Path $ProjectRoot "target\release\acu-test-app.exe"
if (-not (Test-Path $serverExe)) { throw "Missing $serverExe" }
if (-not (Test-Path $testAppExe)) { throw "Missing $testAppExe" }
if (-not (Test-Path $ArtifactDir)) { New-Item -ItemType Directory -Path $ArtifactDir -Force | Out-Null }

# Helper class for live MCP stdio JSON-RPC client
class McpClient {
    [System.Diagnostics.Process]$Proc
    [System.IO.StreamWriter]$Stdin
    [System.IO.StreamReader]$Stdout
    [System.Threading.Tasks.Task[string]]$StderrTask
    [int]$NextId = 1

    McpClient([string]$exePath) {
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = $exePath
        $psi.UseShellExecute = $false
        $psi.RedirectStandardInput = $true
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        $psi.CreateNoWindow = $true
        $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
        $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
        $psi.EnvironmentVariables["ACU_LOCAL_TEST_AUTO_APPROVE"] = "1"
        $psi.EnvironmentVariables["RUST_LOG"] = "info"

        $this.Proc = New-Object System.Diagnostics.Process
        $this.Proc.StartInfo = $psi
        [void]$this.Proc.Start()
        $this.StderrTask = $this.Proc.StandardError.ReadToEndAsync()
        $this.Stdin = New-Object System.IO.StreamWriter($this.Proc.StandardInput.BaseStream, (New-Object System.Text.UTF8Encoding($false)))
        $this.Stdin.AutoFlush = $true
        $this.Stdout = $this.Proc.StandardOutput
    }

    [string] GetStderr() {
        if ($this.StderrTask -and $this.StderrTask.IsCompleted) {
            return $this.StderrTask.Result
        }
        return "(stderr still streaming)"
    }

    [object] Request([string]$method, [hashtable]$params) {
        $id = $this.NextId++
        $msg = @{
            jsonrpc = "2.0"
            id = $id
            method = $method
            params = $params
        }
        $line = $msg | ConvertTo-Json -Depth 20 -Compress
        $this.Stdin.WriteLine($line)
        $respLine = $this.Stdout.ReadLine()
        if ([string]::IsNullOrEmpty($respLine)) {
            throw "EOF reading MCP stdout for $method. Stderr: $($this.GetStderr())"
        }
        # Strict stdout JSON-RPC hygiene check
        $parsed = $respLine | ConvertFrom-Json
        if ($parsed.id -ne $id) {
            throw "Mismatched JSON-RPC id: expected $id, got $($parsed.id)"
        }
        return $parsed
    }

    [void] Notify([string]$method) {
        $msg = @{ jsonrpc = "2.0"; method = $method }
        $this.Stdin.WriteLine(($msg | ConvertTo-Json -Depth 10 -Compress))
    }

    [object] CallTool([string]$name, [hashtable]$arguments) {
        return $this.Request("tools/call", @{ name = $name; arguments = $arguments })
    }

    [void] Close() {
        try { if ($this.Stdin) { $this.Stdin.Close() } } catch {}
        try {
            if ($this.Proc -and -not $this.Proc.HasExited) {
                if (-not $this.Proc.WaitForExit(3000)) {
                    $this.Proc.Kill()
                }
            }
        } catch {}
    }
}

function Parse-ToolJson($resp) {
    $text = $resp.result.content[0].text
    return ($text | ConvertFrom-Json)
}

function Get-FreeTcpPort {
    $listener = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $port = $listener.LocalEndpoint.Port
    $listener.Stop()
    return $port
}

$results = [ordered]@{}
$spawnedProcs = New-Object System.Collections.Generic.List[System.Diagnostics.Process]
$tempDirs = New-Object System.Collections.Generic.List[string]
$httpListener = $null
$mcp = $null
$mcp2 = $null

function Record-Result([string]$key, [bool]$passed, [string]$detail, [hashtable]$metrics = @{}) {
    $results[$key] = [ordered]@{
        passed = $passed
        detail = $detail
        metrics = $metrics
    }
    $tag = if ($passed) { "PASS" } else { "FAIL" }
    Write-Output "[$tag] $key : $detail"
}

try {
    # =========================================================================
    # Start live MCP server (production mode, NOT headless!)
    # =========================================================================
    $mcp = [McpClient]::new($serverExe)
    $initResp = $mcp.Request("initialize", @{
        protocolVersion = "2025-11-25"
        capabilities = @{}
        clientInfo = @{ name = "acu-live-verifier"; version = "1.0.0" }
    })
    $mcp.Notify("notifications/initialized")
    $toolsResp = $mcp.Request("tools/list", @{})
    $toolNames = @($toolsResp.result.tools | ForEach-Object { $_.name })
    Write-Output "MCP Initialized: server=$($initResp.result.serverInfo.name) v$($initResp.result.serverInfo.version), tools=$($toolNames -join ',')"

    # =========================================================================
    # ITEM 1: MCP Image Pipeline (verify_image_pipeline) — NO seed (real OS RNG)
    # =========================================================================
    $vipResp = $mcp.CallTool("verify_image_pipeline", @{})
    $vipBlocks = $vipResp.result.content
    $vipMeta = Parse-ToolJson $vipResp
    $vipPngBytes = [Convert]::FromBase64String($vipBlocks[1].data)
    $isPngMagic = ($vipPngBytes.Length -gt 8 -and $vipPngBytes[0] -eq 0x89 -and $vipPngBytes[1] -eq 0x50 -and $vipPngBytes[2] -eq 0x4E -and $vipPngBytes[3] -eq 0x47)
    $vipPath = Join-Path $ArtifactDir "verify_image_pipeline.png"
    [System.IO.File]::WriteAllBytes($vipPath, $vipPngBytes)
    $vipOk = ($vipBlocks.Count -eq 2 -and $vipBlocks[1].type -eq "image" -and $vipBlocks[1].mimeType -eq "image/png" -and $isPngMagic -and $vipMeta.width -eq 320 -and $vipMeta.height -eq 240 -and $vipMeta.shape_count -eq 3 -and $vipMeta.answer_sha256.Length -eq 64)
    Record-Result "01_verify_image_pipeline" $vipOk "challenge=$($vipMeta.challenge_id) sha256=$($vipMeta.answer_sha256) bytes=$($vipPngBytes.Length) saved=$vipPath" @{
        challenge_id = $vipMeta.challenge_id
        answer_sha256 = $vipMeta.answer_sha256
        png_path = $vipPath
        png_bytes = $vipPngBytes.Length
    }

    # =========================================================================
    # Launch REAL Notepad A (left) and REAL acu-test-app B (right)
    # =========================================================================
    $notepadProc = Start-Process -FilePath "notepad.exe" -PassThru
    $spawnedProcs.Add($notepadProc)
    $notepadHwnd = [IntPtr]::Zero
    for ($i = 0; $i -lt 50; $i++) {
        Start-Sleep -Milliseconds 120
        $notepadHwnd = [AcuWin32]::FindMainWindowByClass("Notepad", $null)
        if ($notepadHwnd -ne [IntPtr]::Zero) { break }
    }
    if ($notepadHwnd -eq [IntPtr]::Zero) { throw "Failed to find Notepad window" }
    # Position Notepad A cleanly on the left
    [void][AcuWin32]::ShowWindow($notepadHwnd, [AcuWin32]::SW_RESTORE)
    [void][AcuWin32]::MoveWindow($notepadHwnd, 60, 120, 820, 760, $true)
    Start-Sleep -Milliseconds 200

    $testAppProc = Start-Process -FilePath $testAppExe -ArgumentList "--no-activate --x 960 --y 120" -PassThru
    $spawnedProcs.Add($testAppProc)
    $testAppHwnd = [IntPtr]::Zero
    for ($i = 0; $i -lt 40; $i++) {
        Start-Sleep -Milliseconds 100
        $testAppHwnd = [AcuWin32]::FindMainWindowByClass("AcuTestAppMain", [uint32]$testAppProc.Id)
        if ($testAppHwnd -ne [IntPtr]::Zero) { break }
    }
    if ($testAppHwnd -eq [IntPtr]::Zero) { throw "Failed to find AcuTestAppMain window" }
    Start-Sleep -Milliseconds 250

    # Ensure Notepad A is foreground and focused
    $fgOk = [AcuWin32]::FocusNotepadEditor($notepadHwnd)
    if (-not $fgOk) { throw "Could not focus Notepad A (fg=$([AcuWin32]::GetForegroundWindow()))" }

    # Place real mouse cursor cleanly inside Notepad A and record it
    [void][AcuWin32]::SetCursorPos(320, 420)
    Start-Sleep -Milliseconds 80
    $cursorBefore = New-Object AcuWin32+POINT
    [void][AcuWin32]::GetCursorPos([ref]$cursorBefore)

    # list_windows -> bind session on B
    $lwResp = $mcp.CallTool("list_windows", @{ filter_process = "acu-test-app" })
    $lwEnv = Parse-ToolJson $lwResp
    $bWin = $lwEnv.data.windows | Where-Object { $_.identity.pid -eq $testAppProc.Id } | Select-Object -First 1
    if ($null -eq $bWin) { throw "acu-test-app not found in list_windows" }

    $emergencyHotkey = $lwEnv.data.emergency_hotkey
    $emergencyConflict = $lwEnv.data.emergency_hotkey_conflict
    $ocrLangs = @($lwEnv.data.available_ocr_languages)
    $monitors = @($lwEnv.data.monitors)

    $ssResp = $mcp.CallTool("start_session", @{
        hwnd = [uint64]$bWin.identity.hwnd
        pid = [uint32]$bWin.identity.pid
        process_creation_time_100ns = [uint64]$bWin.identity.process_creation_time_100ns
        show_cursor = $true
    })
    $ss = Parse-ToolJson $ssResp
    $sessionId = $ss.session_id

    # Observe B initially
    $obsResp = $mcp.CallTool("observe", @{
        session_id = $sessionId
        scope = "full"
        include_screenshot = $true
        include_som = $true
        include_ocr = $true
    })
    $obsEnv = Parse-ToolJson $obsResp
    $obsData = $obsEnv.data
    $stateId = $obsData.state_id
    $obsRawText = $obsResp.result.content[0].text
    $obsPngBytes = [Convert]::FromBase64String($obsResp.result.content[1].data)
    $obsPngPath = Join-Path $ArtifactDir "observe_test_app.png"
    [System.IO.File]::WriteAllBytes($obsPngPath, $obsPngBytes)

    # =========================================================================
    # ITEM 2: Cursor Independence
    # =========================================================================
    $inputEl = $obsData.elements | Where-Object { $_.role -eq "edit" -and -not $_.is_password } | Select-Object -First 1
    $applyEl = $obsData.elements | Where-Object { $_.role -eq "button" -and $_.name -match "Apply" } | Select-Object -First 1
    $checkEl = $obsData.elements | Where-Object { $_.role -eq "check_box" } | Select-Object -First 1
    $comboEl = $obsData.elements | Where-Object { $_.role -eq "combo_box" } | Select-Object -First 1
    $listEl  = $obsData.elements | Where-Object { $_.role -eq "list" } | Select-Object -First 1
    $pwEl    = $obsData.elements | Where-Object { $_.is_password -eq $true } | Select-Object -First 1

    $pt1 = Parse-ToolJson ($mcp.CallTool("point_at", @{
        session_id = $sessionId
        state_id = $stateId
        target = @{ by = "element_id"; element_id = $inputEl.element_id }
        label = "Hover Input"
    }))
    $cAfter1 = New-Object AcuWin32+POINT
    [void][AcuWin32]::GetCursorPos([ref]$cAfter1)

    $pt2 = Parse-ToolJson ($mcp.CallTool("point_at", @{
        session_id = $sessionId
        state_id = $stateId
        target = @{ by = "element_id"; element_id = $applyEl.element_id }
        label = "Hover Apply"
    }))
    $cAfter2 = New-Object AcuWin32+POINT
    [void][AcuWin32]::GetCursorPos([ref]$cAfter2)

    $fgAfterPoint = [AcuWin32]::GetForegroundWindow()
    $delta1 = [Math]::Abs($cAfter1.X - $cursorBefore.X) + [Math]::Abs($cAfter1.Y - $cursorBefore.Y)
    $delta2 = [Math]::Abs($cAfter2.X - $cursorBefore.X) + [Math]::Abs($cAfter2.Y - $cursorBefore.Y)
    $aiMoved = ($pt1.position.x -ne $pt2.position.x -or $pt1.position.y -ne $pt2.position.y)
    $aiOnB = ($pt2.position.x -ge $bWin.bounds.left -and $pt2.position.x -le $bWin.bounds.right)
    $item2Ok = ($pt1.located -and $pt2.located -and $pt1.isolation_preserved -and $pt2.isolation_preserved -and $delta1 -eq 0 -and $delta2 -eq 0 -and $aiMoved -and $aiOnB -and $fgAfterPoint -eq $notepadHwnd)
    Record-Result "02_cursor_independence" $item2Ok "real_cursor_delta=$($delta1+$delta2), ai_pt1=($($pt1.position.x),$($pt1.position.y)), ai_pt2=($($pt2.position.x),$($pt2.position.y)), fg_preserved=$($fgAfterPoint -eq $notepadHwnd)" @{
        real_cursor_before = "$($cursorBefore.X),$($cursorBefore.Y)"
        real_cursor_after = "$($cAfter2.X),$($cAfter2.Y)"
        ai_pt1 = "$($pt1.position.x),$($pt1.position.y)"
        ai_pt2 = "$($pt2.position.x),$($pt2.position.y)"
    }

    # =========================================================================
    # ITEM 5 (part 1): Overlay Click-Through & Screenshot Exclusion (while cursor visible!)
    # =========================================================================
    $overlayHwnds = [AcuWin32]::FindWindowsByPidAndClass([uint32]$mcp.Proc.Id, "AcuOverlayMonitorWindowClass")
    $exStyleOk = $false
    $hitTestOk = $false
    $mouseActOk = $false
    $wdaOk = $false
    $requiredEx = [AcuWin32]::WS_EX_LAYERED -bor [AcuWin32]::WS_EX_TRANSPARENT -bor [AcuWin32]::WS_EX_NOACTIVATE -bor [AcuWin32]::WS_EX_TOOLWINDOW -bor [AcuWin32]::WS_EX_TOPMOST
    foreach ($oh in $overlayHwnds) {
        $ex = [uint32]([AcuWin32]::GetWindowLongPtr($oh, [AcuWin32]::GWL_EXSTYLE).ToInt64() -band 0xFFFFFFFF)
        $ht = [AcuWin32]::SendMessageW($oh, [AcuWin32]::WM_NCHITTEST, [IntPtr]::Zero, [IntPtr]::Zero).ToInt64()
        $ma = [AcuWin32]::SendMessageW($oh, [AcuWin32]::WM_MOUSEACTIVATE, [IntPtr]::Zero, [IntPtr]::Zero).ToInt64()
        [uint32]$aff = 0
        $affOk = [AcuWin32]::GetWindowDisplayAffinity($oh, [ref]$aff)
        $exStyleOk = (($ex -band $requiredEx) -eq $requiredEx)
        $hitTestOk = ($ht -eq [AcuWin32]::HTTRANSPARENT)
        $mouseActOk = ($ma -eq [AcuWin32]::MA_NOACTIVATE)
        $wdaOk = ($affOk -and (($aff -band [AcuWin32]::WDA_EXCLUDEFROMCAPTURE) -ne 0))
    }
    # Capture B with include_som=false while cyan AI cursor is actively displayed over Apply button!
    $obsNoSomResp = $mcp.CallTool("observe", @{
        session_id = $sessionId
        scope = "visual"
        include_screenshot = $true
        include_som = $false
        include_ocr = $false
    })
    $obsNoSomEnv = Parse-ToolJson $obsNoSomResp
    $noSomPng = [Convert]::FromBase64String($obsNoSomResp.result.content[1].data)
    $cyanCount = [AcuWin32]::CountCyanCursorPixels($noSomPng)
    $wdaReported = [bool]$obsNoSomEnv.data.frame_integrity.wda_excluded
    $usedFallback = [bool]$obsNoSomEnv.data.frame_integrity.used_overlay_hide_fallback
    $item5Ok = ($overlayHwnds.Count -ge 1 -and $exStyleOk -and $hitTestOk -and $mouseActOk -and $wdaOk -and $wdaReported -and -not $usedFallback -and $cyanCount -eq 0)
    Record-Result "05_overlay_clickthrough_and_exclusion" $item5Ok "overlay_hwnds=$($overlayHwnds.Count) exStyle=$exStyleOk htTransparent=$hitTestOk maNoActivate=$mouseActOk wda=$wdaOk wdaReported=$wdaReported hideFallback=$usedFallback cyanPixelsInShot=$cyanCount" @{
        overlay_hwnd_count = $overlayHwnds.Count
        cyan_pixels = $cyanCount
    }

    # Refresh full state_id after visual observe
    $obsResp = $mcp.CallTool("observe", @{
        session_id = $sessionId
        scope = "full"
        include_screenshot = $true
        include_som = $true
        include_ocr = $true
    })
    $obsEnv = Parse-ToolJson $obsResp
    $obsData = $obsEnv.data
    $stateId = $obsData.state_id
    $obsRawText = $obsResp.result.content[0].text
    $obsPngBytes = [Convert]::FromBase64String($obsResp.result.content[1].data)

    # =========================================================================
    # ITEM 3: Core Dual-App Input Isolation (Notepad A + Test-App B) + Password Redaction
    # =========================================================================
    $inputEl = $obsData.elements | Where-Object { $_.role -eq "edit" -and -not $_.is_password } | Select-Object -First 1
    $applyEl = $obsData.elements | Where-Object { $_.role -eq "button" -and $_.name -match "Apply" } | Select-Object -First 1
    $checkEl = $obsData.elements | Where-Object { $_.role -eq "check_box" } | Select-Object -First 1
    $comboEl = $obsData.elements | Where-Object { $_.role -eq "combo_box" } | Select-Object -First 1
    $listEl  = $obsData.elements | Where-Object { $_.role -eq "list" } | Select-Object -First 1
    $pwEl    = $obsData.elements | Where-Object { $_.is_password -eq $true } | Select-Object -First 1

    # Verify password never leaked in UIA/OCR/JSON AND solid black in PNG!
    $pwLeaked = $obsRawText.Contains("TopSecret123!")
    $pwNonBlack = -1; $pwTotal = 0; $pwBlackOk = $false
    if ($null -ne $pwEl -and $null -ne $obsData.frame_integrity.image_mapping) {
        $im = $obsData.frame_integrity.image_mapping
        $capW = [double]($im.capture_origin.right - $im.capture_origin.left)
        $capH = [double]($im.capture_origin.bottom - $im.capture_origin.top)
        $sx = [double]$im.content_width / $capW
        $sy = [double]$im.content_height / $capH
        $px = [int][Math]::Round($im.letterbox_offset_x + ($pwEl.bounds.left - $im.capture_origin.left) * $sx)
        $py = [int][Math]::Round($im.letterbox_offset_y + ($pwEl.bounds.top - $im.capture_origin.top) * $sy)
        $pw = [int][Math]::Round(($pwEl.bounds.right - $pwEl.bounds.left) * $sx)
        $ph = [int][Math]::Round(($pwEl.bounds.bottom - $pwEl.bounds.top) * $sy)
        $pwBlackOk = [AcuWin32]::CheckRegionSolidBlack($obsPngBytes, $px, $py, $pw, $ph, [ref]$pwNonBlack, [ref]$pwTotal)
    }

    # Start concurrent REAL typing into Notepad A while automating B!
    $notepadPayload = "User typing concurrently in Notepad A without any interruption! 0123456789 ABCDEFGHIJKLMNOPQRSTUVWXYZ"
    $typer = New-Object AcuWin32+BackgroundTyper
    $typer.Start($notepadHwnd, $cursorBefore, $notepadPayload, 35)

    $actSet = Parse-ToolJson ($mcp.CallTool("act", @{
        session_id = $sessionId
        state_id = $stateId
        action_id = "acc3-set-1"
        target = @{ by = "element_id"; element_id = $inputEl.element_id }
        action = @{ type = "set_value"; text = "Hello Independent World" }
        label = "Fill Input"
    }))
    $stateId = if ($actSet.new_state_id) { $actSet.new_state_id } else { $stateId }

    $actInvoke = Parse-ToolJson ($mcp.CallTool("act", @{
        session_id = $sessionId
        state_id = $stateId
        action_id = "acc3-invoke-1"
        target = @{ by = "element_id"; element_id = $applyEl.element_id }
        action = @{ type = "invoke" }
        verify = @{ expect_text_contains = "Applied #1: Hello Independent World" }
        label = "Click Apply"
    }))
    $stateId = if ($actInvoke.new_state_id) { $actInvoke.new_state_id } else { $stateId }

    $actToggle = Parse-ToolJson ($mcp.CallTool("act", @{
        session_id = $sessionId
        state_id = $stateId
        action_id = "acc3-toggle-1"
        target = @{ by = "element_id"; element_id = $checkEl.element_id }
        action = @{ type = "toggle"; desired_state = $true }
        label = "Check Enable"
    }))
    $stateId = if ($actToggle.new_state_id) { $actToggle.new_state_id } else { $stateId }

    $actSelect = Parse-ToolJson ($mcp.CallTool("act", @{
        session_id = $sessionId
        state_id = $stateId
        action_id = "acc3-select-1"
        target = @{ by = "element_id"; element_id = $comboEl.element_id }
        action = @{ type = "select"; item_text = "Beta" }
        label = "Select Beta"
    }))
    $stateId = if ($actSelect.new_state_id) { $actSelect.new_state_id } else { $stateId }

    $actScroll = Parse-ToolJson ($mcp.CallTool("act", @{
        session_id = $sessionId
        state_id = $stateId
        action_id = "acc3-scroll-1"
        target = @{ by = "element_id"; element_id = $listEl.element_id }
        action = @{ type = "scroll"; delta_x = 0; delta_y = 3 }
        label = "Scroll List"
    }))
    $stateId = if ($actScroll.new_state_id) { $actScroll.new_state_id } else { $stateId }

    $typer.StopAndWait()
    Start-Sleep -Milliseconds 150

    $notepadActualText = ([AcuWin32]::ReadNotepadText($notepadHwnd)).TrimEnd("`r", "`n")
    $bResultText = [AcuWin32]::GetDlgItemText($testAppHwnd, 103)
    $bStatusText = [AcuWin32]::GetDlgItemText($testAppHwnd, 109)
    $cAfter3 = New-Object AcuWin32+POINT
    [void][AcuWin32]::GetCursorPos([ref]$cAfter3)
    $fgAfter3 = [AcuWin32]::GetForegroundWindow()

    $allActsVerified = ($actSet.status -eq "verified" -and $actInvoke.status -eq "verified" -and $actToggle.status -eq "verified" -and $actSelect.status -eq "verified" -and $actScroll.status -eq "verified")
    $allIsoPreserved = ($actSet.isolation_preserved -and $actInvoke.isolation_preserved -and $actToggle.isolation_preserved -and $actSelect.isolation_preserved -and $actScroll.isolation_preserved)
    $activationsZero = $bStatusText.Contains("Activations: 0")
    $notepadIntact = ($typer.TypedText.Length -ge 20 -and $notepadActualText.Contains($typer.TypedText))
    $cursorUntouched3 = ($cAfter3.X -eq $cursorBefore.X -and $cAfter3.Y -eq $cursorBefore.Y -and $typer.CursorDriftCount -eq 0)
    $fgUntouched3 = ($fgAfter3 -eq $notepadHwnd -and $typer.ForegroundMismatchCount -eq 0)

    $item3Ok = ($allActsVerified -and $allIsoPreserved -and $bResultText -eq "Applied #1: Hello Independent World" -and $activationsZero -and $notepadIntact -and $cursorUntouched3 -and $fgUntouched3 -and -not $pwLeaked -and $pwBlackOk)
    Record-Result "03_dual_app_isolation_and_password_redaction" $item3Ok "acts=($($actSet.status),$($actInvoke.status),$($actToggle.status),$($actSelect.status),$($actScroll.status)) result='$bResultText' status='$bStatusText' notepadTyped=$($typer.TypedText.Length)chars intact=$notepadIntact fgMismatch=$($typer.ForegroundMismatchCount) cursorDrift=$($typer.CursorDriftCount) pwLeaked=$pwLeaked pwBlack=$pwBlackOk(nonBlack=$pwNonBlack/$pwTotal)" @{
        result_label = $bResultText
        status_line = $bStatusText
        notepad_typed_len = $typer.TypedText.Length
        notepad_actual_len = $notepadActualText.Length
        pw_redacted_regions = $obsData.frame_integrity.redacted_regions_count
        ocr_lines = if ($obsData.ocr) { $obsData.ocr.lines.Count } else { 0 }
        ocr_lang = if ($obsData.ocr) { $obsData.ocr.language_tag } else { "none" }
    }

    # =========================================================================
    # ITEM 7: DPI & Coordinate Accuracy on live 150% DPI monitor (<= 2px)
    # =========================================================================
    $im = $obsData.frame_integrity.image_mapping
    $maxErrPx = 0.0
    $dpiChecks = @()
    foreach ($ctrl in @(
        @{ name = "Input"; id = 101; el = $inputEl },
        @{ name = "Apply"; id = 102; el = $applyEl },
        @{ name = "CheckBox"; id = 104; el = $checkEl },
        @{ name = "ComboBox"; id = 105; el = $comboEl }
    )) {
        $winRc = [AcuWin32]::GetDlgItemRect($testAppHwnd, $ctrl.id)
        $trueCx = ($winRc.Left + $winRc.Right) / 2.0
        $trueCy = ($winRc.Top + $winRc.Bottom) / 2.0
        $capW = [double]($im.capture_origin.right - $im.capture_origin.left)
        $capH = [double]($im.capture_origin.bottom - $im.capture_origin.top)
        $sx = [double]$im.content_width / $capW
        $sy = [double]$im.content_height / $capH
        $imgX = $im.letterbox_offset_x + ($trueCx - $im.capture_origin.left) * $sx
        $imgY = $im.letterbox_offset_y + ($trueCy - $im.capture_origin.top) * $sy

        $ptImg = Parse-ToolJson ($mcp.CallTool("point_at", @{
            session_id = $sessionId
            state_id = $stateId
            image_point = @{ x = $imgX; y = $imgY }
            label = "DPI $($ctrl.name)"
        }))
        $errX = [Math]::Abs($ptImg.position.x - $trueCx)
        $errY = [Math]::Abs($ptImg.position.y - $trueCy)
        $err = [Math]::Sqrt($errX * $errX + $errY * $errY)
        if ($err -gt $maxErrPx) { $maxErrPx = $err }
        $dpiChecks += "$($ctrl.name):err=$([Math]::Round($err,2))px"
    }
    $winDpi = [AcuWin32]::GetDpiForWindow($testAppHwnd)
    $item7Ok = ($maxErrPx -le 2.0)
    Record-Result "07_dpi_150pct_coord_mapping" $item7Ok "window_dpi=$winDpi monitors=$($monitors.Count) max_err_px=$([Math]::Round($maxErrPx,2)) checks=[$($dpiChecks -join ', ')]" @{
        window_dpi = $winDpi
        max_error_px = [Math]::Round($maxErrPx, 3)
        monitor_count = $monitors.Count
    }

    # =========================================================================
    # ITEM 9: Pure Canvas Blocked in Independent Mode
    # =========================================================================
    $canvasRc = [AcuWin32]::GetDlgItemRect($testAppHwnd, 108)
    $canvasCx = [int](($canvasRc.Left + $canvasRc.Right) / 2)
    $canvasCy = [int](($canvasRc.Top + $canvasRc.Bottom) / 2)
    $canvasEl = $obsData.elements | Where-Object { $_.class_name -eq "AcuPureCanvas" -or $_.name -match "Pure Canvas" } | Select-Object -First 1

    $actCanvasClick = Parse-ToolJson ($mcp.CallTool("act", @{
        session_id = $sessionId
        state_id = $stateId
        action_id = "acc9-canvas-click-1"
        target = @{ by = "physical_coords"; x = $canvasCx; y = $canvasCy }
        action = @{ type = "click_coords"; point = @{ x = $canvasCx; y = $canvasCy }; button = "left"; double_click = $false }
        label = "Canvas Click"
    }))

    $actCanvasInvoke = $null
    if ($null -ne $canvasEl) {
        $actCanvasInvoke = Parse-ToolJson ($mcp.CallTool("act", @{
            session_id = $sessionId
            state_id = $stateId
            action_id = "acc9-canvas-invoke-1"
            target = @{ by = "element_id"; element_id = $canvasEl.element_id }
            action = @{ type = "invoke" }
            label = "Canvas Invoke"
        }))
    }

    $bStatusAfterCanvas = [AcuWin32]::GetDlgItemText($testAppHwnd, 109)
    $fgAfter9 = [AcuWin32]::GetForegroundWindow()
    $cAfter9 = New-Object AcuWin32+POINT
    [void][AcuWin32]::GetCursorPos([ref]$cAfter9)
    $canvasBlockedOk = ($actCanvasClick.status -eq "blocked" -and $actCanvasClick.error_code -eq "requires_foreground")
    $canvasInvokeBlockedOk = ($null -eq $actCanvasInvoke -or ($actCanvasInvoke.status -eq "blocked" -and ($actCanvasInvoke.error_code -eq "requires_foreground" -or $actCanvasInvoke.error_code -eq "uia_pattern_unsupported")))
    $item9Ok = ($canvasBlockedOk -and $canvasInvokeBlockedOk -and $bStatusAfterCanvas.Contains("CanvasClicks: 0") -and $bStatusAfterCanvas.Contains("Activations: 0") -and $fgAfter9 -eq $notepadHwnd -and $cAfter9.X -eq $cursorBefore.X -and $cAfter9.Y -eq $cursorBefore.Y)
    Record-Result "09_pure_canvas_blocked_independent" $item9Ok "click_coords=($($actCanvasClick.status)/$($actCanvasClick.error_code)) invoke=$(if($actCanvasInvoke){"$($actCanvasInvoke.status)/$($actCanvasInvoke.error_code)"}else{'n/a'}) status='$bStatusAfterCanvas'" @{
        click_status = $actCanvasClick.status
        click_error = $actCanvasClick.error_code
        invoke_status = if ($actCanvasInvoke) { $actCanvasInvoke.status } else { $null }
        invoke_error = if ($actCanvasInvoke) { $actCanvasInvoke.error_code } else { $null }
    }

    # =========================================================================
    # ITEM 4: Occluded Background Preview ("后台 / Background")
    # =========================================================================
    # Move Notepad A directly ON TOP OF Test-App B to fully occlude B while keeping Notepad A foreground!
    $bRect = New-Object AcuWin32+RECT
    [void][AcuWin32]::GetWindowRect($testAppHwnd, [ref]$bRect)
    [void][AcuWin32]::MoveWindow($notepadHwnd, $bRect.Left - 20, $bRect.Top - 20, ($bRect.Right - $bRect.Left) + 40, ($bRect.Bottom - $bRect.Top) + 40, $true)
    [void][AcuWin32]::ForceForeground($notepadHwnd)
    Start-Sleep -Milliseconds 250

    $obsOccResp = $mcp.CallTool("observe", @{
        session_id = $sessionId
        scope = "full"
        include_screenshot = $true
        include_som = $false
        include_ocr = $false
    })
    $obsOcc = (Parse-ToolJson $obsOccResp).data
    $occStateId = $obsOcc.state_id
    $occInput = $obsOcc.elements | Where-Object { $_.role -eq "edit" -and -not $_.is_password } | Select-Object -First 1
    $occApply = $obsOcc.elements | Where-Object { $_.role -eq "button" -and $_.name -match "Apply" } | Select-Object -First 1

    $ptOcc = Parse-ToolJson ($mcp.CallTool("point_at", @{
        session_id = $sessionId
        state_id = $occStateId
        target = @{ by = "element_id"; element_id = $occApply.element_id }
        label = "Occluded Apply"
    }))
    $previewHwnds = [AcuWin32]::FindWindowsByPidAndClass([uint32]$mcp.Proc.Id, "AcuBackgroundPreviewWindowClass")
    $previewVisible = $false
    foreach ($phw in $previewHwnds) {
        if ([AcuWin32]::IsWindowVisible($phw)) { $previewVisible = $true }
    }
    $fgAfterOccPt = [AcuWin32]::GetForegroundWindow()

    $actOccSet = Parse-ToolJson ($mcp.CallTool("act", @{
        session_id = $sessionId
        state_id = $occStateId
        action_id = "acc4-occ-set"
        target = @{ by = "element_id"; element_id = $occInput.element_id }
        action = @{ type = "set_value"; text = "Occluded Background Update" }
        label = "Occluded Set"
    }))
    $occStateId = if ($actOccSet.new_state_id) { $actOccSet.new_state_id } else { $occStateId }

    $actOccInv = Parse-ToolJson ($mcp.CallTool("act", @{
        session_id = $sessionId
        state_id = $occStateId
        action_id = "acc4-occ-inv"
        target = @{ by = "element_id"; element_id = $occApply.element_id }
        action = @{ type = "invoke" }
        verify = @{ expect_text_contains = "Applied #2: Occluded Background Update" }
        label = "Occluded Invoke"
    }))
    $fgAfterOccAct = [AcuWin32]::GetForegroundWindow()
    $bResultAfterOcc = [AcuWin32]::GetDlgItemText($testAppHwnd, 103)
    $bStatusAfterOcc = [AcuWin32]::GetDlgItemText($testAppHwnd, 109)

    $occDetected = ($obsOcc.occlusion -eq "fully_occluded" -or $obsOcc.occlusion -eq "partially_occluded")
    $item4Ok = ($occDetected -and $ptOcc.visibility -eq "background_preview" -and $previewVisible -and $fgAfterOccPt -eq $notepadHwnd -and $fgAfterOccAct -eq $notepadHwnd -and $actOccSet.status -eq "verified" -and $actOccInv.status -eq "verified" -and $bResultAfterOcc -eq "Applied #2: Occluded Background Update" -and $bStatusAfterOcc.Contains("Activations: 0"))
    Record-Result "04_occluded_background_preview" $item4Ok "occlusion=$($obsOcc.occlusion) visibility=$($ptOcc.visibility) previewVisible=$previewVisible fgPreserved=$($fgAfterOccAct -eq $notepadHwnd) result='$bResultAfterOcc' status='$bStatusAfterOcc'" @{
        occlusion = $obsOcc.occlusion
        visibility = $ptOcc.visibility
        preview_visible = $previewVisible
    }

    # Move Notepad A back to left side so B is visible again
    [void][AcuWin32]::MoveWindow($notepadHwnd, 60, 120, 820, 760, $true)
    [void][AcuWin32]::ForceForeground($notepadHwnd)
    Start-Sleep -Milliseconds 150

    # =========================================================================
    # ITEM 8: Stale State Rejection (move/resize B after observe -> reject old state_id)
    # =========================================================================
    $obsStale = (Parse-ToolJson ($mcp.CallTool("observe", @{
        session_id = $sessionId
        scope = "controls"
        include_screenshot = $false
    }))).data
    $oldStateId = $obsStale.state_id
    $staleApply = $obsStale.elements | Where-Object { $_.role -eq "button" -and $_.name -match "Apply" } | Select-Object -First 1

    # Move B without activating it!
    [void][AcuWin32]::SetWindowPos($testAppHwnd, [IntPtr]::Zero, $bRect.Left + 45, $bRect.Top + 35, 0, 0, [AcuWin32]::SWP_NOSIZE -bor [AcuWin32]::SWP_NOZORDER -bor [AcuWin32]::SWP_NOACTIVATE)
    Start-Sleep -Milliseconds 100

    $actStale = Parse-ToolJson ($mcp.CallTool("act", @{
        session_id = $sessionId
        state_id = $oldStateId
        action_id = "acc8-stale-1"
        target = @{ by = "element_id"; element_id = $staleApply.element_id }
        action = @{ type = "invoke" }
        label = "Stale Invoke"
    }))
    $bResultAfterStale = [AcuWin32]::GetDlgItemText($testAppHwnd, 103)
    $item8Ok = ($actStale.status -eq "stale_state" -and $actStale.error_code -eq "stale_state" -and $bResultAfterStale -eq "Applied #2: Occluded Background Update")
    Record-Result "08_stale_state_rejection" $item8Ok "status=$($actStale.status) error_code=$($actStale.error_code) result_unchanged='$bResultAfterStale'" @{
        status = $actStale.status
        error_code = $actStale.error_code
    }

    # Stop B session before CDP test
    $stopB = Parse-ToolJson ($mcp.CallTool("stop_session", @{ session_id = $sessionId }))

    # =========================================================================
    # ITEM 6: Hybrid Routing — REAL Microsoft Edge CDP Test
    # =========================================================================
    $edgePath = "$env:ProgramFiles (x86)\Microsoft\Edge\Application\msedge.exe"
    if (-not (Test-Path $edgePath)) { $edgePath = "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe" }
    if (-not (Test-Path $edgePath)) { throw "msedge.exe not found" }

    $httpPort = Get-FreeTcpPort
    $cdpPort = Get-FreeTcpPort
    $edgeProfile = Join-Path $env:TEMP ("acu-verify-edge-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $edgeProfile -Force | Out-Null
    $tempDirs.Add($edgeProfile)

    # Tiny background loopback HTTP server (in-process C# thread, instant Dispose)
    $cdpHtml = @"
<!doctype html>
<html>
<head><meta charset="utf-8"><title>ACU Live CDP Verification Page</title></head>
<body style="font-family:Segoe UI,sans-serif;padding:24px;">
  <h2>ACU CDP Test</h2>
  <label for="msg">Message:</label>
  <input id="msg" type="text" value="" />
  <button id="apply" type="button">Apply Web</button>
  <div id="result">Web Ready</div>
  <label for="pw">Secret:</label>
  <input id="pw" type="password" value="WebSecret99!" />
  <script>
    document.getElementById('apply').addEventListener('click', function() {
      document.getElementById('result').textContent = 'WebApplied: ' + document.getElementById('msg').value;
    });
  </script>
</body>
</html>
"@
    $httpListener = New-Object AcuWin32+LocalHtmlServer($httpPort, $cdpHtml)

    Start-Sleep -Milliseconds 300
    $pageUrl = "http://127.0.0.1:$httpPort/"
    $edgeArgs = "--remote-debugging-port=$cdpPort --user-data-dir=`"$edgeProfile`" --no-first-run --no-default-browser-check --new-window --window-position=940,120 --window-size=900,700 $pageUrl"
    $edgeProc = Start-Process -FilePath $edgePath -ArgumentList $edgeArgs -PassThru
    $spawnedProcs.Add($edgeProc)

    $cdpTarget = $null
    for ($i = 0; $i -lt 50; $i++) {
        Start-Sleep -Milliseconds 200
        try {
            $targets = Invoke-RestMethod -Uri "http://127.0.0.1:$cdpPort/json/list" -TimeoutSec 2
            $cdpTarget = $targets | Where-Object { $_.type -eq "page" -and $_.url -like "http://127.0.0.1:$httpPort/*" } | Select-Object -First 1
            if ($null -ne $cdpTarget -and $cdpTarget.webSocketDebuggerUrl) { break }
        } catch {}
    }
    if ($null -eq $cdpTarget) { throw "Edge CDP target page did not appear on port $cdpPort" }

    # Wait for Edge window to finish initial startup activation, THEN focus Notepad A firmly!
    $edgeWin = $null
    for ($i = 0; $i -lt 30; $i++) {
        $lwEdge = Parse-ToolJson ($mcp.CallTool("list_windows", @{ filter_title = "ACU Live CDP Verification Page" }))
        $edgeWin = $lwEdge.data.windows | Select-Object -First 1
        if ($null -ne $edgeWin) { break }
        Start-Sleep -Milliseconds 150
    }
    if ($null -eq $edgeWin) {
        $lwEdge2 = Parse-ToolJson ($mcp.CallTool("list_windows", @{ filter_process = "msedge" }))
        $edgeWin = $lwEdge2.data.windows | Select-Object -First 1
    }
    if ($null -eq $edgeWin) { throw "Edge window not found in list_windows" }

    Start-Sleep -Milliseconds 500
    [void][AcuWin32]::ForceForeground($notepadHwnd)
    Start-Sleep -Milliseconds 200
    $cBeforeCdp = New-Object AcuWin32+POINT
    [void][AcuWin32]::GetCursorPos([ref]$cBeforeCdp)

    $ssEdge = Parse-ToolJson ($mcp.CallTool("start_session", @{
        hwnd = [uint64]$edgeWin.identity.hwnd
        pid = [uint32]$edgeWin.identity.pid
        process_creation_time_100ns = [uint64]$edgeWin.identity.process_creation_time_100ns
        cdp_ws_url = [string]$cdpTarget.webSocketDebuggerUrl
        cdp_target_id = [string]$cdpTarget.id
        show_cursor = $true
    }))
    $edgeSessionId = $ssEdge.session_id

    $obsEdgeResp = $mcp.CallTool("observe", @{
        session_id = $edgeSessionId
        scope = "controls"
        include_screenshot = $false
    })
    $obsEdgeText = $obsEdgeResp.result.content[0].text
    $obsEdge = (Parse-ToolJson $obsEdgeResp).data
    $edgeStateId = $obsEdge.state_id
    $cdpPwLeaked = $obsEdgeText.Contains("WebSecret99!")
    $cdpDomCount = @($obsEdge.elements | Where-Object { $_.source -eq "cdp_dom" }).Count

    $actCdpSet = Parse-ToolJson ($mcp.CallTool("act", @{
        session_id = $edgeSessionId
        state_id = $edgeStateId
        action_id = "acc6-cdp-set"
        target = @{ by = "css_selector"; selector = "#msg" }
        action = @{ type = "set_value"; text = "CDP Background OK" }
        label = "CDP Fill"
    }))
    $edgeStateId = if ($actCdpSet.new_state_id) { $actCdpSet.new_state_id } else { $edgeStateId }

    $actCdpInvoke = Parse-ToolJson ($mcp.CallTool("act", @{
        session_id = $edgeSessionId
        state_id = $edgeStateId
        action_id = "acc6-cdp-apply"
        target = @{ by = "css_selector"; selector = "#apply" }
        action = @{ type = "invoke" }
        verify = @{
            target = @{ by = "css_selector"; selector = "#result" }
            expect_text_contains = "WebApplied: CDP Background OK"
        }
        label = "CDP Apply"
    }))

    $fgAfterCdp = [AcuWin32]::GetForegroundWindow()
    $cAfterCdp = New-Object AcuWin32+POINT
    [void][AcuWin32]::GetCursorPos([ref]$cAfterCdp)
    [void]($mcp.CallTool("stop_session", @{ session_id = $edgeSessionId }))

    $item6Ok = ($ssEdge.capabilities.cdp_attached -and $cdpDomCount -ge 3 -and -not $cdpPwLeaked -and $actCdpSet.status -eq "verified" -and $actCdpSet.tier_used -eq "app_api_or_cdp" -and $actCdpInvoke.status -eq "verified" -and $actCdpInvoke.tier_used -eq "app_api_or_cdp" -and $fgAfterCdp -eq $notepadHwnd -and $cAfterCdp.X -eq $cBeforeCdp.X -and $cAfterCdp.Y -eq $cBeforeCdp.Y)
    Record-Result "06_hybrid_routing_live_edge_cdp" $item6Ok "cdp_attached=$($ssEdge.capabilities.cdp_attached) cdpDomEls=$cdpDomCount pwLeaked=$cdpPwLeaked set=($($actCdpSet.status)/$($actCdpSet.tier_used)) invoke=($($actCdpInvoke.status)/$($actCdpInvoke.tier_used)) fgPreserved=$($fgAfterCdp -eq $notepadHwnd)" @{
        cdp_port = $cdpPort
        cdp_dom_elements = $cdpDomCount
        tier_set = $actCdpSet.tier_used
        tier_invoke = $actCdpInvoke.tier_used
    }

    # Clean up temp Edge & HTTP server
    try { if ($httpListener) { $httpListener.Dispose(); $httpListener = $null } } catch {}
    Get-Process msedge -ErrorAction SilentlyContinue | Where-Object { $_.StartTime -ge $edgeProc.StartTime.AddSeconds(-2) } | Stop-Process -Force -ErrorAction SilentlyContinue

    # =========================================================================
    # ITEM 10: Emergency Stop (live WM_HOTKEY on real overlay host HWND)
    # =========================================================================
    # Start fresh session on B
    $ssEstop = Parse-ToolJson ($mcp.CallTool("start_session", @{
        hwnd = [uint64]$bWin.identity.hwnd
        pid = [uint32]$bWin.identity.pid
        process_creation_time_100ns = [uint64]$bWin.identity.process_creation_time_100ns
        show_cursor = $true
    }))
    $estopSid = $ssEstop.session_id
    $obsEstop = (Parse-ToolJson ($mcp.CallTool("observe", @{
        session_id = $estopSid
        scope = "controls"
        include_screenshot = $false
    }))).data
    $estopState = $obsEstop.state_id
    $estopApply = $obsEstop.elements | Where-Object { $_.role -eq "button" -and $_.name -match "Apply" } | Select-Object -First 1

    # Find real AcuOverlayHostMessageWindowClass owned by computer-use.exe and post WM_HOTKEY(0xAC01)
    $hostHwnds = [AcuWin32]::FindWindowsByPidAndClass([uint32]$mcp.Proc.Id, "AcuOverlayHostMessageWindowClass")
    if ($hostHwnds.Count -eq 0) { throw "AcuOverlayHostMessageWindowClass not found" }
    [void][AcuWin32]::PostMessageW($hostHwnds[0], [AcuWin32]::WM_HOTKEY, (New-Object IntPtr(0xAC01)), [IntPtr]::Zero)
    Start-Sleep -Milliseconds 300

    # Subsequent act MUST be rejected with emergency_stopped!
    $actAfterEstop = Parse-ToolJson ($mcp.CallTool("act", @{
        session_id = $estopSid
        state_id = $estopState
        action_id = "acc10-after-estop"
        target = @{ by = "element_id"; element_id = $estopApply.element_id }
        action = @{ type = "invoke" }
        label = "Should Reject"
    }))
    $stopAfterEstop = Parse-ToolJson ($mcp.CallTool("stop_session", @{ session_id = $estopSid }))
    # Verify overlays hidden after stop
    $anyOverlayVis = $false
    foreach ($oh in ([AcuWin32]::FindWindowsByPidAndClass([uint32]$mcp.Proc.Id, "AcuOverlayMonitorWindowClass"))) {
        if ([AcuWin32]::IsWindowVisible($oh)) { $anyOverlayVis = $true }
    }
    $item10Ok = ($emergencyHotkey -eq "Ctrl+Alt+Shift+Esc" -and [string]::IsNullOrEmpty($emergencyConflict) -and $actAfterEstop.status -eq "blocked" -and $actAfterEstop.error_code -eq "emergency_stopped" -and $stopAfterEstop.stopped -and -not $anyOverlayVis)
    Record-Result "10_emergency_stop" $item10Ok "hotkey='$emergencyHotkey' conflict='$emergencyConflict' actAfterEstop=($($actAfterEstop.status)/$($actAfterEstop.error_code)) overlaysHidden=$(-not $anyOverlayVis)" @{
        hotkey = $emergencyHotkey
        conflict = $emergencyConflict
        post_estop_status = $actAfterEstop.status
        post_estop_error = $actAfterEstop.error_code
    }

    # Close first MCP server cleanly (since emergency stop is latched on it)
    $mcp.Close()
    $mcp = $null

    # =========================================================================
    # ITEM 11: 20-Run Consecutive Stability Test (REAL Notepad A + Test-App B)
    # =========================================================================
    if (-not $SkipStability) {
        # Restart fresh Test-App B so Activations/Submit counters start at 0 cleanly
        try { if (-not $testAppProc.HasExited) { $testAppProc.Kill(); $testAppProc.WaitForExit(2000) } } catch {}
        $testAppProc = Start-Process -FilePath $testAppExe -ArgumentList "--no-activate --x 960 --y 120" -PassThru
        $spawnedProcs.Add($testAppProc)
        $testAppHwnd = [IntPtr]::Zero
        for ($i = 0; $i -lt 40; $i++) {
            Start-Sleep -Milliseconds 100
            $testAppHwnd = [AcuWin32]::FindMainWindowByClass("AcuTestAppMain", [uint32]$testAppProc.Id)
            if ($testAppHwnd -ne [IntPtr]::Zero) { break }
        }
        [void][AcuWin32]::ForceForeground($notepadHwnd)
        [void][AcuWin32]::SetCursorPos(320, 420)
        Start-Sleep -Milliseconds 100
        $baseCursor = New-Object AcuWin32+POINT
        [void][AcuWin32]::GetCursorPos([ref]$baseCursor)

        $mcp2 = [McpClient]::new($serverExe)
        [void]$mcp2.Request("initialize", @{
            protocolVersion = "2025-11-25"
            capabilities = @{}
            clientInfo = @{ name = "acu-stability-runner"; version = "1.0.0" }
        })
        $mcp2.Notify("notifications/initialized")

        $lw2 = Parse-ToolJson ($mcp2.CallTool("list_windows", @{ filter_process = "acu-test-app" }))
        $bWin2 = $lw2.data.windows | Where-Object { $_.identity.pid -eq $testAppProc.Id } | Select-Object -First 1

        $passCount = 0
        $fgChanges = 0
        $cursorInterf = 0
        $latencies = New-Object System.Collections.Generic.List[long]
        $failures = New-Object System.Collections.Generic.List[string]

        $ss2 = Parse-ToolJson ($mcp2.CallTool("start_session", @{
            hwnd = [uint64]$bWin2.identity.hwnd
            pid = [uint32]$bWin2.identity.pid
            process_creation_time_100ns = [uint64]$bWin2.identity.process_creation_time_100ns
            show_cursor = $true
        }))
        $sid2 = $ss2.session_id

        for ($r = 1; $r -le $StabilityRuns; $r++) {
            $sw = [System.Diagnostics.Stopwatch]::StartNew()
            $obsR = (Parse-ToolJson ($mcp2.CallTool("observe", @{
                session_id = $sid2
                scope = "controls"
                include_screenshot = $false
            }))).data
            $stR = $obsR.state_id
            $inR = $obsR.elements | Where-Object { $_.role -eq "edit" -and -not $_.is_password } | Select-Object -First 1
            $apR = $obsR.elements | Where-Object { $_.role -eq "button" -and $_.name -match "Apply" } | Select-Object -First 1

            $msgText = "Stability Run #$r"
            $a1 = Parse-ToolJson ($mcp2.CallTool("act", @{
                session_id = $sid2
                state_id = $stR
                action_id = "stab-$r-set"
                target = @{ by = "element_id"; element_id = $inR.element_id }
                action = @{ type = "set_value"; text = $msgText }
                label = "Run $r Set"
            }))
            $stR = if ($a1.new_state_id) { $a1.new_state_id } else { $stR }
            $a2 = Parse-ToolJson ($mcp2.CallTool("act", @{
                session_id = $sid2
                state_id = $stR
                action_id = "stab-$r-apply"
                target = @{ by = "element_id"; element_id = $apR.element_id }
                action = @{ type = "invoke" }
                verify = @{ expect_text_contains = "Applied #${r}: $msgText" }
                label = "Run $r Apply"
            }))
            $sw.Stop()
            $latencies.Add($sw.ElapsedMilliseconds)

            $fgNow = [AcuWin32]::GetForegroundWindow()
            $curNow = New-Object AcuWin32+POINT
            [void][AcuWin32]::GetCursorPos([ref]$curNow)
            if ($fgNow -ne $notepadHwnd) { $fgChanges++ }
            if ($curNow.X -ne $baseCursor.X -or $curNow.Y -ne $baseCursor.Y) { $cursorInterf++ }

            $resLbl = [AcuWin32]::GetDlgItemText($testAppHwnd, 103)
            $statLbl = [AcuWin32]::GetDlgItemText($testAppHwnd, 109)
            $runOk = ($a1.status -eq "verified" -and $a2.status -eq "verified" -and $a1.isolation_preserved -and $a2.isolation_preserved -and $resLbl -eq "Applied #${r}: $msgText" -and $statLbl.Contains("Activations: 0") -and $fgNow -eq $notepadHwnd -and $curNow.X -eq $baseCursor.X -and $curNow.Y -eq $baseCursor.Y)
            if ($runOk) {
                $passCount++
            } else {
                $failures.Add("Run ${r}: a1=$($a1.status) a2=$($a2.status) res='$resLbl' stat='$statLbl' fg=$($fgNow -eq $notepadHwnd)")
            }
        }

        [void]($mcp2.CallTool("stop_session", @{ session_id = $sid2 }))
        $finalStat = [AcuWin32]::GetDlgItemText($testAppHwnd, 109)
        $sortedLat = $latencies | Sort-Object
        $avgMs = [Math]::Round(($latencies | Measure-Object -Average).Average, 1)
        $minMs = $sortedLat[0]
        $maxMs = $sortedLat[$sortedLat.Count - 1]
        $p95Idx = [Math]::Min($sortedLat.Count - 1, [int][Math]::Ceiling($sortedLat.Count * 0.95) - 1)
        $p95Ms = $sortedLat[$p95Idx]

        $item11Ok = ($passCount -eq $StabilityRuns -and $fgChanges -eq 0 -and $cursorInterf -eq 0 -and $finalStat.Contains("Activations: 0"))
        Record-Result "11_stability_20_runs" $item11Ok "$passCount/$StabilityRuns passed | fgChanges=$fgChanges | cursorInterference=$cursorInterf | finalStatus='$finalStat' | latency_ms(min=$minMs, avg=$avgMs, p95=$p95Ms, max=$maxMs)" @{
            pass_count = $passCount
            total_runs = $StabilityRuns
            fg_changes = $fgChanges
            cursor_interference = $cursorInterf
            final_status = $finalStat
            min_ms = $minMs
            avg_ms = $avgMs
            p95_ms = $p95Ms
            max_ms = $maxMs
            failures = @($failures)
        }
    }

    $summaryPath = Join-Path $ArtifactDir "acceptance_results.json"
    ($results | ConvertTo-Json -Depth 10) | Set-Content -Path $summaryPath -Encoding UTF8
    Write-Output "=== SUMMARY SAVED: $summaryPath ==="
    $allPassed = ($results.Values | Where-Object { -not $_.passed }).Count -eq 0
    Write-Output "OVERALL_PASS=$allPassed"
    if (-not $allPassed) { exit 2 }
} catch {
    Write-Output "=== UNHANDLED EXCEPTION ==="
    Write-Output $_.Exception.ToString()
    Write-Output $_.ScriptStackTrace
    if ($mcp) { Write-Output "=== MCP STDERR ==="; Write-Output $mcp.GetStderr() }
    exit 1
} finally {
    if ($httpListener) { try { $httpListener.Dispose() } catch {} }
    if ($mcp) { $mcp.Close() }
    if ($mcp2) { $mcp2.Close() }
    foreach ($p in $spawnedProcs) {
        try { if ($p -and -not $p.HasExited) { $p.Kill() } } catch {}
    }
    # Ensure no stray notepad/acu-test-app/computer-use left from this test
    Get-Process acu-test-app, computer-use -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Get-Process notepad -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    foreach ($d in $tempDirs) {
        try { if (Test-Path $d) { Remove-Item -Recurse -Force $d -ErrorAction SilentlyContinue } } catch {}
    }
}
