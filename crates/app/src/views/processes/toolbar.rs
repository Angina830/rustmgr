use gpui::{Context, Corner, IntoElement, div, prelude::*, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Icon, IconName, Side, Sizable as _, h_flex, v_flex};
use sys_core::process::{ProcessInfo, is_windows_explorer};

use crate::app::RustMgrApp;
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::controls::{
    ButtonTone, CONTROL_HEIGHT, ICON_SIZE, SegmentedOption, action_btn, icon_btn, segmented_control,
};
use crate::i18n::tr;
use crate::process_model::{ProcessQuickFilter, ProcessViewMode};
use crate::theme::{ThemePalette, TypeScale};
use crate::views::performance::split_view_fits;

use super::menus::{populate_process_menu, populate_table_tools_menu};

/// Responsive toolbar layout chosen from available content width (viewport minus sidebar)
/// so action buttons (`File lock`, `Run new task`, `End Task`) never overlap the search input
/// or clip off the right edge in either English or Russian.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolbarLayoutMode {
    /// Wide viewport (`>= 1080px`): single 42px bar with all labels visible.
    SingleRowFull,
    /// Standard desktop viewport (`860..1080px`): single 42px bar; `Group by type` & `File lock`
    /// collapse to icon-only with tooltips so everything fits cleanly without empty 2-row bloat.
    SingleRowCompact,
    /// Compact viewport (`740..860px`): single 42px bar; `Group by type`, `File lock`, and
    /// `Run new task` (also in TitleBar) are icon-only; unfiltered total count defers to status bar.
    SingleRowTight,
    /// Ultra-narrow viewport (`< 740px`, e.g. 860px min window + expanded 228px sidebar):
    /// compact 2-row layout where Row 2 search stretches full width up to the process counter.
    TwoRowCompact,
}

impl ToolbarLayoutMode {
    #[must_use]
    pub(super) fn from_width(avail_width: f32) -> Self {
        if avail_width >= 1080.0 {
            Self::SingleRowFull
        } else if avail_width >= 860.0 {
            Self::SingleRowCompact
        } else if avail_width >= 740.0 {
            Self::SingleRowTight
        } else {
            Self::TwoRowCompact
        }
    }

    #[must_use]
    pub(super) fn is_single_row(self) -> bool {
        !matches!(self, Self::TwoRowCompact)
    }

    #[must_use]
    pub(super) fn compact_secondary_buttons(self) -> bool {
        !matches!(self, Self::SingleRowFull)
    }

    #[must_use]
    pub(super) fn compact_run_button(self) -> bool {
        matches!(self, Self::SingleRowTight | Self::TwoRowCompact)
    }

    #[must_use]
    pub(super) fn show_unfiltered_count(self) -> bool {
        !matches!(self, Self::SingleRowTight)
    }
}

