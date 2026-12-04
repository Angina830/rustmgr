<#
.SYNOPSIS
    Records a clean side-by-side animated GIF comparing tab switching in
    Windows Task Manager (left) and rustmgr (right) with zero desktop background.
    Must run elevated (UAC) so PrintWindow + UIAutomation work on Taskmgr.exe.
#>
param(
    [string]$OutGif = "C:\Users\zakur\.gemini\antigravity\scratch\rustmgr\docs\screenshots\comparison.gif"
)

$ErrorActionPreference = "Stop"
$logPath = "C:\Users\zakur\.gemini\antigravity\scratch\rustmgr\scripts\record_split.log"
"=== Start $(Get-Date) ===" | Set-Content $logPath -Encoding UTF8

function Log([string]$msg) {
    $line = "$(Get-Date -Format 'HH:mm:ss.fff') $msg"
    Add-Content $logPath $line -Encoding UTF8
    Write-Host $line
}

Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes

Add-Type @"
using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;

public class SplitCap3 {
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr hdcBlt, uint nFlags);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, int dx, int dy, int dwData, UIntPtr dwExtraInfo);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }

    public static IntPtr FindMainWindow(uint pid, int minW) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hwnd, lParam) => {
            uint wpid;
            GetWindowThreadProcessId(hwnd, out wpid);
            if (wpid == pid && IsWindowVisible(hwnd)) {
                RECT r;
                if (GetWindowRect(hwnd, out r) && (r.Right - r.Left) >= minW && (r.Bottom - r.Top) >= 300) {
                    found = hwnd;
                    return false;
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static IntPtr FindAnyTaskmgrWindow(int minW) {
        IntPtr found = IntPtr.Zero;
        foreach (var p in Process.GetProcessesByName("Taskmgr")) {
            found = FindMainWindow((uint)p.Id, minW);
            if (found != IntPtr.Zero) return found;
        }
        return IntPtr.Zero;
    }

    public static void ResizeWindow(IntPtr hwnd, int x, int y, int w, int h) {
        ShowWindow(hwnd, 9);
        SetWindowPos(hwnd, IntPtr.Zero, x, y, w, h, 0x0004);
    }

    public static void PhysicalClickClientBottomLeft(IntPtr hwnd) {
        SetForegroundWindow(hwnd);
        System.Threading.Thread.Sleep(150);
        RECT r;
        if (!GetWindowRect(hwnd, out r)) return;
        int sx = r.Left + 55;
        int sy = r.Bottom - 26;
        SetCursorPos(sx, sy);
        System.Threading.Thread.Sleep(50);
        mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero); // LEFTDOWN
        System.Threading.Thread.Sleep(40);
        mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero); // LEFTUP
    }

    public static void PhysicalWheelCenter(IntPtr hwnd, int notches) {
        SetForegroundWindow(hwnd);
        System.Threading.Thread.Sleep(100);
        RECT r;
        if (!GetWindowRect(hwnd, out r)) return;
        int sx = (r.Left + r.Right) / 2;
        int sy = (r.Top + r.Bottom) / 2;
        SetCursorPos(sx, sy);
        System.Threading.Thread.Sleep(40);
        for (int i = 0; i < notches; i++) {
            mouse_event(0x0800, 0, 0, -120, UIntPtr.Zero); // WHEEL
            System.Threading.Thread.Sleep(35);
        }
    }

    public static void ClickAt(IntPtr hwnd, int x, int y) {
        IntPtr lp = (IntPtr)((y << 16) | (x & 0xFFFF));
        PostMessage(hwnd, 0x0200, IntPtr.Zero, lp);
        System.Threading.Thread.Sleep(20);
        PostMessage(hwnd, 0x0201, (IntPtr)1, lp);
        System.Threading.Thread.Sleep(20);
        PostMessage(hwnd, 0x0202, IntPtr.Zero, lp);
    }

    public static void ScrollWheel(IntPtr hwnd, int x, int y, int notches) {
        IntPtr moveLp = (IntPtr)((y << 16) | (x & 0xFFFF));
        PostMessage(hwnd, 0x0200, IntPtr.Zero, moveLp);
        System.Threading.Thread.Sleep(30);
        RECT r;
        GetWindowRect(hwnd, out r);
        IntPtr wheelLp = (IntPtr)(((r.Top + y) << 16) | ((r.Left + x) & 0xFFFF));
        for (int i = 0; i < notches; i++) {
            IntPtr wp = (IntPtr)((-120 & 0xFFFF) << 16);
            PostMessage(hwnd, 0x020A, wp, wheelLp);
            System.Threading.Thread.Sleep(35);
        }
    }

    public static Bitmap CaptureWindow(IntPtr hwnd) {
        RECT r;
        if (!GetWindowRect(hwnd, out r)) return null;
        int w = r.Right - r.Left;
        int h = r.Bottom - r.Top;
        if (w <= 0 || h <= 0) return null;
        var bmp = new Bitmap(w, h, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(bmp)) {
            IntPtr hdc = g.GetHdc();
            bool ok = PrintWindow(hwnd, hdc, 2);
            g.ReleaseHdc(hdc);
            if (!ok) {
                bmp.Dispose();
                return null;
            }
        }
        return bmp;
    }
}
"@ -ReferencedAssemblies System.Drawing

