<#
.SYNOPSIS
    Reproducible end-to-end benchmark suite for rustmgr vs Windows Task Manager.
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts/bench.ps1
#>
param(
    [switch]$GenerateChart = $true,
    [switch]$ChartOnly,
    [string]$JsonPath = (Join-Path $env:TEMP 'rustmgr_bench_latest.json'),
    # Previous release baseline (v1.0.0). Auto-downloaded via gh if missing; skipped gracefully if unavailable.
    [string]$PrevExe = (Join-Path $env:TEMP 'rustmgr_v100\x\rustmgr.exe'),
    [string]$PrevLabel = 'v1.0.0',
    [string]$PrevTag = 'v1.0.0'
)

$ErrorActionPreference = "Stop"
[System.Threading.Thread]::CurrentThread.CurrentCulture = [System.Globalization.CultureInfo]::InvariantCulture
[System.Threading.Thread]::CurrentThread.CurrentUICulture = [System.Globalization.CultureInfo]::InvariantCulture
$RepoRoot = Split-Path -Parent $PSScriptRoot

function Invoke-BenchChart([string]$InputJson, [string]$Root) {
    $outPath = Join-Path $Root "docs\screenshots\benchmark.png"
    $renderScript = Join-Path $Root "scripts\render_bench_chart.py"
    if (-not (Test-Path $renderScript)) {
        throw "Chart renderer not found at $renderScript"
    }
    $pyCmd = Get-Command python -ErrorAction SilentlyContinue
    if (-not $pyCmd) {
        throw "Python was not found in PATH. Install Python 3 with Playwright to render $outPath."
    }
    Write-Host "[5/5] Generating $outPath via render_bench_chart.py..."
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    & $pyCmd.Source $renderScript --input $InputJson --output $outPath
    $pyExit = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($pyExit -ne 0) {
        throw "render_bench_chart.py failed with exit code $pyExit (ensure Playwright Chromium is installed)."
    }
    $global:LASTEXITCODE = 0
    Write-Host "Saved $outPath"
}

if ($ChartOnly) {
    if (-not (Test-Path $JsonPath)) {
        throw "Benchmark JSON not found at $JsonPath. Run bench.ps1 without -ChartOnly first."
    }
    Invoke-BenchChart -InputJson $JsonPath -Root $RepoRoot
    exit 0
}

$Exe = Join-Path $RepoRoot "target\release\rustmgr.exe"
if (-not (Test-Path $Exe)) {
    throw "Release binary not found at $Exe. Run 'cargo build --release' first."
}
$CargoToml = Get-Content (Join-Path $RepoRoot "Cargo.toml") -Raw
$AppVersion = if ($CargoToml -match '(?ms)\[workspace\.package\].*?^\s*version\s*=\s*"([^"]+)"') { "v$($Matches[1])" } else { "v1.0.0" }

if (-not (Test-Path $PrevExe) -and (Get-Command gh -ErrorAction SilentlyContinue)) {
    try {
        $dl = Join-Path $env:TEMP 'rustmgr_v100'
        New-Item -ItemType Directory -Force $dl | Out-Null
        gh release download $PrevTag -p '*windows-x64.zip' -D $dl --clobber 2>$null
        $zip = Get-ChildItem $dl -Filter '*windows-x64.zip' | Select-Object -First 1
        if ($zip) { Expand-Archive $zip.FullName (Join-Path $dl 'x') -Force }
    } catch { }
    $global:LASTEXITCODE = 0
}
if (-not (Test-Path $PrevExe)) { Write-Warning "Previous release baseline not found at $PrevExe; skipping $PrevLabel comparison."; $PrevExe = $null }

