//! Multi-theme visual system: Liquid Glass, Strict (Antigravity), and Windows Task Manager+,
//! each crafted in both Dark and Light modes, with JSON preferences persistence.

use std::fs;
use std::path::{Path, PathBuf};

use gpui::{
    Background, BoxShadow, Hsla, Pixels, WindowBackgroundAppearance, hsla, linear_color_stop,
    linear_gradient, point, px, rgb, rgba,
};
use serde::{Deserialize, Serialize};
use sys_core::failover::default_crash_log_dir;

/// High-level visual aesthetic selectable live by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ThemeStyle {
    /// Translucent frosted glass with Windows Acrylic window backdrop, specular borders,
    /// subtle sheen gradients, soft ambient shadows, and luminous accents.
    LiquidGlass,
    /// Strict precision engineering UI inspired by Antigravity / Zed: sharp corners,
    /// crisp 1px structural borders, high-density monospace metrics, zero visual noise.
    #[default]
    Antigravity,
    /// Refreshed Windows 11 Task Manager Fluent UI: familiar layout, warm heat-mapped
    /// process cells, left accent navigation rail, and classic resource chart hues.
    TaskManager,
}

impl ThemeStyle {
    /// All visual styles in switcher order.
    pub const ALL: [Self; 3] = [Self::LiquidGlass, Self::Antigravity, Self::TaskManager];

    /// Compact label for the top switcher pill.
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::LiquidGlass => "Liquid Glass",
            Self::Antigravity => "Strict UI",
            Self::TaskManager => "Task Manager+",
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

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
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
            style: ThemeStyle::LiquidGlass,
            mode: ColorMode::Dark,
        }
    }
}

/// Persisted user preferences saved to `%LOCALAPPDATA%\rustmgr\preferences.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppPreferences {
    pub theme: ThemeId,
    /// Update interval in milliseconds (default 1000ms).
    pub poll_interval_ms: u64,
}

