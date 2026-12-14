"""Render the rustmgr benchmark dashboard PNG via Playwright Chromium at 2x DPI."""

from __future__ import annotations

import argparse
import base64
import html
import json
from pathlib import Path
from typing import Any

from playwright.sync_api import sync_playwright


def load_font_b64(path: Path) -> str:
    return base64.b64encode(path.read_bytes()).decode("ascii")


def pct_delta(old: float | int | None, new: float | int | None) -> str:
    if old is None or new is None or old == 0:
        return "n/a"
    delta = ((float(new) - float(old)) / float(old)) * 100.0
    sign = "+" if delta >= 0 else ""
    return f"{sign}{delta:.1f}%"


def fmt_num(val: float | int | None, decimals: int = 1, suffix: str = "") -> str:
    if val is None:
        return "N/A"
    return f"{float(val):.{decimals}f}{suffix}"


def fmt_int(val: float | int | None) -> str:
    if val is None:
        return "N/A"
    return f"{int(round(float(val))):,}"


def bar_width(val: float | int | None, max_val: float) -> float:
    if val is None or max_val <= 0:
        return 0.0
    pct = (float(val) / max_val) * 100.0
    return max(2.5, min(100.0, pct))


def render_bar_row(
    tag: str,
    val: float | int | None,
    max_val: float,
    color: str,
    formatted: str,
    val_color: str | None = None,
) -> str:
    width = bar_width(val, max_val)
    vc = val_color or "#e6edf3"
    return (
        f'<div class="bar-row">'
        f'<span class="bar-tag">{html.escape(tag)}</span>'
        f'<div class="bar-track"><div class="bar-fill" style="width:{width:.2f}%;background:{color};"></div></div>'
        f'<span class="bar-val" style="color:{vc};">{html.escape(formatted)}</span>'
        f"</div>"
    )