function Start-NativeTaskmgrForBench($rustExe) {
    $ifeo = Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe' -ErrorAction SilentlyContinue
    if ($ifeo -and $ifeo.Debugger) {
        Start-Process $rustExe -ArgumentList "--native-taskmgr" | Out-Null
    } else {
        Start-Process "C:\Windows\System32\taskmgr.exe" | Out-Null
    }
}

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
$cargoErr = Join-Path $env:TEMP 'rustmgr_bench_cargo_stderr.txt'
$prevEap = $ErrorActionPreference
$ErrorActionPreference = "Continue"
$coreLines = & cargo run --release -p sys-core --example bench -- --json 2>$cargoErr
$cargoExit = $LASTEXITCODE
$ErrorActionPreference = $prevEap
Pop-Location
if ($cargoExit -ne 0) {
    $errText = if (Test-Path $cargoErr) { Get-Content $cargoErr -Raw } else { "" }
    Remove-Item $cargoErr -Force -ErrorAction SilentlyContinue
    throw "cargo run sys-core bench failed with exit code ${cargoExit}: $errText"
}
Remove-Item $cargoErr -Force -ErrorAction SilentlyContinue
$global:LASTEXITCODE = 0
$coreJson = $coreLines | Where-Object { $_ -match '^\s*\{' } | Select-Object -Last 1
if (-not $coreJson) { throw "sys-core bench did not emit JSON output." }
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

# Previous release cold start: always from an isolated copy (same methodology)
$prevCold = $null
$prevSizeMb = $null
if ($PrevExe) {
    $prevSizeMb = [Math]::Round((Get-Item $PrevExe).Length / 1MB, 2)
    $prevIso = Join-Path $env:TEMP 'rustmgr_prev_cold_bench_tmp.exe'
    Copy-Item $PrevExe $prevIso -Force
    $null = [RustMgrBenchWin]::MeasureWindowColdMs($prevIso, '--allow-multiple')
    $ps = 1..5 | ForEach-Object { [RustMgrBenchWin]::MeasureWindowColdMs($prevIso, '--allow-multiple') }
    Remove-Item $prevIso -Force -ErrorAction SilentlyContinue
    $pv = @($ps | ForEach-Object { $_.VisibleMs }); $pr = @($ps | ForEach-Object { $_.ReadyMs })
    $prevCold = [PSCustomObject]@{ visible_median_ms = [Math]::Round((Get-Percentile $pv 0.5), 1); ready_median_ms = [Math]::Round((Get-Percentile $pr 0.5), 1); ready_p95_ms = [Math]::Round((Get-Percentile $pr 0.95), 1) }
}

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
$prefsDir = Split-Path -Parent $prefsPath
$prefsBackup = "$env:TEMP\rustmgr_bench_prefs_bak.json"
$hadPrefs = Test-Path $prefsPath
if ($hadPrefs) { Copy-Item $prefsPath $prefsBackup -Force }
try {
if ($hadPrefs) {
    $pJson = Get-Content $prefsPath -Raw | ConvertFrom-Json
} else {
    New-Item -ItemType Directory -Force $prefsDir | Out-Null
    $pJson = [PSCustomObject]@{}
}
if ($pJson.PSObject.Properties['sidebar_collapsed']) { $pJson.sidebar_collapsed = $false } else { $pJson | Add-Member -NotePropertyName sidebar_collapsed -NotePropertyValue $false }
if ($pJson.PSObject.Properties['poll_interval_ms']) { $pJson.poll_interval_ms = 1000 } else { $pJson | Add-Member -NotePropertyName poll_interval_ms -NotePropertyValue 1000 }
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

# Previous release (same methodology: Processes, Performance CPU, Minimized)
$mPrevProc = $null; $mPrevPerf = $null; $mPrevMin = $null
if ($PrevExe) {
    $pp = Start-Process $PrevExe -ArgumentList '--allow-multiple' -PassThru
    Start-Sleep -Seconds 6
    $mPrevProc = Measure-SteadyProcess $pp 5
    Stop-Process -Id $pp.Id -Force -ErrorAction SilentlyContinue
    $pp = Start-Process $PrevExe -ArgumentList '--allow-multiple','--tab=performance' -PassThru
    Start-Sleep -Seconds 6
    $hp = [RustMgrBenchWin]::FindMainWindow([uint32]$pp.Id)
    $mPrevPerf = Measure-SteadyProcess $pp 5
    if ($hp -ne [IntPtr]::Zero) { [RustMgrBenchWin]::ShowWindow($hp, 6) | Out-Null }
    Start-Sleep -Seconds 1
    $mPrevMin = Measure-SteadyProcess $pp 5
    Stop-Process -Id $pp.Id -Force -ErrorAction SilentlyContinue
}

# Windows Taskmgr.exe steady-state baseline (IFEO-aware launch; never kill pre-existing Taskmgr.exe)
$mTaskmgr = $null
$tmStartedHere = $false
$preExistingTaskmgrIds = @(Get-Process Taskmgr -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id)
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
    if ($tmStartedHere -and ($preExistingTaskmgrIds -notcontains $tm.Id)) {
        Stop-Process -Id $tm.Id -Force -ErrorAction SilentlyContinue
    }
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

} finally {
    if ($hadPrefs -and (Test-Path $prefsBackup)) {
        Copy-Item $prefsBackup $prefsPath -Force
        Remove-Item $prefsBackup -Force -ErrorAction SilentlyContinue
    } elseif (-not $hadPrefs -and (Test-Path $prefsPath)) {
        Remove-Item $prefsPath -Force -ErrorAction SilentlyContinue
    }
}