impl Default for AppPreferences {
    fn default() -> Self {
        Self {
            theme: ThemeId::default(),
            poll_interval_ms: 1_000,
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
        serde_json::from_str(cleaned).unwrap_or_default()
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
        // On Windows `fs::rename` fails if destination already exists on older FS layers or
        // racing readers; fall back cleanly to overwrite after temp write succeeds.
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

/// Complete set of design tokens driving layout geometry, materials, borders,
/// typography, and telemetry colors across all 6 themes.
#[derive(Clone, Debug)]
pub struct ThemePalette {
    pub id: ThemeId,
    pub window_background: WindowBackgroundAppearance,

    // Core surface stack
    pub canvas_bg: Hsla,
    pub titlebar_bg: Hsla,
    pub sidebar_bg: Hsla,
    pub panel_bg: Hsla,
    pub card_bg: Hsla,
    pub card_bg_sheen_top: Hsla,
    pub card_bg_sheen_bottom: Hsla,
    pub elevated_bg: Hsla,
    pub input_bg: Hsla,
    pub header_bg: Hsla,
    pub row_alt_bg: Hsla,
    pub row_hover_bg: Hsla,
    pub row_selected_bg: Hsla,
    pub menu_bg: Hsla,

    // Borders & hairlines
    pub border_subtle: Hsla,
    pub border_strong: Hsla,
    pub border_specular: Hsla,
    pub divider: Hsla,

    // Typography inks
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub text_on_accent: Hsla,

    // Brand & interactive accents
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub accent_hover: Hsla,
    pub accent_border: Hsla,

    // Semantic statuses
    pub success: Hsla,
    pub success_soft: Hsla,
    pub warning: Hsla,
    pub warning_soft: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
    pub eco: Hsla,
    pub eco_soft: Hsla,

    // Subsystem telemetry chart colors
    pub chart_cpu: Hsla,
    pub chart_cpu_kernel: Hsla,
    pub chart_memory: Hsla,
    pub chart_disk: Hsla,
    pub chart_disk_secondary: Hsla,
    pub chart_network_rx: Hsla,
    pub chart_network_tx: Hsla,
    pub chart_gpu: Hsla,
    pub chart_grid: Hsla,

    // Structural geometry differentiating the 3 design languages
    pub radius_card: Pixels,
    pub radius_control: Pixels,
    pub radius_badge: Pixels,
    pub row_height: Pixels,
    pub panel_gap: Pixels,
    pub use_glass_gradient: bool,
    pub use_heat_map_cells: bool,
    pub use_left_nav_pill: bool,
    pub use_mono_headers: bool,
    pub card_shadow: Vec<BoxShadow>,
    pub menu_shadow: Vec<BoxShadow>,
    pub font_ui: &'static str,
    pub font_mono: &'static str,
}

impl ThemePalette {
    /// Builds the full design-token palette for any [`ThemeId`].
    #[must_use]
    pub fn for_theme(id: ThemeId) -> Self {
        match (id.style, id.mode) {
            (ThemeStyle::LiquidGlass, ColorMode::Dark) => Self::liquid_glass_dark(id),
            (ThemeStyle::LiquidGlass, ColorMode::Light) => Self::liquid_glass_light(id),
            (ThemeStyle::Antigravity, ColorMode::Dark) => Self::antigravity_dark(id),
            (ThemeStyle::Antigravity, ColorMode::Light) => Self::antigravity_light(id),
            (ThemeStyle::TaskManager, ColorMode::Dark) => Self::task_manager_dark(id),
            (ThemeStyle::TaskManager, ColorMode::Light) => Self::task_manager_light(id),
        }
    }

    /// Background brush for primary cards — applies a subtle diagonal specular sheen
    /// in Liquid Glass mode and a crisp solid fill in Strict / Task Manager+ modes.
    #[must_use]
    pub fn card_surface(&self) -> Background {
        if self.use_glass_gradient {
            linear_gradient(
                155.0,
                linear_color_stop(self.card_bg_sheen_top, 0.0),
                linear_color_stop(self.card_bg_sheen_bottom, 1.0),
            )
        } else {
            self.card_bg.into()
        }
    }

    /// Returns a subtle heat-map fill color for table cells (strong warm amber/orange in
    /// Windows Task Manager+ mode, subtle cool/semantic tint in Liquid Glass & Strict modes).
    #[must_use]
    pub fn heat_cell_bg(&self, ratio: f32) -> Option<Hsla> {
        let r = ratio.clamp(0.0, 1.0);
        if r < 0.03 {
            return None;
        }
        if self.use_heat_map_cells {
            // Classic refreshed Windows Task Manager warm amber -> orange heat intensity.
            let is_dark = self.id.mode == ColorMode::Dark;
            if is_dark {
                let alpha = 0.08 + r * 0.34;
                let hue = 0.11 - r * 0.055; // warm gold -> deep orange
                Some(hsla(hue, 0.85, 0.50, alpha))
            } else {
                let alpha = 0.12 + r * 0.42;
                let hue = 0.125 - r * 0.06; // soft cream-gold -> rich Task Manager amber
                Some(hsla(hue, 0.92, 0.56, alpha))
            }
        } else {
            // Subtle accent glow for high-utilization cells in Glass & Strict modes.
            let base = if r > 0.70 {
                self.danger
            } else if r > 0.35 {
                self.warning
            } else {
                self.accent
            };
            let alpha = match self.id.style {
                ThemeStyle::LiquidGlass => 0.06 + r * 0.18,
                ThemeStyle::Antigravity => 0.05 + r * 0.14,
                ThemeStyle::TaskManager => 0.08 + r * 0.25,
            };
            Some(base.alpha(alpha))
        }
    }

    fn liquid_glass_dark(id: ThemeId) -> Self {
        Self {
            id,
            window_background: WindowBackgroundAppearance::Blurred,

            // Translucent deep oceanic obsidian allowing Windows Acrylic blur to glow through
            canvas_bg: rgba(0x0B1220B8).into(),
            titlebar_bg: rgba(0x0D162888).into(),
            sidebar_bg: rgba(0x101B3078).into(),
            panel_bg: rgba(0x0F1A2E7A).into(),
            card_bg: rgba(0x17253F8C).into(),
            card_bg_sheen_top: rgba(0xFFFFFF22).into(),
            card_bg_sheen_bottom: rgba(0x13203892).into(),
            elevated_bg: rgba(0x1E3052A8).into(),
            input_bg: rgba(0x091120A6).into(),
            header_bg: rgba(0x132138A4).into(),
            row_alt_bg: rgba(0xFFFFFF07).into(),
            row_hover_bg: rgba(0x7DD3FC1E).into(),
            row_selected_bg: rgba(0x38BDF838).into(),
            menu_bg: rgba(0x121E34F2).into(),

            border_subtle: rgba(0xFFFFFF1C).into(),
            border_strong: rgba(0xFFFFFF30).into(),
            border_specular: rgba(0xBAE6FD42).into(),
            divider: rgba(0xFFFFFF16).into(),

            text_primary: rgb(0xF1F7FF).into(),
            text_secondary: rgb(0xB4C6E0).into(),
            text_muted: rgb(0x7A90B2).into(),
            text_on_accent: rgb(0x06131F).into(),

            accent: rgb(0x38BDF8).into(),
            accent_soft: rgba(0x38BDF82C).into(),
            accent_hover: rgb(0x7DD3FC).into(),
            accent_border: rgba(0x7DD3FC66).into(),

            success: rgb(0x34D399).into(),
            success_soft: rgba(0x34D39928).into(),
            warning: rgb(0xFBBF24).into(),
            warning_soft: rgba(0xFBBF2428).into(),
            danger: rgb(0xFB7185).into(),
            danger_soft: rgba(0xFB71852E).into(),
            eco: rgb(0x4ADE80).into(),
            eco_soft: rgba(0x4ADE8026).into(),

            chart_cpu: rgb(0x38BDF8).into(),
            chart_cpu_kernel: rgb(0xF472B6).into(),
            chart_memory: rgb(0xA78BFA).into(),
            chart_disk: rgb(0x34D399).into(),
            chart_disk_secondary: rgb(0xFBBF24).into(),
            chart_network_rx: rgb(0x2DD4BF).into(),
            chart_network_tx: rgb(0xFB923C).into(),
            chart_gpu: rgb(0x818CF8).into(),
            chart_grid: rgba(0xFFFFFF18).into(),

            radius_card: px(14.0),
            radius_control: px(10.0),
            radius_badge: px(999.0),
            row_height: px(32.0),
            panel_gap: px(12.0),
            use_glass_gradient: true,
            use_heat_map_cells: false,
            use_left_nav_pill: false,
            use_mono_headers: false,
            card_shadow: vec![BoxShadow {
                color: hsla(0.60, 0.55, 0.03, 0.34),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(22.0),
                spread_radius: px(-4.0),
            }],
            menu_shadow: vec![BoxShadow {
                color: hsla(0.60, 0.60, 0.02, 0.55),
                offset: point(px(0.0), px(12.0)),
                blur_radius: px(28.0),
                spread_radius: px(-2.0),
            }],
            font_ui: "Segoe UI",
            font_mono: "Cascadia Mono",
        }
    }

    fn liquid_glass_light(id: ThemeId) -> Self {
        Self {
            id,
            window_background: WindowBackgroundAppearance::Blurred,

            // Luminous frosted crystalline glass over Windows Acrylic blur
            canvas_bg: rgba(0xE8F1FCD4).into(),
            titlebar_bg: rgba(0xF2F7FFA8).into(),
            sidebar_bg: rgba(0xFFFFFF8C).into(),
            panel_bg: rgba(0xFFFFFF99).into(),
            card_bg: rgba(0xFFFFFFB8).into(),
            card_bg_sheen_top: rgba(0xFFFFFFE8).into(),
            card_bg_sheen_bottom: rgba(0xE6F0FCA8).into(),
            elevated_bg: rgba(0xFFFFFFD8).into(),
            input_bg: rgba(0xFFFFFFC8).into(),
            header_bg: rgba(0xEEF5FFC8).into(),
            row_alt_bg: rgba(0x0F294A08).into(),
            row_hover_bg: rgba(0x0284C718).into(),
            row_selected_bg: rgba(0x0284C72C).into(),
            menu_bg: rgba(0xF8FBFFF5).into(),

            border_subtle: rgba(0xFFFFFFC8).into(),
            border_strong: rgba(0x94A3B866).into(),
            border_specular: rgba(0xFFFFFFF0).into(),
            divider: rgba(0x0F172A14).into(),

            text_primary: rgb(0x0F172A).into(),
            text_secondary: rgb(0x334155).into(),
            text_muted: rgb(0x64748B).into(),
            text_on_accent: rgb(0xFFFFFF).into(),

            accent: rgb(0x0284C7).into(),
            accent_soft: rgba(0x0284C71E).into(),
            accent_hover: rgb(0x0369A1).into(),
            accent_border: rgba(0x0284C755).into(),

            success: rgb(0x059669).into(),
            success_soft: rgba(0x0596691F).into(),
            warning: rgb(0xD97706).into(),
            warning_soft: rgba(0xD9770620).into(),
            danger: rgb(0xE11D48).into(),
            danger_soft: rgba(0xE11D481E).into(),
            eco: rgb(0x16A34A).into(),
            eco_soft: rgba(0x16A34A1E).into(),

            chart_cpu: rgb(0x0284C7).into(),
            chart_cpu_kernel: rgb(0xDB2777).into(),
            chart_memory: rgb(0x7C3AED).into(),
            chart_disk: rgb(0x059669).into(),
            chart_disk_secondary: rgb(0xD97706).into(),
            chart_network_rx: rgb(0x0D9488).into(),
            chart_network_tx: rgb(0xEA580C).into(),
            chart_gpu: rgb(0x4F46E5).into(),
            chart_grid: rgba(0x0F172A18).into(),

            radius_card: px(14.0),
            radius_control: px(10.0),
            radius_badge: px(999.0),
            row_height: px(32.0),
            panel_gap: px(12.0),
            use_glass_gradient: true,
            use_heat_map_cells: false,
            use_left_nav_pill: false,
            use_mono_headers: false,
            card_shadow: vec![BoxShadow {
                color: hsla(0.58, 0.35, 0.25, 0.14),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(20.0),
                spread_radius: px(-4.0),
            }],
            menu_shadow: vec![BoxShadow {
                color: hsla(0.58, 0.30, 0.15, 0.22),
                offset: point(px(0.0), px(12.0)),
                blur_radius: px(26.0),
                spread_radius: px(-2.0),
            }],
            font_ui: "Segoe UI",
            font_mono: "Cascadia Mono",
        }
    }

    fn antigravity_dark(id: ThemeId) -> Self {
        Self {
            id,
            window_background: WindowBackgroundAppearance::Opaque,

            // Crisp obsidian engineering studio palette
            canvas_bg: rgb(0x0A0C10).into(),
            titlebar_bg: rgb(0x0D1016).into(),
            sidebar_bg: rgb(0x0E1117).into(),
            panel_bg: rgb(0x11151C).into(),
            card_bg: rgb(0x141922).into(),
            card_bg_sheen_top: rgb(0x141922).into(),
            card_bg_sheen_bottom: rgb(0x141922).into(),
            elevated_bg: rgb(0x1B222E).into(),
            input_bg: rgb(0x0B0E14).into(),
            header_bg: rgb(0x121720).into(),
            row_alt_bg: rgb(0x0F131A).into(),
            row_hover_bg: rgb(0x1A212E).into(),
            row_selected_bg: rgba(0x5E9BFF26).into(),
            menu_bg: rgb(0x161B24).into(),

            border_subtle: rgb(0x1E2531).into(),
            border_strong: rgb(0x2D3647).into(),
            border_specular: rgb(0x273040).into(),
            divider: rgb(0x1C222E).into(),

            text_primary: rgb(0xE8EDF5).into(),
            text_secondary: rgb(0x9BA7BA).into(),
            text_muted: rgb(0x637085).into(),
            text_on_accent: rgb(0x08101E).into(),

            accent: rgb(0x5E9BFF).into(),
            accent_soft: rgba(0x5E9BFF20).into(),
            accent_hover: rgb(0x82B2FF).into(),
            accent_border: rgba(0x5E9BFF66).into(),

            success: rgb(0x2FD494).into(),
            success_soft: rgba(0x2FD4941E).into(),
            warning: rgb(0xF5B041).into(),
            warning_soft: rgba(0xF5B0411E).into(),
            danger: rgb(0xF45B69).into(),
            danger_soft: rgba(0xF45B6922).into(),
            eco: rgb(0x4ADE80).into(),
            eco_soft: rgba(0x4ADE801C).into(),

            chart_cpu: rgb(0x5E9BFF).into(),
            chart_cpu_kernel: rgb(0xF45B69).into(),
            chart_memory: rgb(0xB28DFF).into(),
            chart_disk: rgb(0x2FD494).into(),
            chart_disk_secondary: rgb(0xF5B041).into(),
            chart_network_rx: rgb(0x38D9D9).into(),
            chart_network_tx: rgb(0xFF9F43).into(),
            chart_gpu: rgb(0x7E8CE0).into(),
            chart_grid: rgba(0xFFFFFF10).into(),

            radius_card: px(6.0),
            radius_control: px(4.0),
            radius_badge: px(3.0),
            row_height: px(28.0),
            panel_gap: px(8.0),
            use_glass_gradient: false,
            use_heat_map_cells: false,
            use_left_nav_pill: false,
            use_mono_headers: true,
            card_shadow: Vec::new(),
            menu_shadow: vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, 0.55),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(20.0),
                spread_radius: px(0.0),
            }],
            font_ui: "Segoe UI",
            font_mono: "Cascadia Mono",
        }
    }