pub(super) fn render_toolbar(
    app: &RustMgrApp,
    selected: Option<&ProcessInfo>,
    viewport_w: f32,
    avail_width: f32,
    split_can_expand: bool,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let is_searching = !app.search_query.trim().is_empty();
    let quick_filter = app.quick_filter;
    let is_filtered = is_searching || quick_filter.is_active();
    let mode_idx = match app.view_mode {
        ProcessViewMode::Grouped => 0,
        ProcessViewMode::Flat => 1,
        ProcessViewMode::Tree => 2,
    };
    let group_by_type = app.effective_group_by_type();
    let can_group_by_type = app.view_mode != ProcessViewMode::Tree && !is_searching;
    let layout_mode = ToolbarLayoutMode::from_width(avail_width);

    let entity_mode = cx.entity();
    let entity_action = cx.entity();
    let entity_menu = cx.entity();
    let entity_filter = cx.entity();
    let vis = app.prefs.visible_columns;
    let selected_owned = selected.cloned();
    let selected_prio = selected.and_then(|sel| {
        app.selected_priority
            .filter(|(pid, _)| *pid == sel.pid)
            .map(|(_, pr)| pr)
    });

    let count_text = if is_filtered {
        format!(
            "{} / {}",
            app.projected.matched_process_count, app.projected.total_process_count
        )
    } else {
        format!("{} {}", app.projected.total_process_count, s.processes_word)
    };

    let view_tabs = segmented_control(
        "proc-view-mode",
        ProcessViewMode::ALL
            .into_iter()
            .map(|mode| SegmentedOption::new(mode.label_i18n(lang)))
            .collect(),
        mode_idx,
        None,
        false,
        false,
        false,
        p,
        move |idx, window, cx| {
            if let Some(&mode) = ProcessViewMode::ALL.get(idx) {
                entity_mode.update(cx, |this, cx| {
                    this.set_view_mode(mode, window, cx);
                });
            }
        },
    );

    let group_btn = action_btn(
        "toolbar-group-by-type",
        if group_by_type && can_group_by_type {
            ButtonTone::Primary
        } else {
            ButtonTone::Outline
        },
        Some(Icon::new(AppIcon::FolderTree)),
        (!layout_mode.compact_secondary_buttons()).then_some(s.group_by_type),
        !can_group_by_type,
        CONTROL_HEIGHT,
        Some(s.group_by_type_tip),
        p,
    )
    .when(can_group_by_type, |btn| {
        btn.on_click(cx.listener(|this, _, _, cx| {
            this.toggle_toolbar_group_by_type(cx);
        }))
    });

    let filter_btn = Button::new("toolbar-quick-filter")
        .small()
        .w(px(CONTROL_HEIGHT))
        .h(px(CONTROL_HEIGHT))
        .p_0()
        .cursor_pointer()
        .map(|btn| {
            if quick_filter.is_active() {
                btn.primary()
            } else {
                btn.outline().bg(p.surface_bg).border_color(p.border_strong)
            }
        })
        .child(Icon::new(AppIcon::Filter).size(px(ICON_SIZE)).text_color(
            if quick_filter.is_active() {
                p.text_on_accent
            } else {
                p.text_primary
            },
        ))
        .tooltip(if quick_filter.is_active() {
            quick_filter.label_i18n(lang)
        } else {
            s.filter_tooltip
        })
        .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
            let mut m = menu
                .check_side(Side::Right)
                .label(s.filter_tooltip)
                .separator();
            for filter in ProcessQuickFilter::ALL {
                let ent = entity_filter.clone();
                m = m.item(
                    PopupMenuItem::new(filter.label_i18n(lang))
                        .checked(filter == quick_filter)
                        .on_click(move |_, _, cx| {
                            ent.update(cx, |this, cx| {
                                this.set_quick_filter(filter, cx);
                            });
                        }),
                );
            }
            m
        });

    let search_el = h_flex()
        .flex_1()
        .items_center()
        .gap_1()
        .min_w(px(150.0))
        .when(layout_mode.is_single_row(), |el| el.max_w(px(420.0)))
        .child(
            div().flex_1().min_w_0().child(
                Input::new(&app.search_input)
                    .small()
                    .h(px(CONTROL_HEIGHT))
                    .cleanable(true)
                    .prefix(
                        Icon::new(IconName::Search)
                            .size(px(ICON_SIZE))
                            .text_color(p.text_muted),
                    ),
            ),
        )
        .child(filter_btn);

    let count_el = div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .font_features(tabular_font_features())
        .text_size(TypeScale::body())
        .text_color(if is_filtered { p.accent } else { p.text_muted })
        .child(count_text);

    let actions_el = h_flex()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .child(
            action_btn(
                "toolbar-file-lock-finder",
                ButtonTone::Outline,
                Some(Icon::new(AppIcon::FileLock)),
                (!layout_mode.compact_secondary_buttons()).then_some(s.file_lock_btn),
                false,
                CONTROL_HEIGHT,
                Some(s.file_lock_tip),
                p,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_file_lock_dialog(window, cx);
            })),
        )
        .child(
            action_btn(
                "toolbar-run-new-task",
                ButtonTone::Outline,
                Some(Icon::new(AppIcon::Terminal)),
                (!layout_mode.compact_run_button()).then_some(s.run_new_task),
                false,
                CONTROL_HEIGHT,
                Some(s.run_new_task_tip),
                p,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_run_task_dialog(window, cx);
            })),
        )
        .when_some(selected_owned.clone(), |el, sel| {
            let pid = sel.pid;
            let name = sel.name.clone();
            let is_exp = is_windows_explorer(&name);
            el.child(
                action_btn(
                    "toolbar-end-task",
                    if is_exp {
                        ButtonTone::Primary
                    } else {
                        ButtonTone::Danger
                    },
                    Some(Icon::new(if is_exp {
                        AppIcon::RefreshCw
                    } else {
                        AppIcon::Power
                    })),
                    Some(if is_exp {
                        s.restart_explorer
                    } else {
                        s.end_task
                    }),
                    false,
                    CONTROL_HEIGHT,
                    Some(if is_exp {
                        s.restart_explorer_tip
                    } else {
                        s.end_task_tip
                    }),
                    p,
                )
                .on_click(move |_, window, cx| {
                    entity_action.update(cx, |this, cx| {
                        if is_exp {
                            this.action_restart_explorer(pid, window, cx);
                        } else {
                            this.action_kill(pid, name.to_string(), window, cx);
                        }
                    });
                }),
            )
        })
        .child(
            Button::new("toolbar-proc-actions")
                .ghost()
                .small()
                .w(px(CONTROL_HEIGHT))
                .h(px(CONTROL_HEIGHT))
                .p_0()
                .border_0()
                .cursor_pointer()
                .child(
                    Icon::new(IconName::Ellipsis)
                        .size(px(ICON_SIZE))
                        .text_color(p.text_secondary),
                )
                .tooltip(s.more_actions_tip)
                .dropdown_menu_with_anchor(Corner::TopRight, move |mut menu, window, cx| {
                    if let Some(ref proc) = selected_owned {
                        menu = populate_process_menu(
                            menu,
                            proc,
                            selected_prio,
                            lang,
                            entity_menu.clone(),
                            window,
                            cx,
                        )
                        .separator();
                    } else {
                        menu = menu.label(s.no_process_selected).separator();
                    }
                    populate_table_tools_menu(menu, vis, lang, entity_menu.clone(), window, cx)
                }),
        )
        .child({
            let fits = split_view_fits(viewport_w);
            let active = app.prefs.split_view && fits;
            action_btn(
                "toolbar-toggle-split-view",
                if active {
                    ButtonTone::Primary
                } else {
                    ButtonTone::Ghost
                },
                Some(Icon::new(AppIcon::Columns)),
                None,
                !split_can_expand,
                CONTROL_HEIGHT,
                Some(if split_can_expand {
                    s.split_view_tip
                } else {
                    s.split_view_narrow_tip
                }),
                p,
            )
            .when(split_can_expand, |btn| {
                btn.on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_split_view(window, cx);
                }))
            })
        })
        .child(
            icon_btn(
                "toolbar-toggle-inspector",
                Icon::new(if app.prefs.show_process_inspector {
                    IconName::PanelRightClose
                } else {
                    IconName::PanelRightOpen
                }),
                CONTROL_HEIGHT,
                false,
                false,
                Some(s.toggle_inspector_tip),
                p,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let next = !this.prefs.show_process_inspector;
                this.set_show_inspector(next, cx);
            })),
        );

    if layout_mode.is_single_row() {
        h_flex()
            .w_full()
            .h(px(42.0))
            .flex_shrink_0()
            .overflow_hidden()
            .items_center()
            .justify_between()
            .px_3()
            .gap_2()
            .bg(p.header_bg)
            .border_b_1()
            .border_color(p.border_subtle)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(view_tabs)
                    .child(group_btn)
                    .child(search_el)
                    .when(is_filtered || layout_mode.show_unfiltered_count(), |el| {
                        el.child(count_el)
                    }),
            )
            .child(actions_el)
            .into_any_element()
    } else {
        v_flex()
            .w_full()
            .flex_shrink_0()
            .overflow_hidden()
            .px_3()
            .py_2()
            .gap_2()
            .bg(p.header_bg)
            .border_b_1()
            .border_color(p.border_subtle)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(view_tabs)
                            .child(group_btn),
                    )
                    .child(actions_el),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .child(search_el)
                    .child(count_el),
            )
            .into_any_element()
    }
}
