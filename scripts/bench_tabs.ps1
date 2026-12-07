<#
.SYNOPSIS
    Measures average tab-switch latency (click/switch -> rendered frame pixel change)
    for both Windows Task Manager and rustmgr under identical PrintWindow sampling.
#>
$ErrorActionPreference = "Stop"
$outPath = "C:\Users\zakur\.gemini\antigravity\scratch\rustmgr\scripts\bench_tabs_result.txt"
"=== Tab-Switch Benchmark $(Get-Date) ===" | Set-Content $outPath -Encoding UTF8

Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes

Add-Type @"
using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;

public class TabBench2 {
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
            uint wpid; GetWindowThreadProcessId(hwnd, out wpid);
            if (wpid == pid && IsWindowVisible(hwnd)) {
                RECT r; if (GetWindowRect(hwnd, out r) && (r.Right - r.Left) >= minW && (r.Bottom - r.Top) >= 300) { found = hwnd; return false; }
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

    public static void PhysicalClickBottomLeft(IntPtr hwnd) {
        SetForegroundWindow(hwnd);
        System.Threading.Thread.Sleep(150);
        RECT r; GetWindowRect(hwnd, out r);
        SetCursorPos(r.Left + 55, r.Bottom - 26);
        System.Threading.Thread.Sleep(40);
        mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero);
        System.Threading.Thread.Sleep(40);
        mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero);
    }

    public static ulong SampleSignature(IntPtr hwnd) {
        RECT r;
        if (!GetWindowRect(hwnd, out r)) return 0;
        int w = r.Right - r.Left, h = r.Bottom - r.Top;
        using (var bmp = new Bitmap(w, h, PixelFormat.Format32bppArgb)) {
            using (var g = Graphics.FromImage(bmp)) {
                IntPtr hdc = g.GetHdc();
                PrintWindow(hwnd, hdc, 2);
                g.ReleaseHdc(hdc);
            }
            ulong sig = 14695981039346656037UL;
            for (int y = 110; y < Math.Min(h - 50, 520); y += 20) {
                for (int x = 280; x < Math.Min(w - 50, 880); x += 25) {
                    var c = bmp.GetPixel(x, y);
                    sig ^= (ulong)((c.R << 16) | (c.G << 8) | c.B);
                    sig *= 1099511628211UL;
                }
            }
            return sig;
        }
    }

    public static double MeasureRustClickSwitchMs(IntPtr hwnd, int x, int y) {
        ulong baseSig = SampleSignature(hwnd);
        var sw = Stopwatch.StartNew();
        IntPtr lp = (IntPtr)((y << 16) | (x & 0xFFFF));
        PostMessage(hwnd, 0x0200, IntPtr.Zero, lp);
        PostMessage(hwnd, 0x0201, (IntPtr)1, lp);
        PostMessage(hwnd, 0x0202, IntPtr.Zero, lp);
        while (sw.ElapsedMilliseconds < 3000) {
            if (SampleSignature(hwnd) != baseSig) return sw.Elapsed.TotalMilliseconds;
            System.Threading.Thread.Sleep(2);
        }
        return -1;
    }

    public static double MeasureTaskmgrCtrlTabMs(IntPtr hwnd) {
        SetForegroundWindow(hwnd);
        System.Threading.Thread.Sleep(50);
        ulong baseSig = SampleSignature(hwnd);
        var sw = Stopwatch.StartNew();
        System.Windows.Forms.SendKeys.SendWait("^{TAB}");
        while (sw.ElapsedMilliseconds < 4000) {
            if (SampleSignature(hwnd) != baseSig) return sw.Elapsed.TotalMilliseconds;
            System.Threading.Thread.Sleep(2);
        }
        return -1;
    }
}
"@ -ReferencedAssemblies System.Drawing, System.Windows.Forms

$repo = "C:\Users\zakur\.gemini\antigravity\scratch\rustmgr"
$rustExe = "$repo\target\release\rustmgr.exe"
$prefsPath = "$env:LOCALAPPDATA\rustmgr\preferences.json"
$prefsBak = "$env:TEMP\rustmgr_tabbench_prefs_bak.json"
if (Test-Path $prefsPath) { Copy-Item $prefsPath $prefsBak -Force }