    fn antigravity_light(id: ThemeId) -> Self {
        Self {
            id,
            window_background: WindowBackgroundAppearance::Opaque,

            // Crisp architectural paper & hairline slate studio aesthetic
            canvas_bg: rgb(0xF6F7F9).into(),
            titlebar_bg: rgb(0xFFFFFF).into(),
            sidebar_bg: rgb(0xF9FAFB).into(),
            panel_bg: rgb(0xFFFFFF).into(),
            card_bg: rgb(0xFFFFFF).into(),
            card_bg_sheen_top: rgb(0xFFFFFF).into(),
            card_bg_sheen_bottom: rgb(0xFFFFFF).into(),
            elevated_bg: rgb(0xF1F3F7).into(),
            input_bg: rgb(0xF9FAFC).into(),
            header_bg: rgb(0xF4F6F9).into(),
            row_alt_bg: rgb(0xFAFBFD).into(),
            row_hover_bg: rgb(0xEEF2F8).into(),
            row_selected_bg: rgba(0x2563EB1A).into(),
            menu_bg: rgb(0xFFFFFF).into(),

            border_subtle: rgb(0xE4E8EF).into(),
            border_strong: rgb(0xCBD3E1).into(),
            border_specular: rgb(0xDCE2EC).into(),
            divider: rgb(0xE7EBF2).into(),

            text_primary: rgb(0x111827).into(),
            text_secondary: rgb(0x4B5563).into(),
            text_muted: rgb(0x7B8494).into(),
            text_on_accent: rgb(0xFFFFFF).into(),

            accent: rgb(0x2563EB).into(),
            accent_soft: rgba(0x2563EB16).into(),
            accent_hover: rgb(0x1D4ED8).into(),
            accent_border: rgba(0x2563EB4D).into(),

            success: rgb(0x059669).into(),
            success_soft: rgba(0x05966916).into(),
            warning: rgb(0xD97706).into(),
            warning_soft: rgba(0xD9770618).into(),
            danger: rgb(0xDC2626).into(),
            danger_soft: rgba(0xDC262618).into(),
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
            chart_grid: rgba(0x0F172A12).into(),

            radius_card: px(6.0),
            radius_control: px(4.0),
            radius_badge: px(3.0),
            row_height: px(28.0),
            panel_gap: px(8.0),
            use_glass_gradient: false,
            use_heat_map_cells: false,
            use_left_nav_pill: false,
            use_mono_headers: true,
            card_shadow: Vec::new(),
            menu_shadow: vec![BoxShadow {
                color: hsla(0.60, 0.15, 0.15, 0.16),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(20.0),
                spread_radius: px(0.0),
            }],
            font_ui: "Segoe UI",
            font_mono: "Cascadia Mono",
        }
    }

