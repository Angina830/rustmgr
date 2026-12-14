//! Multi-theme visual system: **Strict UI (Antigravity)** and refreshed
//! **Windows Task Manager+**, each crafted in both Dark and Light modes,
//! synchronized directly into `gpui_component::Theme` and persisted to JSON.

use std::fs;
use std::path::{Path, PathBuf};

use gpui::{
    App, Background, BoxShadow, Hsla, Pixels, WindowBackgroundAppearance, hsla, point, px, rgb,
    rgba,
};
use gpui_component::Theme as ComponentTheme;
use gpui_component::ThemeMode;
use gpui_component::scroll::ScrollbarShow;
use serde::{Deserialize, Deserializer, Serialize};
use sys_core::failover::default_crash_log_dir;

use crate::assets::{MONO_FONT_FAMILY, UI_FONT_FAMILY};
use crate::i18n::{Language, tr};

/// High-level visual aesthetic selectable live by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Default)]
pub enum ThemeStyle {
    /// Strict precision engineering UI inspired by Antigravity: neutral obsidian/paper
    /// surfaces, crisp 1px borders, flat discipline, restrained cobalt accent, high density.
    #[default]
    Antigravity,
    /// Refreshed Windows 11 Fluent Task Manager: calm neutral surfaces, warm amber-orange
    /// process heat cells, left accent nav indicator, classic telemetry chart hues.
    TaskManager,
}

impl<'de> Deserialize<'de> for ThemeStyle {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.as_str() {
            "TaskManager" => Self::TaskManager,
            // Legacy `"LiquidGlass"` or any unknown value migrates cleanly to `Antigravity`.
            _ => Self::Antigravity,
        })
    }
}

impl ThemeStyle {
    /// All visual styles in display order.
    pub const ALL: [Self; 2] = [Self::Antigravity, Self::TaskManager];

    /// Localized style name shown in Settings and notifications.
    #[must_use]
    pub const fn label_i18n(self, lang: Language) -> &'static str {
        let s = tr(lang);
        match self {
            Self::Antigravity => s.theme_strict_label,
            Self::TaskManager => s.theme_taskmgr_label,
        }
    }

    /// Localized 1-line description for the Settings theme selector cards.
    #[must_use]
    pub const fn description_i18n(self, lang: Language) -> &'static str {
        let s = tr(lang);
        match self {
            Self::Antigravity => s.theme_strict_desc,
            Self::TaskManager => s.theme_taskmgr_desc,
        }
    }
}

/// Light / Dark polarity orthogonal to [`ThemeStyle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ColorMode {
    #[default]
    Dark,
    Light,
}

impl ColorMode {
    #[must_use]
    pub const fn toggle(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }
}

/// Complete persisted UI theme selection (`style` x `mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ThemeId {
    pub style: ThemeStyle,
    pub mode: ColorMode,
}

impl Default for ThemeId {
    fn default() -> Self {
        Self {
            style: ThemeStyle::Antigravity,
            mode: ColorMode::Dark,
        }
    }
}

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

