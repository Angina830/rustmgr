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
            status: 92.0,
            cpu: 74.0,
            memory: 90.0,
            disk: 90.0,
            gpu: 66.0,
            threads: 76.0,
        }
    }
}

impl ProcessColumnWidths {
    const MAX_NAME: f32 = 1200.0;
    const MAX_PID: f32 = 140.0;
    const MAX_STATUS: f32 = 180.0;
    const MAX_CPU: f32 = 160.0;
    const MAX_MEMORY: f32 = 200.0;
    const MAX_DISK: f32 = 220.0;
    const MAX_GPU: f32 = 160.0;
    const MAX_THREADS: f32 = 140.0;

    /// Minimum readable column widths per language so header labels + sort icons never clip.
    #[must_use]
    pub const fn min_widths(lang: Language) -> Self {
        match lang {
            Language::En => Self {
                name: 160.0,
                pid: 56.0,
                status: 72.0,
                cpu: 60.0,
                memory: 78.0,
                disk: 72.0,
                gpu: 58.0,
                threads: 72.0,
            },
            Language::Ru => Self {
                name: 160.0,
                pid: 56.0,
                status: 88.0,
                cpu: 60.0,
                memory: 80.0,
                disk: 72.0,
                gpu: 58.0,
                threads: 76.0,
            },
        }
    }

    /// Clamps every column width to safe ergonomic bounds for `lang`.
    pub fn clamp_for_language(&mut self, lang: Language) {
        let min = Self::min_widths(lang);
        self.name = self.name.clamp(min.name, Self::MAX_NAME);
        self.pid = self.pid.clamp(min.pid, Self::MAX_PID);
        self.status = self.status.clamp(min.status, Self::MAX_STATUS);
        self.cpu = self.cpu.clamp(min.cpu, Self::MAX_CPU);
        self.memory = self.memory.clamp(min.memory, Self::MAX_MEMORY);
        self.disk = self.disk.clamp(min.disk, Self::MAX_DISK);
        self.gpu = self.gpu.clamp(min.gpu, Self::MAX_GPU);
        self.threads = self.threads.clamp(min.threads, Self::MAX_THREADS);
    }

    /// Resolves effective rendered column widths proportionally to `table_avail_width`
    /// (excluding `scrollbar_gutter`), preserving readable header minimums in `lang`.
    #[must_use]
    pub fn resolve_for_width(
        mut self,
        vis: ProcessColumnVisibility,
        table_avail_width: f32,
        lang: Language,
        scrollbar_gutter: f32,
        compress_to_fit: bool,
    ) -> Self {
        self.clamp_for_language(lang);
        let min = Self::min_widths(lang);
        let content_avail = (table_avail_width - scrollbar_gutter).max(0.0);
        let cur_total = self.name + self.visible_fixed_sum(vis);

        if content_avail > cur_total + 0.5 {
            let surplus = content_avail - cur_total;
            let fixed_sum = self.visible_fixed_sum(vis);
            let name_target_share = if fixed_sum > 0.0 {
                surplus * 0.55
            } else {
                surplus
            };
            let new_name = (self.name + name_target_share).min(Self::MAX_NAME);
            let used_by_name = new_name - self.name;
            self.name = new_name;

            let remaining = (surplus - used_by_name).max(0.0);
            if remaining > 0.0 && fixed_sum > 0.0 {
                let mut distributed = 0.0_f32;
                let mut grow = |val: &mut f32, shown: bool, max_val: f32| {
                    if !shown {
                        return;
                    }
                    let share = remaining * (*val / fixed_sum);
                    let next = (*val + share).min(max_val);
                    distributed += next - *val;
                    *val = next;
                };
                grow(&mut self.pid, vis.pid, Self::MAX_PID);
                grow(&mut self.status, vis.status, Self::MAX_STATUS);
                grow(&mut self.cpu, vis.cpu, Self::MAX_CPU);
                grow(&mut self.memory, vis.memory, Self::MAX_MEMORY);
                grow(&mut self.disk, vis.disk, Self::MAX_DISK);
                grow(&mut self.gpu, vis.gpu, Self::MAX_GPU);
                grow(&mut self.threads, vis.threads, Self::MAX_THREADS);

                let leftover = (remaining - distributed).max(0.0);
                if leftover > 0.5 {
                    self.name = (self.name + leftover).min(Self::MAX_NAME);
                }
            }
        } else if compress_to_fit && content_avail + 0.5 < cur_total {
            let min_total = min.name + min.visible_fixed_sum(vis);
            let target = content_avail.max(min_total);
            let need_cut = (cur_total - target).max(0.0);
            let slack = |val: f32, m: f32, shown: bool| {
                if shown { (val - m).max(0.0) } else { 0.0 }
            };
            let total_slack = slack(self.name, min.name, true)
                + slack(self.pid, min.pid, vis.pid)
                + slack(self.status, min.status, vis.status)
                + slack(self.cpu, min.cpu, vis.cpu)
                + slack(self.memory, min.memory, vis.memory)
                + slack(self.disk, min.disk, vis.disk)
                + slack(self.gpu, min.gpu, vis.gpu)
                + slack(self.threads, min.threads, vis.threads);
            if total_slack > 0.5 && need_cut > 0.0 {
                let keep_ratio = (1.0 - (need_cut / total_slack)).clamp(0.0, 1.0);
                self.name = min.name + (self.name - min.name).max(0.0) * keep_ratio;
                let shrink = |val: &mut f32, m: f32, shown: bool| {
                    if shown {
                        *val = m + (*val - m).max(0.0) * keep_ratio;
                    }
                };
                shrink(&mut self.pid, min.pid, vis.pid);
                shrink(&mut self.status, min.status, vis.status);
                shrink(&mut self.cpu, min.cpu, vis.cpu);
                shrink(&mut self.memory, min.memory, vis.memory);
                shrink(&mut self.disk, min.disk, vis.disk);
                shrink(&mut self.gpu, min.gpu, vis.gpu);
                shrink(&mut self.threads, min.threads, vis.threads);
            }
        }

        // Round to integer logical pixels so headers, vertical dividers, and cells align crisply.
        self.name = self.name.floor();
        self.pid = self.pid.floor();
        self.status = self.status.floor();
        self.cpu = self.cpu.floor();
        self.memory = self.memory.floor();
        self.disk = self.disk.floor();
        self.gpu = self.gpu.floor();
        self.threads = self.threads.floor();
        self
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
    /// Whether `Processes` and compact `Performance` appear side-by-side when the window is wide enough.
    #[serde(default)]
    pub split_view: bool,
    /// User-customized Split View right pane width (in logical px), clamped to `300..=760`.
    #[serde(default)]
    pub split_pane_width: Option<u16>,
    /// User-customized resizable process table column widths.
    #[serde(default)]
    pub column_widths: ProcessColumnWidths,
    /// Whether the user manually resized process table columns (disables auto-compression).
    #[serde(default)]
    pub column_widths_customized: bool,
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
            split_view: false,
            split_pane_width: None,
            column_widths: ProcessColumnWidths::default(),
            column_widths_customized: false,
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
        prefs.column_widths.clamp_for_language(prefs.language);
        prefs.split_pane_width = prefs.split_pane_width.map(|w| w.clamp(300, 760));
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
