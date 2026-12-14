//! Pure RFC-4180 CSV and structured JSON exporters for live Process and Service tables.

use std::fmt::Write as _;

use rustc_hash::FxHashMap;
use serde::Serialize;
use sys_core::process::{ProcessInfo, ProcessStatus};
use sys_core::services::ServiceInfo;

/// Output serialization format chosen by the user when exporting a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    Json,
}

impl ExportFormat {
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Json => "json",
        }
    }
}

/// Builds a clean default save filename such as `rustmgr-processes-20261214.csv`.
#[must_use]
pub fn suggested_export_filename(scope: &str, format: ExportFormat) -> String {
    let clean_scope: String = scope
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let tag = if clean_scope.is_empty() {
        "export"
    } else {
        clean_scope.as_str()
    };
    format!("rustmgr-{tag}.{}", format.extension())
}

/// Escapes a single CSV field strictly according to RFC 4180.
#[must_use]
fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\r', '\n']) {
        let mut out = String::with_capacity(field.len() + 4);
        out.push('"');
        for ch in field.chars() {
            if ch == '"' {
                out.push('"');
            }
            out.push(ch);
        }
        out.push('"');
        out
    } else {
        field.to_string()
    }
}

const fn status_csv_label(status: ProcessStatus) -> &'static str {
    match status {
        ProcessStatus::Running => "Running",
        ProcessStatus::Suspended => "Suspended",
        ProcessStatus::EfficiencyMode => "EfficiencyMode",
    }
}

/// Serializes `processes` + per-PID GPU utilization as UTF-8 BOM + RFC-4180 CSV
/// so spreadsheet tools (including Russian Excel) open Unicode names and paths cleanly.
#[must_use]
pub fn export_processes_csv(
    processes: &[ProcessInfo],
    per_process_gpu: &FxHashMap<u32, f32>,
) -> String {
    let mut out = String::with_capacity(processes.len() * 128 + 256);
    out.push('\u{FEFF}');
    out.push_str(
        "Name,DisplayName,PID,ParentPID,Status,Elevated,User,CPU_Pct,Memory_Bytes,Disk_Bps,GPU_Pct,Threads,Handles,ExePath\r\n",
    );

    for p in processes {
        let gpu = per_process_gpu.get(&p.pid).copied().unwrap_or(0.0);
        let elev = match p.is_elevated {
            Some(true) => "Yes",
            Some(false) => "No",
            None => "",
        };
        let user = p.username.as_deref().unwrap_or("");
        let exe_path = p
            .metadata
            .as_deref()
            .and_then(|m| m.exe_path.as_deref())
            .map(|ep| ep.display().to_string())
            .unwrap_or_default();

        let _ = write!(
            out,
            "{},{},{},{},{},{},{},{:.2},{},{},{:.2},{},{},{}\r\n",
            csv_escape(&p.name),
            csv_escape(p.display_name()),
            p.pid,
            p.parent_pid,
            status_csv_label(p.status),
            elev,
            csv_escape(user),
            p.cpu_percent,
            p.memory_private_bytes,
            p.disk_total_bytes_per_sec(),
            gpu,
            p.thread_count,
            p.handle_count,
            csv_escape(&exe_path),
        );
    }

    out
}

#[derive(Serialize)]
struct ProcessExportRecord<'a> {
    name: &'a str,
    display_name: &'a str,
    pid: u32,
    parent_pid: u32,
    status: &'static str,
    is_elevated: Option<bool>,
    user: Option<&'a str>,
    cpu_percent: f32,
    memory_private_bytes: u64,
    disk_bytes_per_sec: u64,
    gpu_percent: f32,
    thread_count: u32,
    handle_count: u32,
    exe_path: Option<String>,
}

/// Serializes `processes` + per-PID GPU utilization as formatted JSON.
pub fn export_processes_json(
    processes: &[ProcessInfo],
    per_process_gpu: &FxHashMap<u32, f32>,
) -> serde_json::Result<String> {
    let records: Vec<ProcessExportRecord<'_>> = processes
        .iter()
        .map(|p| ProcessExportRecord {
            name: &p.name,
            display_name: p.display_name(),
            pid: p.pid,
            parent_pid: p.parent_pid,
            status: status_csv_label(p.status),
            is_elevated: p.is_elevated,
            user: p.username.as_deref(),
            cpu_percent: p.cpu_percent,
            memory_private_bytes: p.memory_private_bytes,
            disk_bytes_per_sec: p.disk_total_bytes_per_sec(),
            gpu_percent: per_process_gpu.get(&p.pid).copied().unwrap_or(0.0),
            thread_count: p.thread_count,
            handle_count: p.handle_count,
            exe_path: p
                .metadata
                .as_deref()
                .and_then(|m| m.exe_path.as_deref())
                .map(|ep| ep.display().to_string()),
        })
        .collect();
    serde_json::to_string_pretty(&records)
}