$repo = "C:\Users\zakur\.gemini\antigravity\scratch\rustmgr"
$rustExe = "$repo\target\release\rustmgr.exe"
$workDir = Join-Path $env:TEMP "rustmgr_split_frames"
if (Test-Path $workDir) { Remove-Item $workDir -Recurse -Force }
New-Item -ItemType Directory -Force $workDir | Out-Null

$prefsPath = "$env:LOCALAPPDATA\rustmgr\preferences.json"
$prefsBackup = "$env:TEMP\rustmgr_gif_prefs_bak.json"
if (Test-Path $prefsPath) { Copy-Item $prefsPath $prefsBackup -Force }

$pRust = $null
try {
    if (Test-Path $prefsPath) {
        $p = Get-Content $prefsPath -Raw | ConvertFrom-Json
        $p.language = "En"
        $p.sidebar_collapsed = $false
        $p | ConvertTo-Json -Depth 5 | Set-Content $prefsPath -Encoding UTF8
    }

    Log "Restarting Taskmgr..."
    Get-Process Taskmgr -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
    Start-Process "C:\Windows\System32\taskmgr.exe"

    $hTm = [IntPtr]::Zero
    for ($w = 0; $w -lt 40; $w++) {
        Start-Sleep -Milliseconds 150
        $hTm = [SplitCap3]::FindAnyTaskmgrWindow(300)
        if ($hTm -ne [IntPtr]::Zero) { break }
    }
    if ($hTm -eq [IntPtr]::Zero) { throw "Taskmgr window not found after 6s" }
    Log "Found Taskmgr HWND=$hTm"

    [SplitCap3]::ResizeWindow($hTm, 40, 40, 960, 680)
    Start-Sleep -Milliseconds 400

    $rootEl = [System.Windows.Automation.AutomationElement]::FromHandle($hTm)
    $tabCond = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::TabItem
    )
    $tmTabs = $rootEl.FindAll([System.Windows.Automation.TreeScope]::Descendants, $tabCond)
    Log "Initial Taskmgr tabs count=$($tmTabs.Count)"

    if ($tmTabs.Count -lt 2) {
        Log "Clicking More details via physical mouse at bottom-left..."
        [SplitCap3]::PhysicalClickClientBottomLeft($hTm)
        Start-Sleep -Milliseconds 1200
        $hTm = [SplitCap3]::FindAnyTaskmgrWindow(500)
        $rootEl = [System.Windows.Automation.AutomationElement]::FromHandle($hTm)
        $tmTabs = $rootEl.FindAll([System.Windows.Automation.TreeScope]::Descendants, $tabCond)
        Log "Expanded Taskmgr tabs count=$($tmTabs.Count) HWND=$hTm"
        [SplitCap3]::ResizeWindow($hTm, 40, 40, 960, 680)
        Start-Sleep -Milliseconds 400
    }

    Log "Launching rustmgr..."
    $pRust = Start-Process $rustExe -ArgumentList "--allow-multiple" -PassThru
    $hRust = [IntPtr]::Zero
    for ($w = 0; $w -lt 40; $w++) {
        Start-Sleep -Milliseconds 150
        $hRust = [SplitCap3]::FindMainWindow([uint32]$pRust.Id, 500)
        if ($hRust -ne [IntPtr]::Zero) { break }
    }
    if ($hRust -eq [IntPtr]::Zero) { throw "rustmgr window not found" }
    Log "Found rustmgr HWND=$hRust"

    [SplitCap3]::ResizeWindow($hRust, 120, 80, 1080, 720)
    Start-Sleep -Seconds 4

    # Scroll both Processes lists past top rows
    [SplitCap3]::ScrollWheel($hRust, 600, 350, 12)
    [SplitCap3]::PhysicalWheelCenter($hTm, 12)
    Start-Sleep -Milliseconds 500

    $cw = 1280; $ch = 480
    $bg = [System.Drawing.Color]::FromArgb(15, 17, 21)
    $border = [System.Drawing.Color]::FromArgb(45, 50, 62)
    $fHdr = New-Object System.Drawing.Font("Segoe UI", 11, [System.Drawing.FontStyle]::Bold)
    $fSub = New-Object System.Drawing.Font("Segoe UI", 9.5)
    $bTm = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(165, 173, 188))
    $bRm = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(88, 166, 255))
    $penDiv = New-Object System.Drawing.Pen $border, 1

    $tabIndices = @(0, 1, 2, 3, 4, 5, 6, 1)
    $tabNames   = @("Processes", "Performance", "App history", "Startup", "Users", "Details", "Services", "Performance")

    $frameIdx = 0
    for ($t = 0; $t -lt $tabIndices.Count; $t++) {
        $idx = $tabIndices[$t]
        $label = $tabNames[$t]
        Log "Switching to tab $label ($idx)..."

        if ($idx -lt $tmTabs.Count) {
            try { $tmTabs[$idx].GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select() } catch { Log "UIA select warn: $_" }
        } else {
            # Fallback: Ctrl+Tab on foreground Taskmgr when stepping sequentially
            [SplitCap3]::SetForegroundWindow($hTm) | Out-Null
            Start-Sleep -Milliseconds 50
            if ($t -gt 0) {
                [System.Windows.Forms.SendKeys]::SendWait("^{TAB}")
            }
        }

        $rustY = 72 + ($idx * 32)
        [SplitCap3]::ClickAt($hRust, 90, $rustY)

        $framesPerTab = if ($idx -eq 1) { 18 } else { 12 }
        for ($f = 0; $f -lt $framesPerTab; $f++) {
            $bmpTm = [SplitCap3]::CaptureWindow($hTm)
            $bmpRm = [SplitCap3]::CaptureWindow($hRust)
            if ($bmpTm -and $bmpRm) {
                $canvas = New-Object System.Drawing.Bitmap $cw, $ch
                $g = [System.Drawing.Graphics]::FromImage($canvas)
                $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
                $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::ClearTypeGridFit
                $g.Clear($bg)

                $g.DrawString("Windows Task Manager", $fHdr, $bTm, 20, 12)
                $g.DrawString("Tab: $label", $fSub, $bTm, 520, 14)
                $g.DrawString("rustmgr (GPUI)", $fHdr, $bRm, 660, 12)
                $g.DrawString("Tab: $label", $fSub, $bTm, 1160, 14)
                $g.DrawLine($penDiv, 640, 12, 640, $ch - 14)

                $g.DrawImage($bmpTm, 16, 44, 608, 420)
                $g.DrawImage($bmpRm, 656, 44, 608, 420)

                $framePath = Join-Path $workDir ("frame_{0:D4}.png" -f $frameIdx)
                $canvas.Save($framePath, [System.Drawing.Imaging.ImageFormat]::Png)
                $g.Dispose(); $canvas.Dispose()
                $frameIdx++
            }
            if ($bmpTm) { $bmpTm.Dispose() }
            if ($bmpRm) { $bmpRm.Dispose() }
            Start-Sleep -Milliseconds 65
        }
    }

    Log "Captured $frameIdx composite frames; encoding GIF..."
    if ($frameIdx -le 0) {
        throw "No frames captured."
    }
    $ffmpeg = "C:\Users\zakur\AppData\Local\Microsoft\WinGet\Packages\Gyan.FFmpeg_Microsoft.Winget.Source_8wekyb3d8bbwe\ffmpeg-8.0.1-full_build\bin\ffmpeg.exe"
    if (-not (Test-Path $ffmpeg)) {
        $ffmpeg = (Get-Command ffmpeg -ErrorAction Stop | Select-Object -First 1 -ExpandProperty Source)
    }
    $pal = Join-Path $workDir "palette.png"
    $p1 = Start-Process $ffmpeg -ArgumentList "-y","-framerate","12","-i","$workDir\frame_%04d.png","-vf","palettegen=stats_mode=diff",$pal -Wait -PassThru -WindowStyle Hidden
    if ($p1.ExitCode -ne 0) { throw "ffmpeg palettegen failed with code $($p1.ExitCode)" }
    $p2 = Start-Process $ffmpeg -ArgumentList "-y","-framerate","12","-i","$workDir\frame_%04d.png","-i",$pal,"-lavfi","paletteuse=dither=bayer:bayer_scale=3","-loop","0",$OutGif -Wait -PassThru -WindowStyle Hidden
    if ($p2.ExitCode -ne 0) { throw "ffmpeg paletteuse failed with code $($p2.ExitCode)" }
    Log "SUCCESS: $OutGif"
}
catch {
    Log "ERROR: $($_.Exception.ToString())"
    throw
}
finally {
    if ($pRust -and -not $pRust.HasExited) { Stop-Process -Id $pRust.Id -Force -ErrorAction SilentlyContinue }
    Get-Process Taskmgr -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    if (Test-Path $prefsBackup) { Copy-Item $prefsBackup $prefsPath -Force; Remove-Item $prefsBackup -Force }
    if (Test-Path $workDir) { Remove-Item $workDir -Recurse -Force -ErrorAction SilentlyContinue }
}
