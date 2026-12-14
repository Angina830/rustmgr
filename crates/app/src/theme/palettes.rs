use gpui::{
    App, Background, BoxShadow, Hsla, WindowBackgroundAppearance, hsla, point, px, rgb, rgba,
};
use gpui_component::Theme as ComponentTheme;
use gpui_component::ThemeMode;
use gpui_component::scroll::ScrollbarShow;

use crate::assets::{MONO_FONT_FAMILY, UI_FONT_FAMILY};

use super::*;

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
        c.danger_hover = hsla(
            self.danger.h,
            self.danger.s,
            (self.danger.l
                + if self.id.mode == ColorMode::Dark {
                    0.08
                } else {
                    -0.07
                })
            .clamp(0.0, 1.0),
            1.0,
        );
        c.danger_active = hsla(
            self.danger.h,
            self.danger.s,
            (self.danger.l
                + if self.id.mode == ColorMode::Dark {
                    -0.06
                } else {
                    -0.14
                })
            .clamp(0.0, 1.0),
            1.0,
        );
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

    /// Subtle semantic danger fill for outlined danger buttons (`End Task`).
    #[must_use]
    pub fn danger_soft(&self) -> Hsla {
        self.danger.alpha(if self.id.mode == ColorMode::Dark {
            0.16
        } else {
            0.10
        })
    }

    /// Distinct brighter/stronger danger fill on hover.
    #[must_use]
    pub fn danger_soft_hover(&self) -> Hsla {
        self.danger.alpha(if self.id.mode == ColorMode::Dark {
            0.28
        } else {
            0.18
        })
    }

    /// Pressed danger fill on mouse down.
    #[must_use]
    pub fn danger_soft_active(&self) -> Hsla {
        self.danger.alpha(if self.id.mode == ColorMode::Dark {
            0.36
        } else {
            0.24
        })
    }

    /// Crisp `1px` border for danger action buttons.
    #[must_use]
    pub fn danger_border(&self) -> Hsla {
        self.danger.alpha(if self.id.mode == ColorMode::Dark {
            0.48
        } else {
            0.40
        })
    }

    /// Highlighted `1px` border on danger button hover.
    #[must_use]
    pub fn danger_border_hover(&self) -> Hsla {
        self.danger.alpha(if self.id.mode == ColorMode::Dark {
            0.82
        } else {
            0.72
        })
    }

    /// High-contrast danger foreground text & icon tint.
    #[must_use]
    pub fn danger_text(&self) -> Hsla {
        if self.id.mode == ColorMode::Dark {
            hsla(
                self.danger.h,
                self.danger.s,
                (self.danger.l + 0.08).min(0.82),
                1.0,
            )
        } else {
            self.danger
        }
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
