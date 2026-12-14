use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sys_core::failover::default_crash_log_dir;

use crate::i18n::Language;

use super::*;

/// Persisted resizable column widths (in logical pixels) for the Processes table.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProcessColumnWidths {
    pub name: f32,
    pub pid: f32,
    pub status: f32,
    pub cpu: f32,
    pub memory: f32,
    pub disk: f32,
    pub gpu: f32,
    pub threads: f32,
}

impl Eq for ProcessColumnWidths {}

impl Default for ProcessColumnWidths {
    fn default() -> Self {
        Self {
            name: 300.0,
            pid: 64.0,
            status: 82.0,
            cpu: 74.0,
            memory: 90.0,
            disk: 90.0,
            gpu: 66.0,
            threads: 66.0,
        }
    }
}

impl ProcessColumnWidths {
    /// Clamps every column width to safe ergonomic bounds.
    pub fn clamp_all(&mut self) {
        self.name = self.name.clamp(140.0, 720.0);
        self.pid = self.pid.clamp(48.0, 140.0);
        self.status = self.status.clamp(60.0, 180.0);
        self.cpu = self.cpu.clamp(56.0, 160.0);
        self.memory = self.memory.clamp(68.0, 200.0);
        self.disk = self.disk.clamp(68.0, 220.0);
        self.gpu = self.gpu.clamp(52.0, 160.0);
        self.threads = self.threads.clamp(52.0, 140.0);
    }

    /// Total width of currently visible fixed numeric columns (excluding `name`).
    #[must_use]
    pub fn visible_fixed_sum(&self, vis: ProcessColumnVisibility) -> f32 {
        (if vis.pid { self.pid } else { 0.0 })
            + (if vis.status { self.status } else { 0.0 })
            + (if vis.cpu { self.cpu } else { 0.0 })
            + (if vis.memory { self.memory } else { 0.0 })
            + (if vis.disk { self.disk } else { 0.0 })
            + (if vis.gpu { self.gpu } else { 0.0 })
            + (if vis.threads { self.threads } else { 0.0 })
    }
}

/// Persisted visibility toggles for optional Processes table columns (`Name` is always shown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProcessColumnVisibility {
    #[serde(default = "default_true")]
    pub pid: bool,
    #[serde(default = "default_true")]
    pub status: bool,
    #[serde(default = "default_true")]
    pub cpu: bool,
    #[serde(default = "default_true")]
    pub memory: bool,
    #[serde(default = "default_true")]
    pub disk: bool,
    #[serde(default = "default_true")]
    pub gpu: bool,
    #[serde(default = "default_true")]
    pub threads: bool,
}

impl Default for ProcessColumnVisibility {
    fn default() -> Self {
        Self {
            pid: true,
            status: true,
            cpu: true,
            memory: true,
            disk: true,
            gpu: true,
            threads: true,
        }
    }
}

impl ProcessColumnVisibility {
    #[must_use]
    pub const fn all_visible(self) -> bool {
        self.pid && self.status && self.cpu && self.memory && self.disk && self.gpu && self.threads
    }
}

/// Persisted window position, size, and maximized state (in logical pixels).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedWindowGeometry {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

impl Default for SavedWindowGeometry {
    fn default() -> Self {
        Self {
            x: 80.0,
            y: 60.0,
            width: 1260.0,
            height: 800.0,
            maximized: false,
        }
    }
}

impl Eq for SavedWindowGeometry {}

/// Clamps saved window bounds against active display rectangles `(x, y, width, height)`
/// so a disconnected secondary monitor never strands the window off-screen.
#[must_use]
pub fn clamp_window_geometry(
    saved: SavedWindowGeometry,
    displays: &[(f32, f32, f32, f32)],
) -> SavedWindowGeometry {
    const MIN_W: f32 = 860.0;
    const MIN_H: f32 = 460.0;
    const DEFAULT_W: f32 = 1260.0;
    const DEFAULT_H: f32 = 800.0;

    let finite = saved.x.is_finite()
        && saved.y.is_finite()
        && saved.width.is_finite()
        && saved.height.is_finite();

    if displays.is_empty() {
        return SavedWindowGeometry {
            x: if finite { saved.x } else { 80.0 },
            y: if finite { saved.y } else { 60.0 },
            width: if finite {
                saved.width.max(MIN_W)
            } else {
                DEFAULT_W
            },
            height: if finite {
                saved.height.max(MIN_H)
            } else {
                DEFAULT_H
            },
            maximized: saved.maximized,
        };
    }

    let width = if finite {
        saved.width.max(MIN_W)
    } else {
        DEFAULT_W
    };
    let height = if finite {
        saved.height.max(MIN_H)
    } else {
        DEFAULT_H
    };

    if finite {
        // Accept any display where at least 120x60px is visible and the top titlebar is reachable.
        for &(dx, dy, dw, dh) in displays {
            let w = width.min(dw.max(MIN_W));
            let h = height.min(dh.max(MIN_H));
            let overlap_x = (saved.x + w).min(dx + dw) - saved.x.max(dx);
            let overlap_y = (saved.y + h).min(dy + dh) - saved.y.max(dy);
            let titlebar_visible = saved.y >= dy - 8.0 && saved.y <= dy + dh - 40.0;
            if overlap_x >= 120.0 && overlap_y >= 60.0 && titlebar_visible {
                return SavedWindowGeometry {
                    x: saved.x.clamp(dx - (w - 120.0), dx + dw - 120.0),
                    y: saved.y.clamp(dy, (dy + dh - 60.0).max(dy)),
                    width: w,
                    height: h,
                    maximized: saved.maximized,
                };
            }
        }
    }

    // Fallback: center cleanly on the primary display.
    let (dx, dy, dw, dh) = displays[0];
    let w = width.min(dw.max(MIN_W));
    let h = height.min(dh.max(MIN_H));
    SavedWindowGeometry {
        x: dx + ((dw - w) * 0.5).max(0.0),
        y: dy + ((dh - h) * 0.5).max(0.0),
        width: w,
        height: h,
        maximized: saved.maximized,
    }
}

