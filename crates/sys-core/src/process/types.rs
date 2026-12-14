//! Data structures for process snapshots, metadata, priorities, affinity, and status.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS,
    IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, REALTIME_PRIORITY_CLASS,
};

/// Globally unique process identity guarding against Windows PID reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessKey {
    pub pid: u32,
    pub create_time_100ns: i64,
}

/// Execution status of a process as displayed in Task Manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProcessStatus {
    Running,
    Suspended,
    EfficiencyMode,
}

/// High-level grouping category matching Windows Task Manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProcessCategory {
    App,
    Background,
    Windows,
}

/// Win32 process priority class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProcessPriority {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
    Realtime,
}

impl ProcessPriority {
    /// Converts to the corresponding Win32 `*_PRIORITY_CLASS` flag.
    #[must_use]
    pub const fn to_win32(self) -> u32 {
        match self {
            Self::Idle => IDLE_PRIORITY_CLASS,
            Self::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
            Self::Normal => NORMAL_PRIORITY_CLASS,
            Self::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
            Self::High => HIGH_PRIORITY_CLASS,
            Self::Realtime => REALTIME_PRIORITY_CLASS,
        }
    }

    /// Converts from a Win32 `GetPriorityClass` return value.
    #[must_use]
    pub const fn from_win32(raw: u32) -> Option<Self> {
        match raw {
            IDLE_PRIORITY_CLASS => Some(Self::Idle),
            BELOW_NORMAL_PRIORITY_CLASS => Some(Self::BelowNormal),
            NORMAL_PRIORITY_CLASS => Some(Self::Normal),
            ABOVE_NORMAL_PRIORITY_CLASS => Some(Self::AboveNormal),
            HIGH_PRIORITY_CLASS => Some(Self::High),
            REALTIME_PRIORITY_CLASS => Some(Self::Realtime),
            _ => None,
        }
    }
}

/// Process CPU affinity bitmask alongside the system's active processor bitmask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessAffinity {
    pub process_mask: usize,
    pub system_mask: usize,
}

/// GUI-agnostic RGBA8 icon bitmap extracted from an executable's shell icon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IconImage {
    pub width: u32,
    pub height: u32,
    /// Straight RGBA8 pixel buffer (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
}

impl IconImage {
    /// Deterministic 64-bit FNV-1a content hash used to deduplicate identical icons
    /// across executables and GPU texture atlases.
    #[must_use]
    pub fn content_hash(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for b in self
            .width
            .to_le_bytes()
            .into_iter()
            .chain(self.height.to_le_bytes())
        {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        for &b in &self.rgba {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash
    }
}

/// Cached, asynchronously resolved executable metadata shared across instances of the same image.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProcessMetadata {
    pub exe_path: Option<PathBuf>,
    pub file_description: Option<String>,
    pub company_name: Option<String>,
    pub product_name: Option<String>,
    pub file_version: Option<String>,
    /// Extracted RGBA8 small icon (omitted from JSON snapshots by default if large, or kept serializable).
    #[serde(skip)]
    pub icon: Option<Arc<IconImage>>,
}

/// Immutable per-process telemetry record captured in a single `NtQuerySystemInformation` pass.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent_pid: u32,
    pub create_time_100ns: i64,
    pub session_id: u32,
    pub name: Arc<str>,
    /// Normalized CPU usage across all logical cores (`0.0..=100.0`).
    pub cpu_percent: f32,
    /// Cumulative kernel + user CPU time in 100-nanosecond units.
    #[serde(default)]
    pub cpu_time_100ns: u64,
    /// Private working set / private committed bytes.
    pub memory_private_bytes: u64,
    /// Resident working set bytes.
    pub memory_working_set_bytes: u64,
    /// Peak working set bytes.
    pub memory_peak_working_set_bytes: u64,
    /// Committed virtual memory (pagefile usage) in bytes.
    pub memory_commit_bytes: u64,
    pub page_fault_count: u32,
    pub disk_read_bytes_per_sec: u64,
    pub disk_write_bytes_per_sec: u64,
    pub disk_other_bytes_per_sec: u64,
    pub total_read_bytes: u64,
    pub total_write_bytes: u64,
    pub handle_count: u32,
    pub thread_count: u32,
    pub base_priority: i32,
    pub status: ProcessStatus,
    pub has_visible_window: bool,
    pub category: ProcessCategory,
    /// Process owner account name (e.g. `"zakur"` or `"SYSTEM"`), resolved asynchronously.
    #[serde(default)]
    pub username: Option<Arc<str>>,
    /// Whether the process runs with an elevated (admin/SYSTEM) token, resolved asynchronously.
    #[serde(default)]
    pub is_elevated: Option<bool>,
    pub metadata: Option<Arc<ProcessMetadata>>,
}

impl ProcessInfo {
    /// Returns the PID + creation time unique key for this process.
    #[must_use]
    pub const fn key(&self) -> ProcessKey {
        ProcessKey {
            pid: self.pid,
            create_time_100ns: self.create_time_100ns,
        }
    }

    /// Total disk throughput (`read + write`) in bytes/sec.
    #[must_use]
    pub const fn disk_total_bytes_per_sec(&self) -> u64 {
        self.disk_read_bytes_per_sec
            .saturating_add(self.disk_write_bytes_per_sec)
    }

    /// Friendly display name: prefers `FileDescription` from version resources if non-empty,
    /// otherwise falls back to the image name.
    #[must_use]
    pub fn display_name(&self) -> &str {
        if let Some(meta) = &self.metadata
            && let Some(desc) = &meta.file_description
            && !desc.trim().is_empty()
        {
            return desc.as_str();
        }
        &self.name
    }
}
