//! Pure formatting helpers for telemetry metrics, rates, capacities, and process labels.

use sys_core::process::{ProcessCategory, ProcessPriority, ProcessStatus};

/// Formats a byte count into a concise binary-prefixed string (`B`, `KB`, `MB`, `GB`, `TB`).
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        if b >= 100.0 * MB {
            format!("{:.0} MB", b / MB)
        } else {
            format!("{:.1} MB", b / MB)
        }
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats a byte count in compact memory-column format (always MB/GB when >= 1 MB).
#[must_use]
pub fn format_memory_compact(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else if bytes == 0 {
        "0 KB".to_string()
    } else {
        format!("{bytes} B")
    }
}

/// Formats a byte-per-second throughput rate (`0 B/s`, `12.4 KB/s`, `45.2 MB/s`, `1.2 GB/s`).
#[must_use]
pub fn format_rate(bytes_per_sec: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    if bytes_per_sec == 0 {
        return "0 B/s".to_string();
    }
    let b = bytes_per_sec as f64;
    if b >= GB {
        format!("{:.2} GB/s", b / GB)
    } else if b >= MB {
        format!("{:.1} MB/s", b / MB)
    } else if b >= KB {
        format!("{:.1} KB/s", b / KB)
    } else {
        format!("{bytes_per_sec} B/s")
    }
}

/// Formats network throughput in bits/sec (`0 Kbps`, `420 Kbps`, `12.4 Mbps`, `1.2 Gbps`).
#[must_use]
pub fn format_network_bps(bytes_per_sec: u64) -> String {
    let bits = (bytes_per_sec as f64) * 8.0;
    if bits < 1.0 {
        return "0 Kbps".to_string();
    }
    if bits >= 1_000_000_000.0 {
        format!("{:.2} Gbps", bits / 1_000_000_000.0)
    } else if bits >= 1_000_000.0 {
        format!("{:.1} Mbps", bits / 1_000_000.0)
    } else {
        format!("{:.0} Kbps", bits / 1_000.0)
    }
}

/// Formats a link speed reported in bits/sec (e.g. `1.0 Gbps`, `100 Mbps`).
#[must_use]
pub fn format_link_speed(link_speed_bps: u64) -> String {
    if link_speed_bps == 0 {
        return "Unknown".to_string();
    }
    let bps = link_speed_bps as f64;
    if bps >= 1_000_000_000.0 {
        format!("{:.1} Gbps", bps / 1_000_000_000.0)
    } else if bps >= 1_000_000.0 {
        format!("{:.0} Mbps", bps / 1_000_000.0)
    } else if bps >= 1_000.0 {
        format!("{:.0} Kbps", bps / 1_000.0)
    } else {
        format!("{link_speed_bps} bps")
    }
}

/// Formats a percentage clamped to `0.0..=100.0` with 1 decimal place (never `-0.0%`).
#[must_use]
pub fn format_percent(pct: f32) -> String {
    let clamped = if pct.is_finite() {
        pct.clamp(0.0, 100.0)
    } else {
        0.0
    };
    let normalized = if clamped == 0.0 { 0.0 } else { clamped };
    format!("{normalized:.1}%")
}

/// Formats a percentage as whole integer (`0%..=100%`) for compact headers and sparkline cards.
#[must_use]
pub fn format_percent_int(pct: f32) -> String {
    let clamped = if pct.is_finite() {
        pct.clamp(0.0, 100.0)
    } else {
        0.0
    };
    let rounded = clamped.round();
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    format!("{normalized:.0}%")
}

/// Formats a non-negative floating-point metric with 1 decimal place (guards NaN, Inf, `-0.0`).
#[must_use]
pub fn format_nonneg_1dp(val: f64) -> String {
    let clamped = if val.is_finite() { val.max(0.0) } else { 0.0 };
    let normalized = if clamped == 0.0 { 0.0 } else { clamped };
    format!("{normalized:.1}")
}

/// Formats system uptime in seconds as `D:HH:MM:SS` (matching Windows Task Manager).
#[must_use]
pub fn format_uptime(total_seconds: u64) -> String {
    let days = total_seconds / 86_400;
    let hours = (total_seconds % 86_400) / 3_600;
    let minutes = (total_seconds % 3_600) / 60;
    let seconds = total_seconds % 60;
    format!("{days}:{hours:02}:{minutes:02}:{seconds:02}")
}

