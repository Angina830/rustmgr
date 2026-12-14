<#
.SYNOPSIS
    Reproducible end-to-end benchmark suite for rustmgr vs Windows Task Manager.
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts/bench.ps1
#>
param(
    [switch]$GenerateChart = $true
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$Exe = Join-Path $RepoRoot "target\release\rustmgr.exe"
if (-not (Test-Path $Exe)) {
    throw "Release binary not found at $Exe. Run 'cargo build --release' first."
}
$CargoToml = Get-Content (Join-Path $RepoRoot "Cargo.toml") -Raw
$AppVersion = if ($CargoToml -match '(?ms)\[workspace\.package\].*?^\s*version\s*=\s*"([^"]+)"') { "v$($Matches[1])" } else { "v1.0.0" }

function Start-NativeTaskmgrForBench($rustExe) {
    $ifeo = Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe' -ErrorAction SilentlyContinue
    if ($ifeo -and $ifeo.Debugger) {
        Start-Process $rustExe -ArgumentList "--native-taskmgr" | Out-Null
    } else {
        Start-Process "C:\Windows\System32\taskmgr.exe" | Out-Null
    }
}

Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;

public class RustMgrBenchWin {
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern IntPtr SendMessageTimeoutW(IntPtr hWnd, uint Msg, UIntPtr wParam, IntPtr lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    public class ColdTiming { public double VisibleMs; public double ReadyMs; }

    public static IntPtr FindMainWindow(uint pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hwnd, lParam) => {
            uint wpid;
            GetWindowThreadProcessId(hwnd, out wpid);
            if (wpid == pid && IsWindowVisible(hwnd)) {
                RECT r;
                if (GetWindowRect(hwnd, out r) && (r.Right - r.Left) > 300 && (r.Bottom - r.Top) > 200) {
                    found = hwnd;
                    return false;
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static ColdTiming MeasureWindowColdMs(string exe, string args) {
        var sw = Stopwatch.StartNew();
        var psi = new ProcessStartInfo(exe, args) { UseShellExecute = false };
        var p = Process.Start(psi);
        IntPtr hwnd = IntPtr.Zero;
        double visMs = -1;
        while (sw.ElapsedMilliseconds < 10000) {
            hwnd = FindMainWindow((uint)p.Id);
            if (hwnd != IntPtr.Zero) { visMs = sw.Elapsed.TotalMilliseconds; break; }
            System.Threading.Thread.Sleep(2);
        }
        double readyMs = visMs;
        if (hwnd != IntPtr.Zero) {
            UIntPtr res;
            if (SendMessageTimeoutW(hwnd, 0, UIntPtr.Zero, IntPtr.Zero, 0x0002, 5000, out res) != IntPtr.Zero) {
                readyMs = sw.Elapsed.TotalMilliseconds;
            }
        }
        try { p.Kill(); p.WaitForExit(1000); } catch {}
        return new ColdTiming { VisibleMs = visMs, ReadyMs = readyMs };
    }

    public static void ClickAt(IntPtr hwnd, int x, int y) {
        IntPtr lParam = (IntPtr)((y << 16) | (x & 0xFFFF));
        PostMessage(hwnd, 0x0201, (IntPtr)1, lParam);
        System.Threading.Thread.Sleep(25);
        PostMessage(hwnd, 0x0202, IntPtr.Zero, lParam);
    }
}
"@

function Get-Percentile($arr, [double]$pct) {
    $sorted = $arr | Sort-Object
    $idx = [int][Math]::Floor(($sorted.Count - 1) * $pct)
    return [double]$sorted[$idx]
}

function Measure-SteadyProcess($proc, [int]$sampleSeconds) {
    $proc.Refresh()
    $cpu0 = $proc.TotalProcessorTime.TotalMilliseconds
    $t0 = [DateTime]::UtcNow
    Start-Sleep -Seconds $sampleSeconds
    $proc.Refresh()
    $cpu1 = $proc.TotalProcessorTime.TotalMilliseconds
    $t1 = [DateTime]::UtcNow
    $dt = ($t1 - $t0).TotalMilliseconds
    $cores = [Environment]::ProcessorCount
    $cpuPct = [Math]::Round((($cpu1 - $cpu0) / ($dt * $cores)) * 100.0, 2)
    return [PSCustomObject]@{
        CpuPct  = $cpuPct
        WsMb    = [Math]::Round($proc.WorkingSet64 / 1MB, 1)
        PrivMb  = [Math]::Round($proc.PrivateMemorySize64 / 1MB, 1)
        Handles = $proc.HandleCount
    }
}

Write-Host "[1/5] Running sys-core microbenchmarks..."
Push-Location $RepoRoot
$coreJson = cargo run --release -p sys-core --example bench -- --json | Select-Object -Last 1
Pop-Location
$coreData = $coreJson | ConvertFrom-Json

Write-Host "[2/5] Measuring cold start (5 runs) and warm IPC activation (5 runs)..."
# Warm up once, then measure 5 runs via isolated copy if another rustmgr instance shares image pages.
$benchExe = $Exe
$existingForSection = Get-Process rustmgr -ErrorAction SilentlyContinue
$isoTmp = $null
if ($existingForSection) {
    $isoTmp = Join-Path $env:TEMP "rustmgr_cold_bench_tmp.exe"
    Copy-Item $Exe $isoTmp -Force
    $benchExe = $isoTmp
}
$null = [RustMgrBenchWin]::MeasureWindowColdMs($benchExe, "--allow-multiple")
$coldSamples = 1..5 | ForEach-Object { [RustMgrBenchWin]::MeasureWindowColdMs($benchExe, "--allow-multiple") }
if ($isoTmp -and (Test-Path $isoTmp)) { Remove-Item $isoTmp -Force -ErrorAction SilentlyContinue }
$coldVisRuns = @($coldSamples | ForEach-Object { $_.VisibleMs })
$coldReadyRuns = @($coldSamples | ForEach-Object { $_.ReadyMs })
$coldVisMed = [Math]::Round((Get-Percentile $coldVisRuns 0.5), 1)
$coldMed = [Math]::Round((Get-Percentile $coldReadyRuns 0.5), 1)
$coldP95 = [Math]::Round((Get-Percentile $coldReadyRuns 0.95), 1)

# Warm IPC: launch primary without --allow-multiple (only if no primary running)
$ipcMed = $null
$existing = Get-Process rustmgr -ErrorAction SilentlyContinue
if (-not $existing) {
    $primary = Start-Process $Exe -PassThru
    Start-Sleep -Seconds 2
    $ipcRuns = 1..5 | ForEach-Object {
        $sw = [Diagnostics.Stopwatch]::StartNew()
        $fwd = Start-Process $Exe -ArgumentList "--tab=performance" -Wait -PassThru
        $sw.Elapsed.TotalMilliseconds
    }
    $ipcMed = [Math]::Round((Get-Percentile $ipcRuns 0.5), 1)
    Stop-Process -Id $primary.Id -Force -ErrorAction SilentlyContinue
}

Write-Host "[3/5] Measuring steady-state CPU/RAM/Handles across views..."
$prefsPath = "$env:LOCALAPPDATA\rustmgr\preferences.json"
$prefsBackup = "$env:TEMP\rustmgr_bench_prefs_bak.json"
if (Test-Path $prefsPath) { Copy-Item $prefsPath $prefsBackup -Force }
$pJson = Get-Content $prefsPath -Raw | ConvertFrom-Json
$pJson.sidebar_collapsed = $false
$pJson.poll_interval_ms = 1000
if ($pJson.PSObject.Properties['eco_charts_1fps']) { $pJson.eco_charts_1fps = $false } else { $pJson | Add-Member -NotePropertyName eco_charts_1fps -NotePropertyValue $false }
$pJson | ConvertTo-Json -Depth 5 | Set-Content $prefsPath -Encoding UTF8

# Processes view
$pProc = Start-Process $Exe -ArgumentList "--allow-multiple" -PassThru
Start-Sleep -Seconds 6
$mProcesses = Measure-SteadyProcess $pProc 5
Stop-Process -Id $pProc.Id -Force -ErrorAction SilentlyContinue

# Performance CPU Overall + Logical Processors + GPU + Minimized
$pPerf = Start-Process $Exe -ArgumentList "--allow-multiple","--tab=performance" -PassThru
Start-Sleep -Seconds 6
$hPerf = [RustMgrBenchWin]::FindMainWindow([uint32]$pPerf.Id)
$mPerfCpu = Measure-SteadyProcess $pPerf 5

# Click Logical Processors toggle (top-right of Performance card ~ x=1165, y=100)
[RustMgrBenchWin]::ClickAt($hPerf, 1165, 100)
Start-Sleep -Seconds 1
$mPerfPerCore = Measure-SteadyProcess $pPerf 5

# Click GPU 0 in rail (x=280, y=545)
[RustMgrBenchWin]::ClickAt($hPerf, 280, 545)
Start-Sleep -Seconds 1
$mPerfGpu = Measure-SteadyProcess $pPerf 5

# Minimize (SW_MINIMIZE = 6)
[RustMgrBenchWin]::ShowWindow($hPerf, 6) | Out-Null
Start-Sleep -Seconds 1
$mMinimized = Measure-SteadyProcess $pPerf 5
Stop-Process -Id $pPerf.Id -Force -ErrorAction SilentlyContinue

# Performance CPU Overall in Eco 1 FPS chart mode
$pJson.eco_charts_1fps = $true
$pJson | ConvertTo-Json -Depth 5 | Set-Content $prefsPath -Encoding UTF8
$pPerfEco = Start-Process $Exe -ArgumentList "--allow-multiple","--tab=performance" -PassThru
Start-Sleep -Seconds 6
$mPerfEco = Measure-SteadyProcess $pPerfEco 5
Stop-Process -Id $pPerfEco.Id -Force -ErrorAction SilentlyContinue
$pJson.eco_charts_1fps = $false
$pJson | ConvertTo-Json -Depth 5 | Set-Content $prefsPath -Encoding UTF8

# Windows Taskmgr.exe steady-state baseline (IFEO-aware launch)
$mTaskmgr = $null
$tmStartedHere = $false
$tm = Get-Process Taskmgr -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $tm) {
    Start-NativeTaskmgrForBench $Exe
    $tmStartedHere = $true
    for ($w = 0; $w -lt 25; $w++) {
        Start-Sleep -Milliseconds 250
        $tm = Get-Process Taskmgr -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
        if ($tm) { break }
    }
    if ($tm) { Start-Sleep -Seconds 4 }
}
if ($tm) {
    $mTaskmgr = Measure-SteadyProcess $tm 5
    if ($tmStartedHere) { Stop-Process -Id $tm.Id -Force -ErrorAction SilentlyContinue }
}

Write-Host "[4/5] Running 20s fast-poll (250ms) memory & handle soak test..."
$pJson.poll_interval_ms = 250
$pJson | ConvertTo-Json -Depth 5 | Set-Content $prefsPath -Encoding UTF8
$pSoak = Start-Process $Exe -ArgumentList "--allow-multiple","--tab=performance" -PassThru
Start-Sleep -Seconds 5
$pSoak.Refresh()
$soakPriv0 = [Math]::Round($pSoak.PrivateMemorySize64 / 1MB, 2)
$soakHnd0 = $pSoak.HandleCount
Start-Sleep -Seconds 20
$pSoak.Refresh()
$soakPriv1 = [Math]::Round($pSoak.PrivateMemorySize64 / 1MB, 2)
$soakHnd1 = $pSoak.HandleCount
Stop-Process -Id $pSoak.Id -Force -ErrorAction SilentlyContinue

if (Test-Path $prefsBackup) { Copy-Item $prefsBackup $prefsPath -Force; Remove-Item $prefsBackup -Force }

$cpuName = (Get-CimInstance Win32_Processor | Select-Object -First 1 -ExpandProperty Name).Trim()
$ramGb = [Math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB)

$summary = [PSCustomObject]@{
    env = "$cpuName | ${ramGb} GB RAM | Windows $([Environment]::OSVersion.Version) | $($coreData.process_count) processes"
    startup = [PSCustomObject]@{ cold_visible_median_ms = $coldVisMed; cold_median_ms = $coldMed; cold_p95_ms = $coldP95; warm_ipc_ms = $ipcMed }
    views = [PSCustomObject]@{
        processes    = $mProcesses
        perf_cpu     = $mPerfCpu
        perf_cpu_eco = $mPerfEco
        perf_percore = $mPerfPerCore
        perf_gpu     = $mPerfGpu
        minimized    = $mMinimized
        taskmgr      = $mTaskmgr
    }
    soak_20s_250ms = [PSCustomObject]@{
        priv_start_mb = $soakPriv0
        priv_end_mb   = $soakPriv1
        priv_delta_mb = [Math]::Round($soakPriv1 - $soakPriv0, 2)
        handles_start = $soakHnd0
        handles_end   = $soakHnd1
        handles_delta = ($soakHnd1 - $soakHnd0)
    }
    sys_core = $coreData.results
}

$summary | ConvertTo-Json -Depth 6

if ($GenerateChart) {
    Write-Host "[5/5] Generating docs/screenshots/benchmark.png..."
    $outPath = Join-Path $RepoRoot "docs\screenshots\benchmark.png"
    $w = 1120; $h = 680
    $bmp = New-Object System.Drawing.Bitmap $w, $h
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::ClearTypeGridFit

    $bg = [System.Drawing.Color]::FromArgb(15, 17, 21)
    $card = [System.Drawing.Color]::FromArgb(24, 27, 33)
    $border = [System.Drawing.Color]::FromArgb(45, 50, 62)
    $textMain = [System.Drawing.Color]::FromArgb(236, 240, 246)
    $textMuted = [System.Drawing.Color]::FromArgb(142, 151, 168)
    $blue = [System.Drawing.Color]::FromArgb(88, 166, 255)
    $green = [System.Drawing.Color]::FromArgb(63, 185, 80)
    $purple = [System.Drawing.Color]::FromArgb(163, 113, 247)
    $gray = [System.Drawing.Color]::FromArgb(110, 118, 129)
    $trackBg = [System.Drawing.Color]::FromArgb(34, 38, 46)

    $g.Clear($bg)

    $fTitle = New-Object System.Drawing.Font("Segoe UI", 14, [System.Drawing.FontStyle]::Bold)
    $fSub = New-Object System.Drawing.Font("Segoe UI", 9.5)
    $fCardTitle = New-Object System.Drawing.Font("Segoe UI", 11, [System.Drawing.FontStyle]::Bold)
    $fItem = New-Object System.Drawing.Font("Segoe UI", 9)
    $fVal = New-Object System.Drawing.Font("Consolas", 9, [System.Drawing.FontStyle]::Bold)

    $bMain = New-Object System.Drawing.SolidBrush $textMain
    $bMuted = New-Object System.Drawing.SolidBrush $textMuted
    $bCard = New-Object System.Drawing.SolidBrush $card
    $bTrack = New-Object System.Drawing.SolidBrush $trackBg
    $penBorder = New-Object System.Drawing.Pen $border, 1

    $g.DrawString("rustmgr $AppVersion - Performance & Overhead Benchmark", $fTitle, $bMain, 24, 18)
    $g.DrawString($summary.env, $fSub, $bMuted, 24, 44)

    function Draw-Panel($x, $y, $pw, $ph, $title, $sub) {
        $g.FillRectangle($bCard, $x, $y, $pw, $ph)
        $g.DrawRectangle($penBorder, $x, $y, $pw, $ph)
        $g.DrawString($title, $fCardTitle, $bMain, $x + 18, $y + 14)
        $g.DrawString($sub, $fSub, $bMuted, $x + 18, $y + 36)
    }

    function Draw-Bars($x, $y, $pw, $rows, $maxVal, $unit) {
        $labelW = 195
        $valW = 75
        $barW = $pw - 36 - $labelW - $valW
        $rowY = $y
        foreach ($row in $rows) {
            $g.DrawString($row.Label, $fItem, $bMain, $x + 18, $rowY + 2)
            $g.FillRectangle($bTrack, $x + 18 + $labelW, $rowY + 4, $barW, 13)
            $fillW = [int]([Math]::Max(4, [Math]::Min($barW, ($row.Val / $maxVal) * $barW)))
            $g.FillRectangle((New-Object System.Drawing.SolidBrush $row.Color), $x + 18 + $labelW, $rowY + 4, $fillW, 13)
            $valStr = "{0}{1}" -f $row.Val, $unit
            $g.DrawString($valStr, $fVal, (New-Object System.Drawing.SolidBrush $row.Color), $x + 18 + $labelW + $barW + 10, $rowY + 2)
            $rowY += 32
        }
    }

    # Panel 1 (Top-Left): Idle CPU Usage across views
    Draw-Panel 24 76 526 278 "1. Steady-State CPU Usage (%)" "Lower is better (5s average after 6s warmup, 1.0s poll)"
    $cpuRows = @(
        @{ Label = "rustmgr - Minimized"; Val = $mMinimized.CpuPct; Color = $green },
        @{ Label = "rustmgr - Processes"; Val = $mProcesses.CpuPct; Color = $blue },
        @{ Label = "rustmgr - Perf (CPU)"; Val = $mPerfCpu.CpuPct; Color = $blue },
        @{ Label = "rustmgr - Perf (GPU 0)"; Val = $mPerfGpu.CpuPct; Color = $blue },
        @{ Label = "rustmgr - Perf (12 Cores)"; Val = $mPerfPerCore.CpuPct; Color = $purple }
    )
    if ($mTaskmgr) {
        $cpuRows += @{ Label = "Windows Taskmgr.exe"; Val = $mTaskmgr.CpuPct; Color = $gray }
    }
    $cpuMax = [Math]::Max(1.0, (($cpuRows | ForEach-Object { $_.Val } | Measure-Object -Maximum).Maximum * 1.2))
    Draw-Bars 24 142 526 $cpuRows $cpuMax "%"

    # Panel 2 (Top-Right): Memory Footprint & Handles
    Draw-Panel 570 76 526 278 "2. Memory Footprint (Working Set MB)" "Lower is better (steady-state with 400+ live processes)"
    $memRows = @(
        @{ Label = "rustmgr - Processes (WS)"; Val = $mProcesses.WsMb; Color = $blue },
        @{ Label = "rustmgr - Processes (Priv)"; Val = $mProcesses.PrivMb; Color = $purple },
        @{ Label = "rustmgr - Perf (WS)"; Val = $mPerfCpu.WsMb; Color = $blue },
        @{ Label = "rustmgr - Minimized (WS)"; Val = $mMinimized.WsMb; Color = $green }
    )
    if ($mTaskmgr) {
        $memRows += @{ Label = "Taskmgr.exe (WS)"; Val = $mTaskmgr.WsMb; Color = $gray }
        $memRows += @{ Label = "Taskmgr.exe (Priv)"; Val = $mTaskmgr.PrivMb; Color = $gray }
    }
    $memMax = [Math]::Max(100.0, (($memRows | ForEach-Object { $_.Val } | Measure-Object -Maximum).Maximum * 1.15))
    Draw-Bars 570 142 526 $memRows $memMax " MB"

    # Panel 3 (Bottom-Left): sys-core Backend Latency (p50 vs p95)
    Draw-Panel 24 374 526 282 "3. Backend Telemetry Latency (sys-core)" "Median (p50) over 30-500 iterations on $($coreData.process_count) live processes"
    $pick = @("live_full_tick", "process_collect_ntapi", "telemetry_cpu", "telemetry_memory", "telemetry_gpu", "telemetry_network")
    $coreRows = @()
    foreach ($name in $pick) {
        $r = $coreData.results | Where-Object { $_.name -eq $name } | Select-Object -First 1
        if ($r) {
            $ms = [Math]::Round($r.p50_us / 1000.0, 2)
            $col = if ($name -eq "live_full_tick") { $purple } else { $blue }
            $coreRows += @{ Label = $name; Val = $ms; Color = $col }
        }
    }
    $coreMax = [Math]::Max(12.0, (($coreRows | ForEach-Object { $_.Val } | Measure-Object -Maximum).Maximum * 1.15))
    Draw-Bars 24 440 526 $coreRows $coreMax " ms"

    # Panel 4 (Bottom-Right): Sub-millisecond UI Projections, Startup & Soak
    Draw-Panel 570 374 526 282 "4. Startup, UI Projections & 20s Soak" "Cold start, warm IPC, view projection speed, leak check"
    $subRows = @(
        @{ Label = "Cold start to window (p50)"; Val = "$coldMed ms"; Col = $blue },
        @{ Label = "Cold start to window (p95)"; Val = "$coldP95 ms"; Col = $blue },
        @{ Label = "Warm IPC activate (p50)"; Val = $(if ($ipcMed) { "$ipcMed ms" } else { "N/A" }); Col = $green }
    )
    $flat = ($coreData.results | Where-Object { $_.name -eq "view_project_flat" } | Select-Object -First 1)
    $grp = ($coreData.results | Where-Object { $_.name -eq "view_project_grouped" } | Select-Object -First 1)
    $fuzz = ($coreData.results | Where-Object { $_.name -eq "fuzzy_search_svchost" } | Select-Object -First 1)
    if ($flat) { $subRows += @{ Label = "Flat view ($($coreData.process_count) procs, p50)"; Val = "$([Math]::Round($flat.p50_us,1)) us"; Col = $purple } }
    if ($grp)  { $subRows += @{ Label = "Grouped view ($($coreData.process_count) procs, p50)"; Val = "$([Math]::Round($grp.p50_us,1)) us"; Col = $purple } }
    if ($fuzz) { $subRows += @{ Label = "Fuzzy search (p50)"; Val = "$([Math]::Round($fuzz.p50_us,1)) us"; Col = $purple } }
    $deltaSign = if ($summary.soak_20s_250ms.priv_delta_mb -ge 0) { "+" } else { "" }
    $hDeltaSign = if ($summary.soak_20s_250ms.handles_delta -ge 0) { "+" } else { "" }
    $subRows += @{ Label = "20s soak @250ms (RAM / Handles)"; Val = "${deltaSign}$($summary.soak_20s_250ms.priv_delta_mb) MB / ${hDeltaSign}$($summary.soak_20s_250ms.handles_delta)"; Col = $green }

    $ry = 438
    foreach ($sr in $subRows) {
        $g.DrawString($sr.Label, $fItem, $bMuted, 588, $ry)
        $g.DrawString($sr.Val, $fVal, (New-Object System.Drawing.SolidBrush $sr.Col), 890, $ry)
        $ry += 30
    }

    $bmp.Save($outPath, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
    Write-Host "Saved $outPath"
}