fn default_true() -> bool {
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

/// Complete design-token palette driving surfaces, typography, telemetry series,
/// and `gpui_component::Theme` synchronization across all 4 themes.
#[derive(Clone, Debug)]
pub struct ThemePalette {
    pub id: ThemeId,
    pub window_background: WindowBackgroundAppearance,

    // Core surface stack
    pub canvas_bg: Hsla,
    pub titlebar_bg: Hsla,
    pub sidebar_bg: Hsla,
    pub panel_bg: Hsla,
    pub surface_bg: Hsla,
    pub elevated_bg: Hsla,
    pub input_bg: Hsla,
    pub header_bg: Hsla,
    pub row_alt_bg: Hsla,
    pub row_hover_bg: Hsla,
    pub row_selected_bg: Hsla,
    pub popover_bg: Hsla,

    // Hairline borders & rules
    pub border_subtle: Hsla,
    pub border_strong: Hsla,
    pub divider: Hsla,

    // Typography inks
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub text_on_accent: Hsla,

    // Interactive accent
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub accent_hover: Hsla,
    pub accent_border: Hsla,

    // Semantic statuses
    pub success: Hsla,
    pub warning: Hsla,
    pub warning_soft: Hsla,
    pub danger: Hsla,
    pub eco: Hsla,
    pub eco_soft: Hsla,

    // Subsystem telemetry chart series colors
    pub chart_cpu: Hsla,
    pub chart_cpu_kernel: Hsla,
    pub chart_memory: Hsla,
    pub chart_disk: Hsla,
    pub chart_disk_secondary: Hsla,
    pub chart_network_rx: Hsla,
    pub chart_network_tx: Hsla,
    pub chart_gpu: Hsla,
    pub chart_grid: Hsla,
    pub chart_bg: Hsla,

    // Structural geometry differentiating the 2 design languages
    pub radius_surface: Pixels,
    pub radius_control: Pixels,
    pub radius_badge: Pixels,
    pub row_height: Pixels,
    pub use_heat_map_cells: bool,
    pub use_left_nav_pill: bool,
    pub surface_shadow: Vec<BoxShadow>,
    pub font_ui: &'static str,
    pub font_mono: &'static str,
}

impl ThemePalette {
    /// Builds the full design-token palette for any [`ThemeId`].
    #[must_use]
    pub fn for_theme(id: ThemeId) -> Self {
        match (id.style, id.mode) {
            (ThemeStyle::Antigravity, ColorMode::Dark) => Self::antigravity_dark(id),
            (ThemeStyle::Antigravity, ColorMode::Light) => Self::antigravity_light(id),
            (ThemeStyle::TaskManager, ColorMode::Dark) => Self::task_manager_dark(id),
            (ThemeStyle::TaskManager, ColorMode::Light) => Self::task_manager_light(id),
        }
    }

    /// Synchronizes every `gpui_component::Theme` token so native GPUI components match seamlessly.
    pub fn apply_to_gpui_theme(&self, cx: &mut App) {
        let theme = ComponentTheme::global_mut(cx);
        theme.mode = match self.id.mode {
            ColorMode::Dark => ThemeMode::Dark,
            ColorMode::Light => ThemeMode::Light,
        };
        theme.font_family = self.font_ui.into();
        theme.mono_font_family = self.font_mono.into();
        theme.font_size = px(14.0);
        theme.mono_font_size = px(12.5);
        theme.radius = self.radius_control;
        theme.radius_lg = self.radius_surface;
        theme.shadow = !self.surface_shadow.is_empty();
        theme.scrollbar_show = ScrollbarShow::Hover;

        let c = &mut theme.colors;
        c.background = self.canvas_bg;
        c.foreground = self.text_primary;
        c.border = self.border_subtle;
        c.input = self.border_strong;
        c.ring = self.accent;
        c.caret = self.accent;
        c.selection = self.accent.alpha(0.28);

        c.muted = self.elevated_bg;
        c.muted_foreground = self.text_muted;

        c.primary = self.accent;
        c.primary_hover = self.accent_hover;
        c.primary_active = self.accent.alpha(0.85);
        c.primary_foreground = self.text_on_accent;

        c.secondary = self.elevated_bg;
        c.secondary_hover = self.row_hover_bg;
        c.secondary_active = self.row_selected_bg;
        c.secondary_foreground = self.text_primary;

        c.accent = self.row_hover_bg;
        c.accent_foreground = self.text_primary;

        c.danger = self.danger;
        c.danger_hover = self.danger.alpha(0.88);
        c.danger_active = self.danger.alpha(0.76);
        c.danger_foreground = rgb(0xFFFFFF).into();

        c.success = self.success;
        c.success_hover = self.success.alpha(0.88);
        c.success_active = self.success.alpha(0.76);
        c.success_foreground = rgb(0xFFFFFF).into();

        c.warning = self.warning;
        c.warning_hover = self.warning.alpha(0.88);
        c.warning_active = self.warning.alpha(0.76);
        c.warning_foreground = rgb(0x111111).into();

        c.info = self.accent;
        c.info_hover = self.accent_hover;
        c.info_active = self.accent.alpha(0.85);
        c.info_foreground = self.text_on_accent;

        c.title_bar = self.titlebar_bg;
        c.title_bar_border = self.border_subtle;

        c.sidebar = self.sidebar_bg;
        c.sidebar_foreground = self.text_secondary;
        c.sidebar_border = self.border_subtle;
        c.sidebar_accent = self.accent_soft;
        c.sidebar_accent_foreground = self.text_primary;
        c.sidebar_primary = self.accent;
        c.sidebar_primary_foreground = self.text_on_accent;

        c.popover = self.popover_bg;
        c.popover_foreground = self.text_primary;
        c.group_box = self.surface_bg;
        c.group_box_foreground = self.text_primary;

        c.tab_bar = self.header_bg;
        c.tab_bar_segmented = self.input_bg;
        c.tab = gpui::transparent_black();
        c.tab_foreground = self.text_secondary;
        c.tab_active = self.elevated_bg;
        c.tab_active_foreground = self.text_primary;

        c.list = self.panel_bg;
        c.list_even = self.row_alt_bg;
        c.list_hover = self.row_hover_bg;
        c.list_active = self.row_selected_bg;
        c.list_active_border = self.accent_border;
        c.list_head = self.header_bg;

        c.table = self.panel_bg;
        c.table_even = self.row_alt_bg;
        c.table_hover = self.row_hover_bg;
        c.table_active = self.row_selected_bg;
        c.table_active_border = self.accent_border;
        c.table_head = self.header_bg;
        c.table_head_foreground = self.text_secondary;
        c.table_row_border = self.divider;

        c.scrollbar = gpui::transparent_black();
        c.scrollbar_thumb = self.border_strong.alpha(0.65);
        c.scrollbar_thumb_hover = self.text_muted.alpha(0.85);

        c.switch = self.border_strong;
        c.switch_thumb = rgb(0xFFFFFF).into();
        c.progress_bar = self.accent;
        c.overlay = match self.id.mode {
            ColorMode::Dark => hsla(0.0, 0.0, 0.0, 0.52),
            ColorMode::Light => hsla(0.0, 0.0, 0.0, 0.28),
        };

        c.chart_1 = self.chart_cpu;
        c.chart_2 = self.chart_memory;
        c.chart_3 = self.chart_disk;
        c.chart_4 = self.chart_network_rx;
        c.chart_5 = self.chart_gpu;
    }

    /// Background brush for elevated surfaces.
    #[must_use]
    pub fn surface_brush(&self) -> Background {
        self.surface_bg.into()
    }

    /// Subtle heat-map fill for numeric process table cells (rich warm amber/orange in
    /// Task Manager+, quiet semantic tint in Strict UI).
    #[must_use]
    pub fn heat_cell_bg(&self, ratio: f32) -> Option<Hsla> {
        let r = ratio.clamp(0.0, 1.0);
        if r < 0.03 {
            return None;
        }
        if self.use_heat_map_cells {
            if self.id.mode == ColorMode::Dark {
                let alpha = 0.08 + r * 0.30;
                let hue = 0.108 - r * 0.052;
                Some(hsla(hue, 0.86, 0.50, alpha))
            } else {
                let alpha = 0.12 + r * 0.38;
                let hue = 0.122 - r * 0.058;
                Some(hsla(hue, 0.92, 0.56, alpha))
            }
        } else {
            let base = if r > 0.70 {
                self.danger
            } else if r > 0.35 {
                self.warning
            } else {
                self.accent
            };
            let alpha = 0.04 + r * 0.12;
            Some(base.alpha(alpha))
        }
    }

    fn antigravity_dark(id: ThemeId) -> Self {
        Self {
            id,
            window_background: WindowBackgroundAppearance::Opaque,

            canvas_bg: rgb(0x111113).into(),
            titlebar_bg: rgb(0x141416).into(),
            sidebar_bg: rgb(0x161618).into(),
            panel_bg: rgb(0x111113).into(),
            surface_bg: rgb(0x18181B).into(),
            elevated_bg: rgb(0x222226).into(),
            input_bg: rgb(0x18181B).into(),
            header_bg: rgb(0x161619).into(),
            row_alt_bg: rgb(0x141417).into(),
            row_hover_bg: rgb(0x1F1F23).into(),
            row_selected_bg: rgba(0x3B82F622).into(),
            popover_bg: rgb(0x1C1C20).into(),

            border_subtle: rgb(0x252529).into(),
            border_strong: rgb(0x36363C).into(),
            divider: rgb(0x222226).into(),

            text_primary: rgb(0xECECEF).into(),
            text_secondary: rgb(0xA1A1AA).into(),
            text_muted: rgb(0x71717A).into(),
            text_on_accent: rgb(0xFFFFFF).into(),

            accent: rgb(0x3B82F6).into(),
            accent_soft: rgba(0x3B82F61C).into(),
            accent_hover: rgb(0x60A5FA).into(),
            accent_border: rgba(0x3B82F655).into(),

            success: rgb(0x22C55E).into(),
            warning: rgb(0xEAB308).into(),
            warning_soft: rgba(0xEAB3081C).into(),
            danger: rgb(0xEF4444).into(),
            eco: rgb(0x22C55E).into(),
            eco_soft: rgba(0x22C55E1A).into(),

            chart_cpu: rgb(0x3B82F6).into(),
            chart_cpu_kernel: rgb(0xF43F5E).into(),
            chart_memory: rgb(0xA855F7).into(),
            chart_disk: rgb(0x10B981).into(),
            chart_disk_secondary: rgb(0xF59E0B).into(),
            chart_network_rx: rgb(0x06B6D4).into(),
            chart_network_tx: rgb(0xF97316).into(),
            chart_gpu: rgb(0x6366F1).into(),
            chart_grid: rgba(0xFFFFFF0D).into(),
            chart_bg: rgb(0x141417).into(),

            radius_surface: px(6.0),
            radius_control: px(5.0),
            radius_badge: px(4.0),
            row_height: px(28.0),
            use_heat_map_cells: false,
            use_left_nav_pill: false,
            surface_shadow: Vec::new(),
            font_ui: UI_FONT_FAMILY,
            font_mono: MONO_FONT_FAMILY,
        }
    }

    fn antigravity_light(id: ThemeId) -> Self {
        Self {
            id,
            window_background: WindowBackgroundAppearance::Opaque,

            canvas_bg: rgb(0xFFFFFF).into(),
            titlebar_bg: rgb(0xF8F8FA).into(),
            sidebar_bg: rgb(0xF8F8FA).into(),
            panel_bg: rgb(0xFFFFFF).into(),
            surface_bg: rgb(0xFAFAFB).into(),
            elevated_bg: rgb(0xF1F1F4).into(),
            input_bg: rgb(0xF4F4F6).into(),
            header_bg: rgb(0xFAFAFB).into(),
            row_alt_bg: rgb(0xFCFCFD).into(),
            row_hover_bg: rgb(0xF3F4F6).into(),
            row_selected_bg: rgba(0x2563EB14).into(),
            popover_bg: rgb(0xFFFFFF).into(),

            border_subtle: rgb(0xE4E4E7).into(),
            border_strong: rgb(0xD4D4D8).into(),
            divider: rgb(0xECECEF).into(),

            text_primary: rgb(0x18181B).into(),
            text_secondary: rgb(0x52525B).into(),
            text_muted: rgb(0x71717A).into(),
            text_on_accent: rgb(0xFFFFFF).into(),

            accent: rgb(0x2563EB).into(),
            accent_soft: rgba(0x2563EB14).into(),
            accent_hover: rgb(0x1D4ED8).into(),
            accent_border: rgba(0x2563EB44).into(),

            success: rgb(0x16A34A).into(),
            warning: rgb(0xCA8A04).into(),
            warning_soft: rgba(0xCA8A0418).into(),
            danger: rgb(0xDC2626).into(),
            eco: rgb(0x15803D).into(),
            eco_soft: rgba(0x15803D16).into(),

            chart_cpu: rgb(0x2563EB).into(),
            chart_cpu_kernel: rgb(0xDC2626).into(),
            chart_memory: rgb(0x7C3AED).into(),
            chart_disk: rgb(0x059669).into(),
            chart_disk_secondary: rgb(0xD97706).into(),
            chart_network_rx: rgb(0x0D9488).into(),
            chart_network_tx: rgb(0xEA580C).into(),
            chart_gpu: rgb(0x4F46E5).into(),
            chart_grid: rgba(0x18181B0F).into(),
            chart_bg: rgb(0xFAFAFC).into(),

            radius_surface: px(6.0),
            radius_control: px(5.0),
            radius_badge: px(4.0),
            row_height: px(28.0),
            use_heat_map_cells: false,
            use_left_nav_pill: false,
            surface_shadow: Vec::new(),
            font_ui: UI_FONT_FAMILY,
            font_mono: MONO_FONT_FAMILY,
        }
    }

    fn task_manager_dark(id: ThemeId) -> Self {
        Self {
            id,
            window_background: WindowBackgroundAppearance::Opaque,

            canvas_bg: rgb(0x202020).into(),
            titlebar_bg: rgb(0x202020).into(),
            sidebar_bg: rgb(0x202020).into(),
            panel_bg: rgb(0x272727).into(),
            surface_bg: rgb(0x2C2C2C).into(),
            elevated_bg: rgb(0x343434).into(),
            input_bg: rgb(0x2D2D2D).into(),
            header_bg: rgb(0x282828).into(),
            row_alt_bg: rgb(0x292929).into(),
            row_hover_bg: rgb(0x333333).into(),
            row_selected_bg: rgba(0x60CDFF22).into(),
            popover_bg: rgb(0x2C2C2C).into(),

            border_subtle: rgb(0x353535).into(),
            border_strong: rgb(0x474747).into(),
            divider: rgb(0x323232).into(),

            text_primary: rgb(0xF5F5F5).into(),
            text_secondary: rgb(0xC2C2C2).into(),
            text_muted: rgb(0x8E8E8E).into(),
            text_on_accent: rgb(0x000000).into(),

            accent: rgb(0x60CDFF).into(),
            accent_soft: rgba(0x60CDFF1F).into(),
            accent_hover: rgb(0x7CD7FF).into(),
            accent_border: rgba(0x60CDFF58).into(),

            success: rgb(0x6CCB5F).into(),
            warning: rgb(0xFCE100).into(),
            warning_soft: rgba(0xFCE1001E).into(),
            danger: rgb(0xFF99A4).into(),
            eco: rgb(0x6CCB5F).into(),
            eco_soft: rgba(0x6CCB5F20).into(),

            chart_cpu: rgb(0x35A7FF).into(),
            chart_cpu_kernel: rgb(0xFF6B6B).into(),
            chart_memory: rgb(0xC084FC).into(),
            chart_disk: rgb(0x4ADE80).into(),
            chart_disk_secondary: rgb(0xFACC15).into(),
            chart_network_rx: rgb(0xF59E0B).into(),
            chart_network_tx: rgb(0xFB7185).into(),
            chart_gpu: rgb(0x60A5FA).into(),
            chart_grid: rgba(0xFFFFFF12).into(),
            chart_bg: rgb(0x232323).into(),

            radius_surface: px(8.0),
            radius_control: px(5.0),
            radius_badge: px(4.0),
            row_height: px(30.0),
            use_heat_map_cells: true,
            use_left_nav_pill: true,
            surface_shadow: vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, 0.22),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(8.0),
                spread_radius: px(0.0),
            }],
            font_ui: UI_FONT_FAMILY,
            font_mono: MONO_FONT_FAMILY,
        }
    }

    fn task_manager_light(id: ThemeId) -> Self {
        Self {
            id,
            window_background: WindowBackgroundAppearance::Opaque,

            canvas_bg: rgb(0xF3F3F3).into(),
            titlebar_bg: rgb(0xF3F3F3).into(),
            sidebar_bg: rgb(0xF3F3F3).into(),
            panel_bg: rgb(0xFBFBFB).into(),
            surface_bg: rgb(0xFFFFFF).into(),
            elevated_bg: rgb(0xF5F5F5).into(),
            input_bg: rgb(0xFFFFFF).into(),
            header_bg: rgb(0xF7F7F7).into(),
            row_alt_bg: rgb(0xFAFAFA).into(),
            row_hover_bg: rgb(0xEFEFEF).into(),
            row_selected_bg: rgba(0x0067C018).into(),
            popover_bg: rgb(0xFCFCFC).into(),

            border_subtle: rgb(0xE5E5E5).into(),
            border_strong: rgb(0xCCCCCC).into(),
            divider: rgb(0xE8E8E8).into(),

            text_primary: rgb(0x1A1A1A).into(),
            text_secondary: rgb(0x525252).into(),
            text_muted: rgb(0x767676).into(),
            text_on_accent: rgb(0xFFFFFF).into(),

            accent: rgb(0x0067C0).into(),
            accent_soft: rgba(0x0067C014).into(),
            accent_hover: rgb(0x005A9E).into(),
            accent_border: rgba(0x0067C044).into(),

            success: rgb(0x0F7B0F).into(),
            warning: rgb(0x9D5D00).into(),
            warning_soft: rgba(0x9D5D001A).into(),
            danger: rgb(0xC42B1C).into(),
            eco: rgb(0x0F7B0F).into(),
            eco_soft: rgba(0x0F7B0F18).into(),

            chart_cpu: rgb(0x117DBB).into(),
            chart_cpu_kernel: rgb(0xC42B1C).into(),
            chart_memory: rgb(0x8B12AE).into(),
            chart_disk: rgb(0x107C10).into(),
            chart_disk_secondary: rgb(0xCA5010).into(),
            chart_network_rx: rgb(0xA74F01).into(),
            chart_network_tx: rgb(0xC42B1C).into(),
            chart_gpu: rgb(0x117DBB).into(),
            chart_grid: rgba(0x00000012).into(),
            chart_bg: rgb(0xFFFFFF).into(),

            radius_surface: px(8.0),
            radius_control: px(5.0),
            radius_badge: px(4.0),
            row_height: px(30.0),
            use_heat_map_cells: true,
            use_left_nav_pill: true,
            surface_shadow: vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, 0.06),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(6.0),
                spread_radius: px(0.0),
            }],
            font_ui: UI_FONT_FAMILY,
            font_mono: MONO_FONT_FAMILY,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_four_theme_combinations_build_distinct_opaque_palettes() {
        let mut palettes = Vec::new();
        for style in ThemeStyle::ALL {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let id = ThemeId { style, mode };
                let p = ThemePalette::for_theme(id);
                assert_eq!(p.id, id);
                assert_eq!(p.window_background, WindowBackgroundAppearance::Opaque);
                assert_eq!(p.use_heat_map_cells, style == ThemeStyle::TaskManager);
                palettes.push(p);
            }
        }
        assert_eq!(palettes.len(), 4);
        for i in 0..palettes.len() {
            for j in (i + 1)..palettes.len() {
                assert_ne!(
                    palettes[i].canvas_bg, palettes[j].canvas_bg,
                    "themes {:?} and {:?} should have distinct canvas surfaces",
                    palettes[i].id, palettes[j].id
                );
            }
        }
    }

    #[test]
    fn preferences_roundtrip_migrates_removed_liquid_glass_and_handles_corrupt_json() {
        let dir = std::env::temp_dir().join(format!("rustmgr_prefs_test_{}", std::process::id()));
        let path = dir.join("preferences.json");
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(AppPreferences::load_from(&path), AppPreferences::default());
        assert!(AppPreferences::default().keep_selected_in_place);
        assert!(AppPreferences::default().group_by_type);
        assert!(!AppPreferences::default().eco_charts_1fps);

        let custom = AppPreferences {
            theme: ThemeId {
                style: ThemeStyle::TaskManager,
                mode: ColorMode::Light,
            },
            language: Language::Ru,
            poll_interval_ms: 500,
            sidebar_collapsed: true,
            show_process_inspector: false,
            keep_selected_in_place: false,
            group_by_type: false,
            always_on_top: true,
            less_details: true,
            eco_charts_1fps: true,
            show_tray_icon: false,
            minimize_to_tray: true,
            highlight_process_lifecycle: false,
            remember_window_geometry: false,
            window_geometry: Some(SavedWindowGeometry {
                x: 100.0,
                y: 80.0,
                width: 1180.0,
                height: 760.0,
                maximized: true,
            }),
            last_tab_slug: Some("performance".to_string()),
            last_view_mode: Some("tree".to_string()),
            column_widths: ProcessColumnWidths {
                name: 340.0,
                ..ProcessColumnWidths::default()
            },
            visible_columns: ProcessColumnVisibility {
                threads: false,
                ..ProcessColumnVisibility::default()
            },
        };
        custom.save_to(&path).expect("save preferences");
        assert_eq!(AppPreferences::load_from(&path), custom);

        // Legacy JSON referencing removed `"LiquidGlass"` migrates cleanly to `Antigravity`
        // with all new QoL fields receiving safe defaults.
        let legacy = r#"{"theme":{"style":"LiquidGlass","mode":"Dark"},"poll_interval_ms":2000}"#;
        fs::write(&path, legacy).expect("write legacy json");
        let loaded = AppPreferences::load_from(&path);
        assert_eq!(loaded.theme.style, ThemeStyle::Antigravity);
        assert_eq!(loaded.poll_interval_ms, 2000);
        assert!(loaded.keep_selected_in_place);
        assert!(loaded.group_by_type);
        assert!(loaded.show_process_inspector);
        assert!(loaded.show_tray_icon);
        assert!(!loaded.minimize_to_tray);
        assert!(loaded.highlight_process_lifecycle);
        assert!(loaded.remember_window_geometry);
        assert_eq!(loaded.visible_columns, ProcessColumnVisibility::default());
        assert!(!loaded.eco_charts_1fps);

        let with_bom = format!("\u{FEFF}{}", serde_json::to_string(&custom).unwrap());
        fs::write(&path, with_bom).expect("write bom json");
        assert_eq!(AppPreferences::load_from(&path), custom);

        fs::write(&path, "{not valid json").expect("write corrupt json");
        assert_eq!(AppPreferences::load_from(&path), AppPreferences::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_geometry_clamping_and_visible_column_widths_behave_safely() {
        let displays = [(0.0, 0.0, 1920.0, 1080.0)];

        // Valid bounds stay intact (subject to minimum sizes).
        let ok = clamp_window_geometry(
            SavedWindowGeometry {
                x: 150.0,
                y: 90.0,
                width: 1100.0,
                height: 700.0,
                maximized: false,
            },
            &displays,
        );
        assert_eq!(ok.x, 150.0);
        assert_eq!(ok.width, 1100.0);

        // Off-screen monitor coordinates snap cleanly back onto the primary display.
        let offscreen = clamp_window_geometry(
            SavedWindowGeometry {
                x: 3200.0,
                y: -500.0,
                width: 500.0,
                height: 300.0,
                maximized: true,
            },
            &displays,
        );
        assert!(offscreen.x >= 0.0 && offscreen.x < 1920.0);
        assert!(offscreen.y >= 0.0 && offscreen.y < 1080.0);
        assert_eq!(offscreen.width, 860.0);
        assert_eq!(offscreen.height, 460.0);
        assert!(offscreen.maximized);

        let w = ProcessColumnWidths::default();
        let all_vis = ProcessColumnVisibility::default();
        let full_sum = w.pid + w.status + w.cpu + w.memory + w.disk + w.gpu + w.threads;
        assert_eq!(w.visible_fixed_sum(all_vis), full_sum);
        assert!(all_vis.all_visible());
        let no_threads = ProcessColumnVisibility {
            threads: false,
            gpu: false,
            ..all_vis
        };
        assert!(!no_threads.all_visible());
        assert_eq!(
            w.visible_fixed_sum(no_threads),
            full_sum - w.threads - w.gpu
        );
    }

    #[test]
    fn heat_cell_bg_respects_threshold_and_bounds() {
        let tm = ThemePalette::for_theme(ThemeId {
            style: ThemeStyle::TaskManager,
            mode: ColorMode::Dark,
        });
        assert!(tm.heat_cell_bg(0.0).is_none());
        assert!(tm.heat_cell_bg(0.01).is_none());
        let mid = tm.heat_cell_bg(0.5).expect("0.5 heat should produce tint");
        let high = tm.heat_cell_bg(1.0).expect("1.0 heat should produce tint");
        assert!(high.a > mid.a);
    }
}