pub(super) fn default_true() -> bool {
    true
}

/// Persisted user preferences saved to `%LOCALAPPDATA%\rustmgr\preferences.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppPreferences {
    pub theme: ThemeId,
    /// UI language (English / Russian).
    #[serde(default)]
    pub language: Language,
    /// Update interval in milliseconds (default 1000ms).
    pub poll_interval_ms: u64,
    /// Whether the left navigation sidebar starts collapsed to icon rail mode.
    #[serde(default)]
    pub sidebar_collapsed: bool,
    /// Whether the right-side process inspector drawer opens when a process is selected.
    #[serde(default = "default_true")]
    pub show_process_inspector: bool,
    /// Keep the selected process row anchored in place during live metric updates (enabled by default).
    #[serde(default = "default_true")]
    pub keep_selected_in_place: bool,
    /// Separate processes into Apps / Background / Windows category sections.
    #[serde(default = "default_true")]
    pub group_by_type: bool,
    /// Pin window above other desktop windows (`HWND_TOPMOST`).
    #[serde(default)]
    pub always_on_top: bool,
    /// Compact "Less details" mode showing only running windowed apps.
    #[serde(default)]
    pub less_details: bool,
    /// Pace Performance graphs to 1 FPS (1000ms) with snapped updates to save CPU/GPU power.
    #[serde(default)]
    pub eco_charts_1fps: bool,
    /// Display a persistent system tray icon with live CPU/RAM/GPU tooltip.
    #[serde(default = "default_true")]
    pub show_tray_icon: bool,
    /// Hide window to the system tray instead of taskbar when minimized.
    #[serde(default)]
    pub minimize_to_tray: bool,
    /// Briefly highlight newly spawned and exited process rows (Process Hacker style).
    #[serde(default = "default_true")]
    pub highlight_process_lifecycle: bool,
    /// Remember window geometry, maximized state, active tab, and process view mode across launches.
    #[serde(default = "default_true")]
    pub remember_window_geometry: bool,
    /// Last saved window geometry.
    #[serde(default)]
    pub window_geometry: Option<SavedWindowGeometry>,
    /// Last active workspace tab slug (`"processes"`, `"performance"`, ...).
    #[serde(default)]
    pub last_tab_slug: Option<String>,
    /// Last active process view mode (`"grouped"`, `"flat"`, `"tree"`).
    #[serde(default)]
    pub last_view_mode: Option<String>,
    /// User-customized resizable process table column widths.
    #[serde(default)]
    pub column_widths: ProcessColumnWidths,
    /// Optional column visibility toggles for the Processes table.
    #[serde(default)]
    pub visible_columns: ProcessColumnVisibility,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            theme: ThemeId::default(),
            language: Language::default(),
            poll_interval_ms: 1_000,
            sidebar_collapsed: false,
            show_process_inspector: true,
            keep_selected_in_place: true,
            group_by_type: true,
            always_on_top: false,
            less_details: false,
            eco_charts_1fps: false,
            show_tray_icon: true,
            minimize_to_tray: false,
            highlight_process_lifecycle: true,
            remember_window_geometry: true,
            window_geometry: None,
            last_tab_slug: None,
            last_view_mode: None,
            column_widths: ProcessColumnWidths::default(),
            visible_columns: ProcessColumnVisibility::default(),
        }
    }
}

impl AppPreferences {
    /// Default preferences file path inside `%LOCALAPPDATA%\rustmgr`.
    #[must_use]
    pub fn default_path() -> PathBuf {
        default_crash_log_dir().join("preferences.json")
    }

    /// Loads preferences from disk, stripping any UTF-8 BOM and returning [`Self::default`] on error.
    #[must_use]
    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let cleaned = raw.trim_start_matches('\u{FEFF}');
        let mut prefs: Self = serde_json::from_str(cleaned).unwrap_or_default();
        prefs.column_widths.clamp_all();
        prefs
    }

    /// Loads preferences from the default per-user path.
    #[must_use]
    pub fn load() -> Self {
        Self::load_from(&Self::default_path())
    }

    /// Persists preferences atomically to `path` via write-then-replace.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp_name = format!(
            ".{}.{}.tmp",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("preferences.json"),
            std::process::id()
        );
        let tmp_path = path.with_file_name(tmp_name);
        fs::write(&tmp_path, &json)?;
        if fs::rename(&tmp_path, path).is_err() {
            fs::write(path, &json)?;
            let _ = fs::remove_file(&tmp_path);
        }
        Ok(())
    }

    /// Best-effort save to the default per-user path.
    pub fn save(&self) {
        let _ = self.save_to(&Self::default_path());
    }
}