/// Formats a CPU clock speed in MHz into `X.XX GHz` (or `---` if unavailable).
#[must_use]
pub fn format_mhz(mhz: u32) -> String {
    if mhz == 0 {
        "—".to_string()
    } else if mhz >= 1000 {
        format!("{:.2} GHz", mhz as f64 / 1000.0)
    } else {
        format!("{mhz} MHz")
    }
}

/// Formats a count with thin-space / comma thousands separators for high readability.
#[must_use]
pub fn format_count(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// Short human-readable label for a [`ProcessStatus`].
#[must_use]
pub const fn status_label(status: ProcessStatus) -> &'static str {
    match status {
        ProcessStatus::Running => "Running",
        ProcessStatus::Suspended => "Suspended",
        ProcessStatus::EfficiencyMode => "Efficiency",
    }
}

/// Human-readable section title for a [`ProcessCategory`].
#[must_use]
pub const fn category_label(category: ProcessCategory) -> &'static str {
    match category {
        ProcessCategory::App => "Apps",
        ProcessCategory::Background => "Background processes",
        ProcessCategory::Windows => "Windows processes",
    }
}

/// Human-readable label for a [`ProcessPriority`].
#[must_use]
pub const fn priority_label(priority: ProcessPriority) -> &'static str {
    match priority {
        ProcessPriority::Idle => "Low (Idle)",
        ProcessPriority::BelowNormal => "Below Normal",
        ProcessPriority::Normal => "Normal",
        ProcessPriority::AboveNormal => "Above Normal",
        ProcessPriority::High => "High",
        ProcessPriority::Realtime => "Realtime",
    }
}

/// Ordered list of all selectable process priorities.
pub const ALL_PRIORITIES: [ProcessPriority; 6] = [
    ProcessPriority::Realtime,
    ProcessPriority::High,
    ProcessPriority::AboveNormal,
    ProcessPriority::Normal,
    ProcessPriority::BelowNormal,
    ProcessPriority::Idle,
];

/// Normalizes a value against a cap into `0.0..=1.0` heat intensity for table cells.
#[must_use]
pub fn heat_ratio(value: f64, high_threshold: f64) -> f32 {
    if !value.is_finite() || value <= 0.0 || high_threshold <= 0.0 {
        return 0.0;
    }
    (value / high_threshold).clamp(0.0, 1.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_and_rates_across_scales() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(256 * 1024 * 1024), "256 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");

        assert_eq!(format_rate(0), "0 B/s");
        assert_eq!(format_rate(1536), "1.5 KB/s");
        assert_eq!(format_rate(10 * 1024 * 1024), "10.0 MB/s");
    }

    #[test]
    fn formats_uptime_clock_and_counts() {
        assert_eq!(format_uptime(0), "0:00:00:00");
        assert_eq!(format_uptime(90_061), "1:01:01:01");
        assert_eq!(format_mhz(0), "—");
        assert_eq!(format_mhz(3600), "3.60 GHz");
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(12_345), "12,345");
        assert_eq!(format_count(1_234_567), "1,234,567");
    }

    #[test]
    fn handles_non_finite_percentages_safely() {
        assert_eq!(format_percent(f32::NAN), "0.0%");
        assert_eq!(format_percent(f32::INFINITY), "0.0%");
        assert_eq!(format_percent(-0.0), "0.0%");
        assert_eq!(format_percent_int(-0.0), "0%");
        assert_eq!(format_percent(-5.0), "0.0%");
        assert_eq!(format_percent(142.3), "100.0%");
        assert_eq!(format_percent(37.46), "37.5%");
        assert_eq!(format_nonneg_1dp(f64::NAN), "0.0");
        assert_eq!(format_nonneg_1dp(f64::INFINITY), "0.0");
        assert_eq!(format_nonneg_1dp(-0.0), "0.0");
        assert_eq!(format_nonneg_1dp(-3.5), "0.0");
        assert_eq!(format_nonneg_1dp(12.34), "12.3");
    }

    #[test]
    fn formats_network_speeds_and_heat_ratios() {
        assert_eq!(format_network_bps(0), "0 Kbps");
        assert_eq!(format_network_bps(125_000), "1.0 Mbps");
        assert_eq!(format_link_speed(1_000_000_000), "1.0 Gbps");
        assert_eq!(heat_ratio(-1.0, 50.0), 0.0);
        assert_eq!(heat_ratio(25.0, 50.0), 0.5);
        assert_eq!(heat_ratio(100.0, 50.0), 1.0);
    }
}