    fn task_manager_dark(id: ThemeId) -> Self {
        Self {
            id,
            window_background: WindowBackgroundAppearance::Opaque,

            // Refreshed Windows 11 Fluent Dark Task Manager palette
            canvas_bg: rgb(0x1C1C1C).into(),
            titlebar_bg: rgb(0x1C1C1C).into(),
            sidebar_bg: rgb(0x202020).into(),
            panel_bg: rgb(0x242424).into(),
            card_bg: rgb(0x2B2B2B).into(),
            card_bg_sheen_top: rgb(0x2B2B2B).into(),
            card_bg_sheen_bottom: rgb(0x2B2B2B).into(),
            elevated_bg: rgb(0x333333).into(),
            input_bg: rgb(0x2D2D2D).into(),
            header_bg: rgb(0x262626).into(),
            row_alt_bg: rgb(0x252525).into(),
            row_hover_bg: rgb(0x323232).into(),
            row_selected_bg: rgba(0x60CDFF28).into(),
            menu_bg: rgb(0x2C2C2C).into(),

            border_subtle: rgb(0x353535).into(),
            border_strong: rgb(0x474747).into(),
            border_specular: rgb(0x3D3D3D).into(),
            divider: rgb(0x323232).into(),

            text_primary: rgb(0xF5F5F5).into(),
            text_secondary: rgb(0xC2C2C2).into(),
            text_muted: rgb(0x8E8E8E).into(),
            text_on_accent: rgb(0x000000).into(),

            accent: rgb(0x60CDFF).into(),
            accent_soft: rgba(0x60CDFF22).into(),
            accent_hover: rgb(0x7CD7FF).into(),
            accent_border: rgba(0x60CDFF66).into(),

            success: rgb(0x6CCB5F).into(),
            success_soft: rgba(0x6CCB5F24).into(),
            warning: rgb(0xFCE100).into(),
            warning_soft: rgba(0xFCE10022).into(),
            danger: rgb(0xFF99A4).into(),
            danger_soft: rgba(0xFF99A426).into(),
            eco: rgb(0x6CCB5F).into(),
            eco_soft: rgba(0x6CCB5F24).into(),

            // Classic Windows Task Manager subsystem hues (vibrant on dark)
            chart_cpu: rgb(0x35A7FF).into(),
            chart_cpu_kernel: rgb(0xFF6B6B).into(),
            chart_memory: rgb(0xC084FC).into(),
            chart_disk: rgb(0x4ADE80).into(),
            chart_disk_secondary: rgb(0xFACC15).into(),
            chart_network_rx: rgb(0xF59E0B).into(),
            chart_network_tx: rgb(0xFB7185).into(),
            chart_gpu: rgb(0x60A5FA).into(),
            chart_grid: rgba(0xFFFFFF14).into(),

            radius_card: px(8.0),
            radius_control: px(6.0),
            radius_badge: px(4.0),
            row_height: px(30.0),
            panel_gap: px(10.0),
            use_glass_gradient: false,
            use_heat_map_cells: true,
            use_left_nav_pill: true,
            use_mono_headers: false,
            card_shadow: vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, 0.25),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(8.0),
                spread_radius: px(0.0),
            }],
            menu_shadow: vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, 0.45),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(18.0),
                spread_radius: px(0.0),
            }],
            font_ui: "Segoe UI",
            font_mono: "Cascadia Mono",
        }
    }

    fn task_manager_light(id: ThemeId) -> Self {
        Self {
            id,
            window_background: WindowBackgroundAppearance::Opaque,

            // Refreshed Windows 11 Fluent Light Task Manager palette
            canvas_bg: rgb(0xF3F3F3).into(),
            titlebar_bg: rgb(0xF3F3F3).into(),
            sidebar_bg: rgb(0xEFEFEF).into(),
            panel_bg: rgb(0xFBFBFB).into(),
            card_bg: rgb(0xFFFFFF).into(),
            card_bg_sheen_top: rgb(0xFFFFFF).into(),
            card_bg_sheen_bottom: rgb(0xFFFFFF).into(),
            elevated_bg: rgb(0xF5F5F5).into(),
            input_bg: rgb(0xFFFFFF).into(),
            header_bg: rgb(0xF7F7F7).into(),
            row_alt_bg: rgb(0xFAFAFA).into(),
            row_hover_bg: rgb(0xEFEFEF).into(),
            row_selected_bg: rgba(0x0067C01C).into(),
            menu_bg: rgb(0xFCFCFC).into(),

            border_subtle: rgb(0xE5E5E5).into(),
            border_strong: rgb(0xCCCCCC).into(),
            border_specular: rgb(0xE0E0E0).into(),
            divider: rgb(0xE8E8E8).into(),

            text_primary: rgb(0x1A1A1A).into(),
            text_secondary: rgb(0x525252).into(),
            text_muted: rgb(0x767676).into(),
            text_on_accent: rgb(0xFFFFFF).into(),

            accent: rgb(0x0067C0).into(),
            accent_soft: rgba(0x0067C016).into(),
            accent_hover: rgb(0x005A9E).into(),
            accent_border: rgba(0x0067C048).into(),

            success: rgb(0x0F7B0F).into(),
            success_soft: rgba(0x0F7B0F18).into(),
            warning: rgb(0x9D5D00).into(),
            warning_soft: rgba(0x9D5D001A).into(),
            danger: rgb(0xC42B1C).into(),
            danger_soft: rgba(0xC42B1C1A).into(),
            eco: rgb(0x0F7B0F).into(),
            eco_soft: rgba(0x0F7B0F18).into(),

            // Classic Windows Task Manager subsystem hues
            chart_cpu: rgb(0x117DBB).into(),
            chart_cpu_kernel: rgb(0xC42B1C).into(),
            chart_memory: rgb(0x8B12AE).into(),
            chart_disk: rgb(0x107C10).into(),
            chart_disk_secondary: rgb(0xCA5010).into(),
            chart_network_rx: rgb(0xA74F01).into(),
            chart_network_tx: rgb(0xC42B1C).into(),
            chart_gpu: rgb(0x117DBB).into(),
            chart_grid: rgba(0x00000014).into(),

            radius_card: px(8.0),
            radius_control: px(6.0),
            radius_badge: px(4.0),
            row_height: px(30.0),
            panel_gap: px(10.0),
            use_glass_gradient: false,
            use_heat_map_cells: true,
            use_left_nav_pill: true,
            use_mono_headers: false,
            card_shadow: vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, 0.06),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(6.0),
                spread_radius: px(0.0),
            }],
            menu_shadow: vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, 0.16),
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(16.0),
                spread_radius: px(0.0),
            }],
            font_ui: "Segoe UI",
            font_mono: "Cascadia Mono",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_six_theme_combinations_build_distinct_palettes() {
        let mut palettes = Vec::new();
        for style in ThemeStyle::ALL {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let id = ThemeId { style, mode };
                let p = ThemePalette::for_theme(id);
                assert_eq!(p.id, id);
                if style == ThemeStyle::LiquidGlass {
                    assert_eq!(p.window_background, WindowBackgroundAppearance::Blurred);
                    assert!(p.use_glass_gradient);
                } else {
                    assert_eq!(p.window_background, WindowBackgroundAppearance::Opaque);
                    assert!(!p.use_glass_gradient);
                }
                assert_eq!(p.use_heat_map_cells, style == ThemeStyle::TaskManager);
                palettes.push(p);
            }
        }
        assert_eq!(palettes.len(), 6);
        // Verify canvas backgrounds are distinct across all 6 combinations.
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
    fn preferences_roundtrip_and_fallback_on_corrupt_json() {
        let dir = std::env::temp_dir().join(format!("rustmgr_prefs_test_{}", std::process::id()));
        let path = dir.join("preferences.json");
        let _ = fs::remove_dir_all(&dir);

        // Missing file returns defaults.
        assert_eq!(AppPreferences::load_from(&path), AppPreferences::default());

        let custom = AppPreferences {
            theme: ThemeId {
                style: ThemeStyle::TaskManager,
                mode: ColorMode::Light,
            },
            poll_interval_ms: 500,
        };
        custom.save_to(&path).expect("save preferences");
        assert_eq!(AppPreferences::load_from(&path), custom);

        // UTF-8 BOM (common when edited on Windows/PowerShell) must parse cleanly.
        let with_bom = format!("\u{FEFF}{}", serde_json::to_string(&custom).unwrap());
        fs::write(&path, with_bom).expect("write bom json");
        assert_eq!(AppPreferences::load_from(&path), custom);

        // Corrupt JSON gracefully falls back to defaults.
        fs::write(&path, "{not valid json").expect("write corrupt json");
        assert_eq!(AppPreferences::load_from(&path), AppPreferences::default());

        let _ = fs::remove_dir_all(&dir);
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