$pRust = $null
try {
    if (Test-Path $prefsPath) {
        $p = Get-Content $prefsPath -Raw | ConvertFrom-Json
        $p.language = "En"; $p.sidebar_collapsed = $false
        $p | ConvertTo-Json -Depth 5 | Set-Content $prefsPath -Encoding UTF8
    }

    # 1) Measure Taskmgr.exe (IFEO-aware launch)
    Get-Process Taskmgr -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 400
    $ifeo = Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe' -ErrorAction SilentlyContinue
    if ($ifeo -and $ifeo.Debugger) {
        Start-Process $rustExe -ArgumentList "--native-taskmgr" | Out-Null
    } else {
        Start-Process "C:\Windows\System32\taskmgr.exe" | Out-Null
    }
    $hTm = [IntPtr]::Zero
    for ($w = 0; $w -lt 40; $w++) {
        Start-Sleep -Milliseconds 150
        $hTm = [TabBench2]::FindAnyTaskmgrWindow(300)
        if ($hTm -ne [IntPtr]::Zero) { break }
    }
    [TabBench2]::ResizeWindow($hTm, 40, 40, 960, 680)
    Start-Sleep -Milliseconds 400
    $rootEl = [System.Windows.Automation.AutomationElement]::FromHandle($hTm)
    $tabCond = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::TabItem
    )
    $tmTabs = $rootEl.FindAll([System.Windows.Automation.TreeScope]::Descendants, $tabCond)
    if ($tmTabs.Count -lt 2) {
        [TabBench2]::PhysicalClickBottomLeft($hTm)
        Start-Sleep -Milliseconds 1200
        $hTm = [TabBench2]::FindAnyTaskmgrWindow(500)
        [TabBench2]::ResizeWindow($hTm, 40, 40, 960, 680)
        Start-Sleep -Milliseconds 400
    }

    $tmNames = @("Performance", "App history", "Startup", "Users", "Details", "Services", "Processes")
    $tmRes = @()
    foreach ($n in $tmNames) {
        $ms = [TabBench2]::MeasureTaskmgrCtrlTabMs($hTm)
        $tmRes += [PSCustomObject]@{ Tab = $n; Ms = [Math]::Round($ms, 1) }
        Start-Sleep -Milliseconds 350
    }

    # 2) Measure rustmgr.exe
    $pRust = Start-Process $rustExe -ArgumentList "--allow-multiple" -PassThru
    $hRust = [IntPtr]::Zero
    for ($w = 0; $w -lt 40; $w++) {
        Start-Sleep -Milliseconds 150
        $hRust = [TabBench2]::FindMainWindow([uint32]$pRust.Id, 500)
        if ($hRust -ne [IntPtr]::Zero) { break }
    }
    [TabBench2]::ResizeWindow($hRust, 120, 80, 1080, 720)
    Start-Sleep -Seconds 3

    $rustTabs = @(
        @{ Name="Performance"; idx=1 },
        @{ Name="App history"; idx=2 },
        @{ Name="Startup";     idx=3 },
        @{ Name="Users";       idx=4 },
        @{ Name="Details";     idx=5 },
        @{ Name="Services";    idx=6 },
        @{ Name="Processes";   idx=0 }
    )
    $rustRes = @()
    foreach ($t in $rustTabs) {
        $ms = [TabBench2]::MeasureRustClickSwitchMs($hRust, 90, 72 + ($t.idx * 32))
        $rustRes += [PSCustomObject]@{ Tab = $t.Name; Ms = [Math]::Round($ms, 1) }
        Start-Sleep -Milliseconds 350
    }

    $tmAvg = [Math]::Round((($tmRes | Where-Object { $_.Ms -gt 0 } | Measure-Object -Property Ms -Average).Average), 1)
    $rustAvg = [Math]::Round((($rustRes | Where-Object { $_.Ms -gt 0 } | Measure-Object -Property Ms -Average).Average), 1)
    $ratio = if ($rustAvg -gt 0) { [Math]::Round($tmAvg / $rustAvg, 2) } else { 0 }

    Add-Content $outPath "`nTaskmgr.exe (ms):" -Encoding UTF8
    ($tmRes | Format-Table -AutoSize | Out-String) | Add-Content $outPath -Encoding UTF8
    Add-Content $outPath "Taskmgr average: $tmAvg ms`n" -Encoding UTF8

    Add-Content $outPath "rustmgr.exe (ms):" -Encoding UTF8
    ($rustRes | Format-Table -AutoSize | Out-String) | Add-Content $outPath -Encoding UTF8
    Add-Content $outPath "rustmgr average: $rustAvg ms`n" -Encoding UTF8
    Add-Content $outPath "Speedup (Taskmgr / rustmgr): ${ratio}x" -Encoding UTF8
}
catch {
    Add-Content $outPath "ERROR: $($_.Exception.ToString())" -Encoding UTF8
}
finally {
    if ($pRust -and -not $pRust.HasExited) { Stop-Process -Id $pRust.Id -Force -ErrorAction SilentlyContinue }
    Get-Process Taskmgr -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    if (Test-Path $prefsBak) { Copy-Item $prefsBak $prefsPath -Force; Remove-Item $prefsBak -Force }
}