$cpuName = (Get-CimInstance Win32_Processor | Select-Object -First 1 -ExpandProperty Name).Trim()
$ramGb = [Math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB)

$summary = [PSCustomObject]@{
    env = [PSCustomObject]@{
        cpu           = $cpuName
        ram_gb        = $ramGb
        os            = "Windows $([Environment]::OSVersion.Version)"
        core_count    = [Environment]::ProcessorCount
        process_count = $coreData.process_count
    }
    versions = [PSCustomObject]@{
        current = $AppVersion
        prev    = $(if ($PrevExe) { $PrevLabel } else { $null })
    }
    exe_mb = [PSCustomObject]@{
        current = [Math]::Round((Get-Item $Exe).Length / 1MB, 2)
        prev    = $prevSizeMb
    }
    startup = [PSCustomObject]@{
        cold_visible_ms = $coldVisMed
        cold_median_ms  = $coldMed
        cold_p95_ms     = $coldP95
        prev_visible_ms = $(if ($prevCold) { $prevCold.visible_median_ms } else { $null })
        prev_median_ms  = $(if ($prevCold) { $prevCold.ready_median_ms } else { $null })
        prev_p95_ms     = $(if ($prevCold) { $prevCold.ready_p95_ms } else { $null })
        warm_ipc_ms     = $ipcMed
    }
    views = [PSCustomObject]@{
        processes    = $mProcesses
        perf_cpu     = $mPerfCpu
        perf_cpu_eco = $mPerfEco
        perf_percore = $mPerfPerCore
        perf_gpu     = $mPerfGpu
        minimized    = $mMinimized
        taskmgr      = $mTaskmgr
    }
    prev_views = [PSCustomObject]@{
        processes = $mPrevProc
        perf_cpu  = $mPrevPerf
        minimized = $mPrevMin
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

$jsonDir = Split-Path -Parent $JsonPath
if ($jsonDir -and -not (Test-Path $jsonDir)) { New-Item -ItemType Directory -Force $jsonDir | Out-Null }
$jsonText = $summary | ConvertTo-Json -Depth 6
[System.IO.File]::WriteAllText($JsonPath, $jsonText, [System.Text.UTF8Encoding]::new($false))
Write-Host "Saved benchmark JSON to $JsonPath"
Write-Output $jsonText

if ($GenerateChart) {
    Invoke-BenchChart -InputJson $JsonPath -Root $RepoRoot
}
exit 0