def build_html(data: dict[str, Any], inter_b64: str, mono_b64: str) -> str:
    env = data.get("env") or {}
    cpu = env.get("cpu") or "Unknown CPU"
    ram_gb = env.get("ram_gb") or 0
    os_str = env.get("os") or "Windows"
    core_count = env.get("core_count") or 0
    proc_count = env.get("process_count") or 0

    versions = data.get("versions") or {}
    cur_ver = versions.get("current") or "v1.3.0"
    prev_ver = versions.get("prev")

    exe_mb = data.get("exe_mb") or {}
    cur_exe = exe_mb.get("current")
    prev_exe = exe_mb.get("prev")

    startup = data.get("startup") or {}
    cold_vis = startup.get("cold_visible_ms")
    cold_med = startup.get("cold_median_ms")
    cold_p95 = startup.get("cold_p95_ms")
    prev_vis = startup.get("prev_visible_ms")
    prev_med = startup.get("prev_median_ms")
    prev_p95 = startup.get("prev_p95_ms")
    warm_ipc = startup.get("warm_ipc_ms")

    views = data.get("views") or {}
    v_proc = views.get("processes") or {}
    v_perf = views.get("perf_cpu") or {}
    v_eco = views.get("perf_cpu_eco") or {}
    v_core = views.get("perf_percore") or {}
    v_gpu = views.get("perf_gpu") or {}
    v_min = views.get("minimized") or {}
    v_tm = views.get("taskmgr")

    prev_views = data.get("prev_views") or {}
    pv_proc = prev_views.get("processes")
    pv_perf = prev_views.get("perf_cpu")
    pv_min = prev_views.get("minimized")
    has_prev = bool(prev_ver and pv_proc)

    soak = data.get("soak_20s_250ms") or {}
    soak_priv_d = soak.get("priv_delta_mb", 0.0)
    soak_hnd_d = soak.get("handles_delta", 0)
    soak_priv_str = f"{'+' if soak_priv_d >= 0 else ''}{float(soak_priv_d):.2f} MB"
    soak_hnd_int = int(soak_hnd_d)
    soak_hnd_str = f"{'+' if soak_hnd_int >= 0 else ''}{soak_hnd_int}"
    hnd_word = "handle" if abs(soak_hnd_int) == 1 else "handles"

    sys_core_list = data.get("sys_core") or []
    sys_core = {item["name"]: item for item in sys_core_list if "name" in item}

    # --- Header & Legend ---
    title_text = (
        f"rustmgr {cur_ver} vs {prev_ver} &amp; Windows Task Manager"
        if has_prev
        else f"rustmgr {html.escape(cur_ver)} vs Windows Task Manager"
    )
    subtitle_text = (
        f"{cpu} &middot; {ram_gb} GB RAM &middot; {os_str} &middot; "
        f"{proc_count} live processes &middot; 5s steady-state"
    )

    legend_items = [
        f'<span class="legend-pill"><span class="sw sw-blue"></span><span class="sw sw-green"></span>{html.escape(cur_ver)}</span>'
    ]
    if has_prev:
        legend_items.append(
            f'<span class="legend-pill"><span class="sw sw-amber"></span>{html.escape(str(prev_ver))} prev</span>'
        )
    if v_tm:
        legend_items.append(
            '<span class="legend-pill"><span class="sw sw-slate"></span>Taskmgr.exe</span>'
        )

    # --- Card 1: Cold Start & Binary Size ---
    speedup_badge = "Cold start"
    if has_prev and prev_med and cold_med:
        speedup = float(prev_med) / float(cold_med)
        speedup_badge = f"{speedup:.2f}x faster"

    ready_max = max(filter(None, [cold_med, prev_med, 1.0])) * 1.12
    vis_max = max(filter(None, [cold_vis, prev_vis, 1.0])) * 1.12
    exe_max = max(filter(None, [cur_exe, prev_exe, 1.0])) * 1.12

    c1_ready_rows = render_bar_row(cur_ver, cold_med, ready_max, "#3b82f6", fmt_num(cold_med, 1, " ms"), "#60a5fa")
    if has_prev and prev_med is not None:
        c1_ready_rows += render_bar_row(str(prev_ver), prev_med, ready_max, "#f59e0b", fmt_num(prev_med, 1, " ms"), "#fbbf24")

    c1_vis_rows = render_bar_row(cur_ver, cold_vis, vis_max, "#3b82f6", fmt_num(cold_vis, 1, " ms"), "#60a5fa")
    if has_prev and prev_vis is not None:
        c1_vis_rows += render_bar_row(str(prev_ver), prev_vis, vis_max, "#f59e0b", fmt_num(prev_vis, 1, " ms"), "#fbbf24")

    c1_exe_rows = render_bar_row(cur_ver, cur_exe, exe_max, "#3b82f6", fmt_num(cur_exe, 2, " MB"), "#60a5fa")
    if has_prev and prev_exe is not None:
        c1_exe_rows += render_bar_row(str(prev_ver), prev_exe, exe_max, "#f59e0b", fmt_num(prev_exe, 2, " MB"), "#fbbf24")

    p95_sub = f"vs {float(prev_p95):.1f} ms" if (has_prev and prev_p95 is not None) else "steady p95"
    ipc_val = fmt_num(warm_ipc, 1, " ms") if warm_ipc is not None else "N/A"
    ipc_sub = "IPC activate" if warm_ipc is not None else "Primary active"

    # --- Card 2: Memory & Handles ---
    ws_badge = f"{pct_delta(pv_proc.get('WsMb'), v_proc.get('WsMb'))} WS" if has_prev else "Working Set"
    ws_candidates = [
        v_proc.get("WsMb"),
        v_perf.get("WsMb"),
        v_min.get("WsMb"),
        pv_proc.get("WsMb") if pv_proc else None,
        pv_perf.get("WsMb") if pv_perf else None,
        pv_min.get("WsMb") if pv_min else None,
        v_tm.get("WsMb") if v_tm else None,
        10.0,
    ]
    ws_max = max(v for v in ws_candidates if v is not None) * 1.12

    def ws_group(label: str, cur_v: dict[str, Any], prev_v: dict[str, Any] | None, cur_col: str, cur_val_col: str) -> str:
        rows = render_bar_row(cur_ver, cur_v.get("WsMb"), ws_max, cur_col, fmt_num(cur_v.get("WsMb"), 1, " MB"), cur_val_col)
        if has_prev and prev_v:
            rows += render_bar_row(str(prev_ver), prev_v.get("WsMb"), ws_max, "#f59e0b", fmt_num(prev_v.get("WsMb"), 1, " MB"), "#fbbf24")
        return f'<div class="metric-group"><div class="metric-label">{html.escape(label)}</div>{rows}</div>'

    c2_groups = (
        ws_group("Processes", v_proc, pv_proc, "#3b82f6", "#60a5fa")
        + ws_group("Perf (CPU)", v_perf, pv_perf, "#3b82f6", "#60a5fa")
        + ws_group("Minimized", v_min, pv_min, "#22c55e", "#4ade80")
    )
    if v_tm:
        c2_groups += (
            '<div class="metric-group"><div class="metric-label">Taskmgr.exe</div>'
            + render_bar_row("Baseline", v_tm.get("WsMb"), ws_max, "#64748b", fmt_num(v_tm.get("WsMb"), 1, " MB"), "#94a3b8")
            + "</div>"
        )

    priv_sub_lines = []
    if has_prev and pv_proc:
        priv_sub_lines.append(f"<div>{html.escape(str(prev_ver))}: {fmt_num(pv_proc.get('PrivMb'), 1, ' MB')}</div>")
    if v_tm:
        priv_sub_lines.append(f"<div>Taskmgr: {fmt_num(v_tm.get('PrivMb'), 1, ' MB')}</div>")

    hnd_sub_lines = []
    if has_prev and pv_proc:
        hnd_sub_lines.append(f"<div>{html.escape(str(prev_ver))}: {fmt_int(pv_proc.get('Handles'))}</div>")
    if v_tm:
        hnd_sub_lines.append(f"<div>Taskmgr: {fmt_int(v_tm.get('Handles'))}</div>")

    # --- Card 3: Steady-State CPU (%) ---
    cpu_candidates = [
        v_min.get("CpuPct"),
        v_proc.get("CpuPct"),
        v_perf.get("CpuPct"),
        pv_min.get("CpuPct") if pv_min else None,
        pv_proc.get("CpuPct") if pv_proc else None,
        pv_perf.get("CpuPct") if pv_perf else None,
        v_tm.get("CpuPct") if v_tm else None,
        0.5,
    ]
    all_sub_1 = all((v is None or float(v) < 1.0) for v in cpu_candidates)
    cpu_badge = "&lt; 1% CPU" if all_sub_1 else "Steady CPU"
    cpu_max = max(v for v in cpu_candidates if v is not None) * 1.18

    def cpu_group(label: str, cur_v: dict[str, Any], prev_v: dict[str, Any] | None, cur_col: str, cur_val_col: str) -> str:
        rows = render_bar_row(cur_ver, cur_v.get("CpuPct"), cpu_max, cur_col, fmt_num(cur_v.get("CpuPct"), 2, "%"), cur_val_col)
        if has_prev and prev_v:
            rows += render_bar_row(str(prev_ver), prev_v.get("CpuPct"), cpu_max, "#f59e0b", fmt_num(prev_v.get("CpuPct"), 2, "%"), "#fbbf24")
        return f'<div class="metric-group"><div class="metric-label">{html.escape(label)}</div>{rows}</div>'

    c3_groups = (
        cpu_group("Minimized", v_min, pv_min, "#22c55e", "#4ade80")
        + cpu_group("Processes", v_proc, pv_proc, "#3b82f6", "#60a5fa")
        + cpu_group("Perf (CPU)", v_perf, pv_perf, "#3b82f6", "#60a5fa")
    )
    if v_tm:
        c3_groups += (
            '<div class="metric-group"><div class="metric-label">Taskmgr.exe</div>'
            + render_bar_row("Baseline", v_tm.get("CpuPct"), cpu_max, "#64748b", fmt_num(v_tm.get("CpuPct"), 2, "%"), "#94a3b8")
            + "</div>"
        )

    # --- Row 2: Backend Telemetry & UI Projections ---
    bar_specs = [
        ("live_full_tick", "#a855f7", "#c084fc"),
        ("process_collect_ntapi", "#3b82f6", "#60a5fa"),
        ("telemetry_cpu", "#3b82f6", "#60a5fa"),
        ("telemetry_memory", "#3b82f6", "#60a5fa"),
        ("telemetry_gpu", "#3b82f6", "#60a5fa"),
        ("telemetry_network", "#3b82f6", "#60a5fa"),
    ]
    core_vals = [
        (sys_core[name]["p50_us"] / 1000.0)
        for name, _, _ in bar_specs
        if name in sys_core
    ]
    core_max = max(core_vals + [1.0]) * 1.12
    core_bars_html = ""
    for name, col, vcol in bar_specs:
        entry = sys_core.get(name)
        if not entry:
            continue
        ms = float(entry["p50_us"]) / 1000.0
        w = bar_width(ms, core_max)
        core_bars_html += (
            f'<div class="core-row">'
            f'<span class="core-name">{html.escape(name)}</span>'
            f'<div class="bar-track core-track"><div class="bar-fill" style="width:{w:.2f}%;background:{col};"></div></div>'
            f'<span class="core-val" style="color:{vcol};">{ms:.2f} ms</span>'
            f"</div>"
        )

    proj_specs = [
        ("Flat view sort", f"Sort {proc_count} procs by CPU", "view_project_flat"),
        ("PPID tree view", "Parent-child hierarchy", "view_project_tree"),
        ("Grouped view", "Group & aggregate stats", "view_project_grouped"),
        ("Fuzzy search", "nucleo-matcher query", "fuzzy_search_svchost"),
    ]
    proj_tiles_html = ""
    for title, sub, key in proj_specs:
        entry = sys_core.get(key)
        val_str = f"{float(entry['p50_us']):.1f} us" if entry else "N/A"
        proj_tiles_html += (
            f'<div class="proj-tile">'
            f'<div><div class="proj-title">{html.escape(title)}</div><div class="proj-sub">{html.escape(sub)}</div></div>'
            f'<div class="proj-val">{html.escape(val_str)}</div>'
            f"</div>"
        )

    # --- Row 3: Summary Card (Improvements vs Honest Tradeoffs) ---
    gain_bullets: list[str] = []
    trade_bullets: list[str] = []

    if has_prev and prev_med and cold_med and pv_proc:
        spd = float(prev_med) / float(cold_med)
        gain_bullets.append(
            f"Cold start: <b>{float(prev_med):.1f} &rarr; {float(cold_med):.1f} ms</b> "
            f"(<b>{spd:.2f}x</b> faster, {pct_delta(prev_med, cold_med)}); vis {pct_delta(prev_vis, cold_vis)}"
        )
        min_ws_part = (
            f"; Min <b>{float(v_min.get('WsMb')):.1f} MB</b> ({pct_delta(pv_min.get('WsMb'), v_min.get('WsMb'))})"
            if pv_min and v_min.get("WsMb") is not None
            else ""
        )
        gain_bullets.append(
            f"Working Set: Procs <b>{float(pv_proc.get('WsMb')):.1f} &rarr; {float(v_proc.get('WsMb')):.1f} MB</b> "
            f"({pct_delta(pv_proc.get('WsMb'), v_proc.get('WsMb'))}){min_ws_part}"
        )
        gain_bullets.append(
            f"Private <b>{float(v_proc.get('PrivMb')):.1f} MB</b> ({pct_delta(pv_proc.get('PrivMb'), v_proc.get('PrivMb'))}), "
            f"Handles <b>{fmt_int(v_proc.get('Handles'))}</b> ({pct_delta(pv_proc.get('Handles'), v_proc.get('Handles'))}), "
            f"EXE <b>{float(cur_exe):.2f} MB</b> ({pct_delta(prev_exe, cur_exe)})"
        )
    else:
        gain_bullets.append(
            f"Cold start: <b>{float(cold_med):.1f} ms</b> interactive ready (p95 <b>{float(cold_p95):.1f} ms</b>)"
        )
        gain_bullets.append(
            f"Working Set: Processes <b>{float(v_proc.get('WsMb')):.1f} MB</b>, Minimized <b>{float(v_min.get('WsMb')):.1f} MB</b>"
        )

    gain_bullets.append(
        f"20s soak @250ms poll: <b>{soak_priv_str}</b> RAM, <b>{soak_hnd_str}</b> {hnd_word}"
    )

    if v_tm:
        ws_ratio = float(v_tm.get("WsMb")) / max(0.1, float(v_proc.get("WsMb")))
        trade_bullets.append(
            f"Steady CPU (&lt;1%): Procs <b>{float(v_proc.get('CpuPct')):.2f}%</b> vs <b>{float(v_tm.get('CpuPct')):.2f}%</b>; "
            f"Perf <b>{float(v_perf.get('CpuPct')):.2f}%</b> (20 FPS charts)"
        )
        trade_bullets.append(
            f"Private Bytes: <b>{float(v_proc.get('PrivMb')):.1f}</b> vs <b>{float(v_tm.get('PrivMb')):.1f} MB</b> (vendored D3D11/DXGI/DWrite)"
        )
        trade_bullets.append(
            f"Handles: <b>{fmt_int(v_proc.get('Handles'))}</b> vs <b>{fmt_int(v_tm.get('Handles'))}</b> (Taskmgr native Win32/XAML)"
        )
        trade_bullets.append(
            f"Working Set: <b>{float(v_proc.get('WsMb')):.1f}</b> vs <b>{float(v_tm.get('WsMb')):.1f} MB</b> "
            f"(<b>{ws_ratio:.2f}x</b> lower than Taskmgr.exe)"
        )
    else:
        trade_bullets.append(
            f"Steady CPU (&lt;1%): Processes <b>{float(v_proc.get('CpuPct')):.2f}%</b>, Perf <b>{float(v_perf.get('CpuPct')):.2f}%</b> (20 FPS charts)"
        )

    gains_li = "".join(f"<li>{b}</li>" for b in gain_bullets)
    trades_li = "".join(f"<li>{b}</li>" for b in trade_bullets)
    summary_sub = f"Same machine &amp; methodology ({html.escape(str(prev_ver))} &rarr; {html.escape(cur_ver)})" if has_prev else "Same machine &amp; methodology"
    improved_heading = f"Improved vs {html.escape(str(prev_ver))}" if has_prev else f"{html.escape(cur_ver)} Highlights"

    return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<style>
  @font-face {{
    font-family: 'Inter';
    src: url('data:font/ttf;base64,{inter_b64}') format('truetype');
    font-weight: 100 900;
    font-style: normal;
  }}
  @font-face {{
    font-family: 'JetBrains Mono';
    src: url('data:font/ttf;base64,{mono_b64}') format('truetype');
    font-weight: 100 800;
    font-style: normal;
  }}

  * {{
    box-sizing: border-box;
    margin: 0;
    padding: 0;
  }}

  body {{
    background: #0d1117;
    color: #e6edf3;
    font-family: 'Inter', -apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif;
    -webkit-font-smoothing: antialiased;
    text-rendering: geometricPrecision;
  }}

  .canvas {{
    width: 980px;
    background: #0d1117;
    padding: 24px 26px;
  }}

  .header {{
    margin-bottom: 18px;
  }}

  .header-top {{
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 16px;
  }}

  .title {{
    font-size: 22px;
    font-weight: 700;
    letter-spacing: -0.02em;
    line-height: 1.25;
    color: #f0f6fc;
  }}

  .subtitle {{
    font-size: 13px;
    line-height: 1.45;
    color: #8b949e;
    margin-top: 4px;
  }}

  .legend {{
    display: flex;
    align-items: center;
    gap: 8px;
    flex-shrink: 0;
  }}

  .legend-pill {{
    display: inline-flex;
    align-items: center;
    gap: 6px;
    background: #161b22;
    border: 1px solid #2b3240;
    border-radius: 999px;
    padding: 5px 11px;
    font-size: 11.5px;
    font-weight: 600;
    color: #e6edf3;
    white-space: nowrap;
  }}

  .sw {{
    width: 9px;
    height: 9px;
    border-radius: 3px;
    display: inline-block;
  }}
  .sw-blue {{ background: #3b82f6; }}
  .sw-green {{ background: #22c55e; margin-left: -2px; }}
  .sw-amber {{ background: #f59e0b; }}
  .sw-slate {{ background: #64748b; }}

  .row-3 {{
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 14px;
    margin-bottom: 14px;
  }}

  .card {{
    background: #161b22;
    border: 1px solid #2b3240;
    border-radius: 12px;
    padding: 16px 18px;
    display: flex;
    flex-direction: column;
  }}

  .card-head {{
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
    margin-bottom: 14px;
  }}

  .card-title {{
    font-size: 14px;
    font-weight: 700;
    color: #f0f6fc;
    line-height: 1.35;
  }}

  .card-sub-right {{
    font-size: 12px;
    color: #8b949e;
    white-space: nowrap;
  }}

  .badge {{
    font-family: 'JetBrains Mono', monospace;
    font-size: 11.5px;
    font-weight: 600;
    padding: 3px 9px;
    border-radius: 999px;
    white-space: nowrap;
  }}

  .badge-green {{
    background: rgba(34, 197, 94, 0.14);
    color: #4ade80;
    border: 1px solid rgba(34, 197, 94, 0.30);
  }}

  .badge-neutral {{
    background: rgba(148, 163, 184, 0.12);
    color: #cbd5e1;
    border: 1px solid rgba(148, 163, 184, 0.25);
  }}

  .metric-group {{
    margin-bottom: 11px;
  }}

  .metric-group:last-of-type {{
    margin-bottom: 0;
  }}

  .metric-label {{
    font-size: 13px;
    font-weight: 600;
    color: #d0d7de;
    line-height: 1.45;
    margin-bottom: 3px;
  }}

  .section-kicker {{
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: #8b949e;
    margin-bottom: 8px;
  }}

  .bar-row {{
    display: grid;
    grid-template-columns: 56px 1fr 74px;
    align-items: center;
    gap: 8px;
    height: 22px;
  }}

  .bar-tag {{
    font-size: 12px;
    font-weight: 500;
    color: #8b949e;
    white-space: nowrap;
  }}

  .bar-track {{
    height: 8px;
    background: #21262d;
    border-radius: 999px;
    overflow: hidden;
  }}

  .bar-fill {{
    height: 100%;
    border-radius: 999px;
  }}

  .bar-val {{
    font-family: 'JetBrains Mono', monospace;
    font-size: 13px;
    font-weight: 600;
    text-align: right;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }}

  .card-footer-2 {{
    margin-top: auto;
    padding-top: 13px;
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 8px;
  }}

  .card-footer-3 {{
    margin-top: auto;
    padding-top: 13px;
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 7px;
  }}

  .kpi-tile {{
    background: #0d1117;
    border: 1px solid #2b3240;
    border-radius: 8px;
    padding: 8px 9px;
  }}

  .kpi-tile.span-2 {{
    grid-column: span 2;
    padding: 8px 10px;
  }}

  .kpi-label {{
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.03em;
    text-transform: uppercase;
    color: #8b949e;
    line-height: 1.35;
    white-space: nowrap;
  }}

  .kpi-num {{
    font-family: 'JetBrains Mono', monospace;
    font-size: 18px;
    font-weight: 700;
    color: #f0f6fc;
    line-height: 1.3;
    margin-top: 2px;
    font-variant-numeric: tabular-nums;
  }}

  .kpi-num.sm {{
    font-size: 14px;
    margin-top: 2px;
    white-space: nowrap;
  }}

  .kpi-sub {{
    font-family: 'JetBrains Mono', monospace;
    font-size: 11px;
    color: #8b949e;
    line-height: 1.45;
    margin-top: 3px;
    white-space: nowrap;
  }}

  .mini-pill {{
    background: #0d1117;
    border: 1px solid #2b3240;
    border-radius: 8px;
    padding: 8px 7px;
    text-align: center;
  }}

  .mini-pill-label {{
    font-size: 10.5px;
    font-weight: 700;
    letter-spacing: 0.03em;
    text-transform: uppercase;
    color: #8b949e;
    line-height: 1.3;
    white-space: nowrap;
  }}

  .mini-pill-val {{
    font-family: 'JetBrains Mono', monospace;
    font-size: 14px;
    font-weight: 700;
    color: #60a5fa;
    margin-top: 3px;
    font-variant-numeric: tabular-nums;
  }}

  /* Row 2 */
  .row-full {{
    margin-bottom: 14px;
  }}

  .row-full:last-child {{
    margin-bottom: 0;
  }}

  .core-split {{
    display: grid;
    grid-template-columns: 1.42fr 1fr;
    gap: 22px;
    align-items: stretch;
  }}

  .core-bars {{
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    gap: 6px;
  }}

  .core-row {{
    display: grid;
    grid-template-columns: 174px 1fr 78px;
    align-items: center;
    gap: 12px;
    padding: 5px 0;
  }}

  .core-name {{
    font-family: 'JetBrains Mono', monospace;
    font-size: 13px;
    font-weight: 500;
    color: #e6edf3;
    white-space: nowrap;
  }}

  .core-track {{
    height: 10px;
  }}

  .core-val {{
    font-family: 'JetBrains Mono', monospace;
    font-size: 13px;
    font-weight: 600;
    text-align: right;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }}

  .proj-col {{
    border-left: 1px solid #2b3240;
    padding-left: 22px;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    gap: 8px;
  }}

  .proj-tile {{
    background: #0d1117;
    border: 1px solid #2b3240;
    border-radius: 8px;
    padding: 9px 13px;
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 12px;
  }}

  .proj-title {{
    font-size: 13px;
    font-weight: 600;
    color: #f0f6fc;
    line-height: 1.4;
  }}

  .proj-sub {{
    font-size: 11.5px;
    color: #8b949e;
    line-height: 1.4;
  }}

  .proj-val {{
    font-family: 'JetBrains Mono', monospace;
    font-size: 18px;
    font-weight: 700;
    color: #c084fc;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }}

  /* Row 3 */
  .summary-grid {{
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 14px;
  }}

  .summary-box {{
    border-radius: 8px;
    padding: 12px 15px;
  }}

  .summary-green {{
    background: rgba(34, 197, 94, 0.06);
    border: 1px solid rgba(34, 197, 94, 0.22);
    border-left: 3px solid #22c55e;
  }}

  .summary-amber {{
    background: rgba(245, 158, 11, 0.06);
    border: 1px solid rgba(245, 158, 11, 0.22);
    border-left: 3px solid #f59e0b;
  }}

  .summary-box-title {{
    font-size: 13px;
    font-weight: 700;
    margin-bottom: 7px;
    line-height: 1.4;
  }}

  .summary-green .summary-box-title {{ color: #4ade80; }}
  .summary-amber .summary-box-title {{ color: #fbbf24; }}

  .summary-list {{
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 5px;
  }}

  .summary-list li {{
    font-size: 13px;
    line-height: 1.48;
    color: #d0d7de;
    padding-left: 14px;
    position: relative;
  }}

  .summary-green .summary-list li::before {{
    content: "+";
    position: absolute;
    left: 0;
    color: #4ade80;
    font-family: 'JetBrains Mono', monospace;
    font-weight: 700;
  }}

  .summary-amber .summary-list li::before {{
    content: "-";
    position: absolute;
    left: 0;
    color: #fbbf24;
    font-family: 'JetBrains Mono', monospace;
    font-weight: 700;
  }}

  .summary-list li b {{
    font-family: 'JetBrains Mono', monospace;
    font-weight: 600;
    color: #f0f6fc;
    font-size: 12.5px;
  }}
</style>
</head>
<body>
  <div class="canvas">
    <div class="header">
      <div class="header-top">
        <div class="title">{title_text}</div>
        <div class="legend">
          {"".join(legend_items)}
        </div>
      </div>
      <div class="subtitle">{subtitle_text}</div>
    </div>

    <div class="row-3">
      <!-- Card 1: Cold Start & Binary Size -->
      <div class="card">
        <div class="card-head">
          <div class="card-title">Cold Start &amp; EXE</div>
          <span class="badge badge-green">{html.escape(speedup_badge)}</span>
        </div>
        <div class="metric-group">
          <div class="metric-label">Interactive Ready (p50)</div>
          {c1_ready_rows}
        </div>
        <div class="metric-group">
          <div class="metric-label">Window Visible (p50)</div>
          {c1_vis_rows}
        </div>
        <div class="metric-group">
          <div class="metric-label">Release EXE (MB)</div>
          {c1_exe_rows}
        </div>
        <div class="card-footer-2">
          <div class="kpi-tile">
            <div class="kpi-label">p95 Ready</div>
            <div class="kpi-num">{html.escape(fmt_num(cold_p95, 1, ' ms'))}</div>
            <div class="kpi-sub">{html.escape(p95_sub)}</div>
          </div>
          <div class="kpi-tile">
            <div class="kpi-label">Warm IPC</div>
            <div class="kpi-num">{html.escape(ipc_val)}</div>
            <div class="kpi-sub">{html.escape(ipc_sub)}</div>
          </div>
          <div class="kpi-tile span-2">
            <div class="kpi-label">20s Soak @250ms Poll</div>
            <div class="kpi-num sm" style="color:#4ade80;">{html.escape(soak_priv_str)} &middot; {html.escape(soak_hnd_str)} {hnd_word}</div>
          </div>
        </div>
      </div>

      <!-- Card 2: Memory & Handles -->
      <div class="card">
        <div class="card-head">
          <div class="card-title">Memory &amp; Handles</div>
          <span class="badge badge-green">{html.escape(ws_badge)}</span>
        </div>
        <div class="section-kicker">Working Set (MB)</div>
        {c2_groups}
        <div class="card-footer-2">
          <div class="kpi-tile">
            <div class="kpi-label">Private Bytes</div>
            <div class="kpi-num">{html.escape(fmt_num(v_proc.get('PrivMb'), 1, ' MB'))}</div>
            <div class="kpi-sub">{"".join(priv_sub_lines)}</div>
          </div>
          <div class="kpi-tile">
            <div class="kpi-label">Handles</div>
            <div class="kpi-num">{html.escape(fmt_int(v_proc.get('Handles')))}</div>
            <div class="kpi-sub">{"".join(hnd_sub_lines)}</div>
          </div>
        </div>
      </div>

      <!-- Card 3: Steady-State CPU (%) -->
      <div class="card">
        <div class="card-head">
          <div class="card-title">Steady-State CPU (%)</div>
          <span class="badge badge-neutral">{cpu_badge}</span>
        </div>
        {c3_groups}
        <div class="card-footer-3">
          <div class="mini-pill">
            <div class="mini-pill-label">Perf GPU</div>
            <div class="mini-pill-val">{html.escape(fmt_num(v_gpu.get('CpuPct'), 2, '%'))}</div>
          </div>
          <div class="mini-pill">
            <div class="mini-pill-label">{int(core_count)} Cores</div>
            <div class="mini-pill-val" style="color:#c084fc;">{html.escape(fmt_num(v_core.get('CpuPct'), 2, '%'))}</div>
          </div>
          <div class="mini-pill">
            <div class="mini-pill-label">Eco 1 FPS</div>
            <div class="mini-pill-val" style="color:#4ade80;">{html.escape(fmt_num(v_eco.get('CpuPct'), 2, '%'))}</div>
          </div>
        </div>
      </div>
    </div>

    <!-- Row 2: Backend Telemetry & UI Projections -->
    <div class="card row-full">
      <div class="card-head">
        <div class="card-title">Backend Telemetry &amp; UI Projections</div>
        <span class="badge badge-neutral">sys-core p50 &middot; {proc_count} live processes</span>
      </div>
      <div class="core-split">
        <div class="core-bars">
          {core_bars_html}
        </div>
        <div class="proj-col">
          {proj_tiles_html}
        </div>
      </div>
    </div>

    <!-- Row 3: Summary Card -->
    <div class="card row-full">
      <div class="card-head">
        <div class="card-title">Improvements vs Honest Tradeoffs</div>
        <div class="card-sub-right">{summary_sub}</div>
      </div>
      <div class="summary-grid">
        <div class="summary-box summary-green">
          <div class="summary-box-title">{improved_heading}</div>
          <ul class="summary-list">{gains_li}</ul>
        </div>
        <div class="summary-box summary-amber">
          <div class="summary-box-title">Tradeoffs vs Taskmgr.exe</div>
          <ul class="summary-list">{trades_li}</ul>
        </div>
      </div>
    </div>
  </div>
</body>
</html>
"""


def main() -> None:
    parser = argparse.ArgumentParser(description="Render rustmgr benchmark PNG chart.")
    parser.add_argument("--input", required=True, help="Path to benchmark JSON payload.")
    parser.add_argument("--output", required=True, help="Output PNG path.")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    fonts_dir = repo_root / "crates" / "app" / "assets" / "fonts"
    inter_b64 = load_font_b64(fonts_dir / "Inter.ttf")
    mono_b64 = load_font_b64(fonts_dir / "JetBrainsMono.ttf")

    data = json.loads(Path(args.input).read_text(encoding="utf-8-sig"))
    html_content = build_html(data, inter_b64, mono_b64)

    out_path = Path(args.output)
    out_path.parent.mkdir(parents=True, exist_ok=True)

    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True)
        page = browser.new_page(
            viewport={"width": 980, "height": 600},
            device_scale_factor=2,
        )
        page.set_content(html_content, wait_until="load")
        page.evaluate("() => document.fonts.ready")
        page.locator(".canvas").screenshot(path=str(out_path))
        browser.close()


if __name__ == "__main__":
    main()
