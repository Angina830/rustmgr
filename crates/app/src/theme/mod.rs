//! Multi-theme visual system: **Strict UI (Antigravity)** and refreshed
//! **Windows Task Manager+**, each crafted in both Dark and Light modes,
//! synchronized directly into `gpui_component::Theme` and persisted to JSON.

mod palettes;
mod prefs;
#[cfg(test)]
mod tests;
mod tokens;

pub use prefs::{
    AppPreferences, ProcessColumnVisibility, ProcessColumnWidths, SavedWindowGeometry,
    clamp_window_geometry,
};
pub use tokens::{Space, TypeScale};

use gpui::{BoxShadow, Hsla, Pixels, WindowBackgroundAppearance};
use serde::{Deserialize, Deserializer, Serialize};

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