/// Serializes Windows `services` as UTF-8 BOM + RFC-4180 CSV.
#[must_use]
pub fn export_services_csv(services: &[ServiceInfo]) -> String {
    let mut out = String::with_capacity(services.len() * 84 + 96);
    out.push('\u{FEFF}');
    out.push_str("Name,DisplayName,PID,State,StartType\r\n");

    for svc in services {
        let pid_str = svc.pid.map(|id| id.to_string()).unwrap_or_default();
        let state_str = format!("{:?}", svc.state);
        let start_str = format!("{:?}", svc.start_type);

        let _ = write!(
            out,
            "{},{},{},{},{}\r\n",
            csv_escape(&svc.name),
            csv_escape(&svc.display_name),
            pid_str,
            csv_escape(&state_str),
            csv_escape(&start_str),
        );
    }

    out
}

/// Serializes Windows `services` as formatted JSON.
pub fn export_services_json(services: &[ServiceInfo]) -> serde_json::Result<String> {
    serde_json::to_string_pretty(services)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;
    use sys_core::process::{ProcessCategory, ProcessMetadata};
    use sys_core::services::{ServiceStartType, ServiceState};

    #[test]
    fn process_csv_and_json_escape_quotes_commas_and_cyrillic() {
        let mut gpu = FxHashMap::default();
        gpu.insert(4242, 3.5);

        let procs = vec![ProcessInfo {
            pid: 4242,
            parent_pid: 100,
            create_time_100ns: 1,
            session_id: 1,
            name: "app.exe".to_string(),
            cpu_percent: 12.345,
            cpu_time_100ns: 0,
            memory_private_bytes: 1_048_576,
            memory_working_set_bytes: 1_048_576,
            memory_peak_working_set_bytes: 1_048_576,
            memory_commit_bytes: 1_048_576,
            page_fault_count: 0,
            disk_read_bytes_per_sec: 100,
            disk_write_bytes_per_sec: 200,
            disk_other_bytes_per_sec: 0,
            total_read_bytes: 0,
            total_write_bytes: 0,
            handle_count: 50,
            thread_count: 4,
            base_priority: 8,
            status: ProcessStatus::Running,
            has_visible_window: true,
            category: ProcessCategory::App,
            username: Some("ЗАКУР".to_string()),
            is_elevated: Some(true),
            metadata: Some(Arc::new(ProcessMetadata {
                exe_path: Some(PathBuf::from(r#"C:\Программы\"Test, Inc"\app.exe"#)),
                file_description: Some(r#"My "App", Edition"#.to_string()),
                ..ProcessMetadata::default()
            })),
        }];

        let csv = export_processes_csv(&procs, &gpu);
        assert!(csv.starts_with('\u{FEFF}'));
        assert!(csv.contains(r#""My ""App"", Edition""#));
        assert!(csv.contains(r#""C:\Программы\""Test, Inc""\app.exe""#));
        assert!(csv.contains(",Yes,ЗАКУР,12.35,1048576,300,3.50,4,50,"));

        let json = export_processes_json(&procs, &gpu).expect("serialize process json");
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid json");
        let arr = parsed.as_array().expect("json array");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["pid"], 4242);
        assert_eq!(arr[0]["is_elevated"], true);
    }

    #[test]
    fn services_csv_and_json_roundtrip() {
        let svcs = vec![ServiceInfo {
            name: "wuauserv".to_string(),
            display_name: "Windows Update, Service".to_string(),
            pid: Some(900),
            state: ServiceState::Running,
            start_type: ServiceStartType::Manual,
        }];

        let csv = export_services_csv(&svcs);
        assert!(csv.starts_with('\u{FEFF}'));
        assert!(csv.contains(r#""Windows Update, Service""#));

        let json = export_services_json(&svcs).expect("serialize service json");
        let decoded: Vec<ServiceInfo> = serde_json::from_str(&json).expect("deserialize services");
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].name, "wuauserv");

        assert_eq!(
            suggested_export_filename("processes", ExportFormat::Csv),
            "rustmgr-processes.csv"
        );
        assert_eq!(
            suggested_export_filename("services", ExportFormat::Json),
            "rustmgr-services.json"
        );
    }
}
