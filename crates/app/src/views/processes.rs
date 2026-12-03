//! Processes workspace built on `gpui-component` primitives (`TabBar`, `Input`, `Button`,
//! `DropdownMenu`, `ContextMenuExt`, `PopupMenu`, `Scrollbar`, `Dialog`, `Checkbox`, `Divider`)
//! paired with GPUI's virtualized `uniform_list`.
//!
//! Features:
//! - Selectable multi-process group headers (click to select main process; chevron/double-click to expand)
//! - Smooth animated group expand/collapse, right inspector width transition, and smooth wheel scrolling
//! - Interactively resizable columns with drag handles and crisp ellipsis (`…`) truncation
//! - `Group by type` toggle, `Run new task` dialog, `Less details` compact mode
//! - Safe `Restart` replacement for `explorer.exe` everywhere
//! - Crash-free `Set CPU Affinity` dialog (zero re-entrant entity reads)

use std::ops::Range;

use gpui::{
    App, ClipboardItem, Context, Corner, CursorStyle, Entity, IntoElement, MouseButton,
    MouseDownEvent, Window, div, img, prelude::*, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::divider::Divider;
use gpui_component::input::{Input, InputState};
use gpui_component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::scroll::{ScrollableElement as _, Scrollbar};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{
    Disableable as _, Icon, IconName, Side, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use sys_core::process::{
    ProcessInfo, ProcessPriority, ProcessSortColumn, ProcessStatus, SearchMatchField,
    SortDirection, is_windows_explorer,
};

use crate::app::{AffinityEditorState, ResizableColumn, RunTaskDialogState, RustMgrApp};
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::ellipsis::{ellipsis_text, ellipsis_text_with_suffix};
use crate::format::{
    ALL_PRIORITIES, format_bytes, format_count, format_memory_compact, format_percent,
    format_percent_int, format_rate, heat_ratio,
};
use crate::i18n::{Language, category_label_i18n, priority_label_i18n, status_label_i18n, tr};
use crate::process_model::{
    ProcessDisplayRow, ProcessViewMode, UiSortColumn, project_less_details_apps,
};
use crate::theme::{ProcessColumnWidths, ThemePalette};

const SCROLLBAR_GUTTER: f32 = 14.0;
const INSPECTOR_FULL_WIDTH: f32 = 316.0;

/// Responsive toolbar layout chosen from available content width (viewport minus sidebar)
/// so action buttons (`Run new task`, `End Task`) never overlap the search input or process count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarLayoutMode {
    /// Wide viewport (`>= 1040px`): all controls fit comfortably on a single 44px bar.
    SingleRow,
    /// Medium viewport (`760..1040px`): view tabs + actions on row 1; search + count on row 2.
    TwoRowFull,
    /// Narrow viewport (`< 760px`, e.g. 900px min window + expanded sidebar): 2 rows with
    /// compact icon-only `Group by type` toggle (with full tooltip) so row 1 never crowds.
    TwoRowCompactGroup,
}

impl ToolbarLayoutMode {
    #[must_use]
    fn from_width(avail_width: f32) -> Self {
        if avail_width >= 1040.0 {
            Self::SingleRow
        } else if avail_width >= 760.0 {
            Self::TwoRowFull
        } else {
            Self::TwoRowCompactGroup
        }
    }
}

/// Renders the complete Processes workspace (or simplified Less-Details apps list when compact).
pub fn render_processes_view(
    app: &mut RustMgrApp,
    window: &mut Window,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    if app.prefs.less_details {
        return render_less_details_view(app, window, cx).into_any_element();
    }

    let p = app.palette.clone();
    let row_count = app.projected.rows.len();
    let total_mem = app.snapshot.memory.total_physical_bytes.max(1);
    let selected = app.selected_process_info().cloned();
    let insp_frac = app.animated_inspector_fraction();
    let inspector_proc = selected
        .clone()
        .or_else(|| app.closing_inspector_snapshot.clone());
    let show_inspector_slot = insp_frac > 0.01 && inspector_proc.is_some();
    let cw = app.prefs.column_widths;
    let total_table_width = cw.name + cw.fixed_columns_sum() + SCROLLBAR_GUTTER;
    let avail_width =
        (f32::from(window.viewport_size().width) - app.animated_sidebar_width()).max(320.0);

    v_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(render_toolbar(app, selected.as_ref(), avail_width, &p, cx))
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                // Primary full-bleed resizable table region: vertical & horizontal scrollbars are
                // pinned on the outer viewport wrapper so they remain visible and draggable even
                // when columns grow wide or the Inspector drawer opens!
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_hidden()
                        .child(
                            div()
                                .id("process-table-hscroll")
                                .size_full()
                                .overflow_x_scroll()
                                .track_scroll(&app.table_hscroll_handle)
                                .child(
                                    v_flex()
                                        .min_w_full()
                                        .w(px(total_table_width))
                                        .h_full()
                                        .overflow_hidden()
                                        .child(render_table_header(app, cw, &p, cx))
                                        .child(
                                            div()
                                                .relative()
                                                .flex_1()
                                                .min_h_0()
                                                .w_full()
                                                .overflow_hidden()
                                                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                                                    this.handle_smooth_process_wheel(ev, window, cx);
                                                }))
                                                .child(
                                                    uniform_list(
                                                        "process-uniform-list",
                                                        row_count,
                                                        cx.processor(
                                                            move |this, range: Range<usize>, window, cx| {
                                                                render_visible_rows(
                                                                    this,
                                                                    range,
                                                                    total_mem,
                                                                    cw,
                                                                    window,
                                                                    cx,
                                                                )
                                                            },
                                                        ),
                                                    )
                                                    .size_full()
                                                    .track_scroll(app.scroll_handle.clone()),
                                                ),
                                        ),
                                ),
                        )
                        // Vertical scrollbar pinned to visible right edge below 40px header
                        .child(
                            div()
                                .absolute()
                                .top(px(40.0))
                                .right_0()
                                .bottom_0()
                                .w(px(SCROLLBAR_GUTTER))
                                .child(Scrollbar::vertical(&app.scroll_handle)),
                        )
                        // Horizontal scrollbar pinned to visible bottom edge
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .right(px(SCROLLBAR_GUTTER))
                                .bottom_0()
                                .h(px(12.0))
                                .child(Scrollbar::horizontal(&app.table_hscroll_handle)),
                        ),
                )
                // Smoothly animated right-hand Process Inspector drawer (width 0 <-> 316px + opacity)
                .when_some(
                    show_inspector_slot.then_some(inspector_proc).flatten(),
                    |el, proc| {
                        let anim_w = (INSPECTOR_FULL_WIDTH * insp_frac).max(0.0);
                        el.child(
                            div()
                                .w(px(anim_w))
                                .h_full()
                                .flex_shrink_0()
                                .overflow_hidden()
                                .opacity(insp_frac.clamp(0.0, 1.0))
                                .child(render_process_inspector(app, proc, &p, window, cx)),
                        )
                    },
                ),
        )
        .into_any_element()
}

/// Simplified Windows Task Manager "Less details" view showing only running windowed apps.
fn render_less_details_view(
    app: &mut RustMgrApp,
    window: &mut Window,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let p = app.palette.clone();
    let lang = app.prefs.language;
    let s = tr(lang);
    let app_indices = project_less_details_apps(&app.snapshot.processes);
    let selected_key = app.selected_process;
    let selected_proc = app.selected_process_info().cloned();

    let entity_menu_base = cx.entity();
    let selected_prio = app.selected_priority;
    let rows: Vec<_> = app_indices
        .into_iter()
        .filter_map(|idx| {
            let proc = app.snapshot.processes.get(idx)?.clone();
            let icon_img = proc
                .metadata
                .as_deref()
                .and_then(|m| m.icon.as_ref())
                .and_then(|ic| app.icon_cache.get_or_insert(ic, window));
            let is_selected = selected_key == Some(proc.key());
            let key = proc.key();
            let pid = proc.pid;
            let title = proc.display_name().to_string();
            let subtitle = proc.name.clone();
            let proc_for_menu = proc.clone();
            let cur_prio = selected_prio
                .filter(|(p_id, _)| *p_id == pid)
                .map(|(_, pr)| pr);
            let ent_menu = entity_menu_base.clone();
            Some(
                h_flex()
                    .id(("less-app-row", idx))
                    .w_full()
                    .h(px(44.0))
                    .px_4()
                    .gap_3()
                    .items_center()
                    .rounded(p.radius_control)
                    .bg(if is_selected {
                        p.row_selected_bg
                    } else {
                        gpui::transparent_black()
                    })
                    .border_1()
                    .border_color(if is_selected {
                        p.accent_border
                    } else {
                        gpui::transparent_black()
                    })
                    .cursor_pointer()
                    .hover(|st| {
                        if is_selected {
                            st
                        } else {
                            st.bg(p.row_hover_bg)
                        }
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_process_row(Some(key), Some(pid), None, None, cx);
                    }))
                    .child(render_icon_slot(icon_img, &p))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(p.text_primary)
                                    .child(ellipsis_text(title)),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_size(px(11.0))
                                    .text_color(p.text_muted)
                                    .child(ellipsis_text(subtitle)),
                            ),
                    )
                    .context_menu(move |menu, window, cx| {
                        populate_process_menu(
                            menu,
                            &proc_for_menu,
                            cur_prio,
                            lang,
                            ent_menu.clone(),
                            window,
                            cx,
                        )
                    }),
            )
        })
        .collect();

    let entity_action = cx.entity();

    v_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(
            div()
                .id("less-details-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .child(
                    v_flex()
                        .w_full()
                        .pl_4()
                        .pr(px(22.0))
                        .py_3()
                        .gap_1()
                        .children(rows),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .h(px(48.0))
                .px_4()
                .items_center()
                .justify_between()
                .bg(p.header_bg)
                .border_t_1()
                .border_color(p.border_subtle)
                .child(
                    Button::new("less-more-details-btn")
                        .outline()
                        .small()
                        .icon(Icon::new(AppIcon::Maximize2))
                        .label(s.more_details)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_less_details(false, cx);
                        })),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("less-run-task-btn")
                                .outline()
                                .small()
                                .icon(Icon::new(AppIcon::Terminal))
                                .label(s.run_new_task)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_run_task_dialog(window, cx);
                                })),
                        )
                        .when_some(selected_proc, |el, sel| {
                            let is_exp = is_windows_explorer(&sel.name);
                            let pid = sel.pid;
                            let name = sel.name.clone();
                            el.child(
                                Button::new("less-end-or-restart")
                                    .small()
                                    .map(|b| if is_exp { b.primary() } else { b.danger() })
                                    .icon(Icon::new(if is_exp {
                                        AppIcon::RefreshCw
                                    } else {
                                        AppIcon::Power
                                    }))
                                    .label(if is_exp {
                                        s.restart_explorer
                                    } else {
                                        s.end_task
                                    })
                                    .on_click(move |_, window, cx| {
                                        entity_action.update(cx, |this, cx| {
                                            if is_exp {
                                                this.action_restart_explorer(pid, window, cx);
                                            } else {
                                                this.action_kill(pid, name.clone(), window, cx);
                                            }
                                        });
                                    }),
                            )
                        }),
                ),
        )
}

fn render_toolbar(
    app: &RustMgrApp,
    selected: Option<&ProcessInfo>,
    avail_width: f32,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let is_searching = !app.search_query.trim().is_empty();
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
    let selected_owned = selected.cloned();
    let selected_prio = selected.and_then(|sel| {
        app.selected_priority
            .filter(|(pid, _)| *pid == sel.pid)
            .map(|(_, pr)| pr)
    });

    let count_text = if is_searching {
        format!(
            "{} / {}",
            app.projected.matched_process_count, app.projected.total_process_count
        )
    } else {
        format!("{} {}", app.projected.total_process_count, s.processes_word)
    };

    let view_tabs = TabBar::new("proc-view-mode")
        .segmented()
        .small()
        .selected_index(mode_idx)
        .children(
            ProcessViewMode::ALL
                .into_iter()
                .map(|mode| Tab::new().label(mode.label_i18n(lang))),
        )
        .on_click(move |&idx, window, cx| {
            if let Some(&mode) = ProcessViewMode::ALL.get(idx) {
                entity_mode.update(cx, |this, cx| {
                    this.set_view_mode(mode, window, cx);
                });
            }
        });

    let group_btn = Button::new("toolbar-group-by-type")
        .small()
        .disabled(!can_group_by_type)
        .map(|btn| {
            if group_by_type && can_group_by_type {
                btn.primary()
            } else {
                btn.outline()
            }
        })
        .icon(Icon::new(AppIcon::FolderTree))
        .when(
            layout_mode != ToolbarLayoutMode::TwoRowCompactGroup,
            |btn| btn.label(s.group_by_type),
        )
        .tooltip(s.group_by_type_tip)
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_toolbar_group_by_type(cx);
        }));

    let search_el = div()
        .flex_1()
        .min_w(px(150.0))
        .max_w(if layout_mode == ToolbarLayoutMode::SingleRow {
            px(240.0)
        } else {
            px(360.0)
        })
        .child(
            Input::new(&app.search_input)
                .small()
                .cleanable(true)
                .prefix(
                    Icon::new(IconName::Search)
                        .xsmall()
                        .text_color(p.text_muted),
                ),
        );

    let count_el = div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .font_features(tabular_font_features())
        .text_size(px(12.0))
        .text_color(if is_searching { p.accent } else { p.text_muted })
        .child(count_text);

    let actions_el = h_flex()
        .flex_shrink_0()
        .items_center()
        .gap_1p5()
        .child(
            Button::new("toolbar-run-new-task")
                .outline()
                .small()
                .icon(Icon::new(AppIcon::Terminal))
                .label(s.run_new_task)
                .tooltip(s.run_new_task_tip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_run_task_dialog(window, cx);
                })),
        )
        .when_some(selected_owned.clone(), |el, sel| {
            let pid = sel.pid;
            let name = sel.name.clone();
            let is_exp = is_windows_explorer(&name);
            el.child(
                Button::new("toolbar-end-task")
                    .small()
                    .map(|btn| if is_exp { btn.primary() } else { btn.danger() })
                    .icon(Icon::new(if is_exp {
                        AppIcon::RefreshCw
                    } else {
                        AppIcon::Power
                    }))
                    .label(if is_exp {
                        s.restart_explorer
                    } else {
                        s.end_task
                    })
                    .tooltip(if is_exp {
                        s.restart_explorer_tip
                    } else {
                        s.end_task_tip
                    })
                    .on_click(move |_, window, cx| {
                        entity_action.update(cx, |this, cx| {
                            if is_exp {
                                this.action_restart_explorer(pid, window, cx);
                            } else {
                                this.action_kill(pid, name.clone(), window, cx);
                            }
                        });
                    }),
            )
        })
        .child(
            Button::new("toolbar-proc-actions")
                .ghost()
                .small()
                .icon(Icon::new(IconName::Ellipsis))
                .disabled(selected_owned.is_none())
                .tooltip(s.more_actions_tip)
                .dropdown_menu_with_anchor(Corner::TopRight, move |menu, window, cx| {
                    if let Some(ref proc) = selected_owned {
                        populate_process_menu(
                            menu,
                            proc,
                            selected_prio,
                            lang,
                            entity_menu.clone(),
                            window,
                            cx,
                        )
                    } else {
                        menu.label(s.no_process_selected)
                    }
                }),
        )
        .child(
            Button::new("toolbar-toggle-inspector")
                .ghost()
                .small()
                .icon(Icon::new(if app.prefs.show_process_inspector {
                    IconName::PanelRightClose
                } else {
                    IconName::PanelRightOpen
                }))
                .tooltip(s.toggle_inspector_tip)
                .on_click(cx.listener(|this, _, _, cx| {
                    let next = !this.prefs.show_process_inspector;
                    this.set_show_inspector(next, cx);
                })),
        );

    if layout_mode == ToolbarLayoutMode::SingleRow {
        h_flex()
            .w_full()
            .h(px(44.0))
            .flex_shrink_0()
            .overflow_hidden()
            .items_center()
            .justify_between()
            .px_3()
            .gap_2p5()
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
                    .child(count_el),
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
            .gap_1p5()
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
                    .gap_2p5()
                    .child(search_el)
                    .child(count_el),
            )
            .into_any_element()
    }
}

fn render_table_header(
    app: &RustMgrApp,
    cw: ProcessColumnWidths,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let snap = &app.snapshot;
    let s = tr(app.prefs.language);
    let sort_col = app.sort_column;
    let sort_dir = app.sort_direction;
    let resizing_col = app.resizing_column.map(|(c, _, _)| c);
    let tnum = tabular_font_features();

    let sort_icon = |col: UiSortColumn| -> Option<IconName> {
        if sort_col == col {
            Some(match sort_dir {
                SortDirection::Ascending => IconName::ChevronUp,
                SortDirection::Descending => IconName::ChevronDown,
            })
        } else {
            None
        }
    };

    let resize_handle = |id: &'static str, rcol: ResizableColumn, cur_width: f32| {
        let is_active = resizing_col == Some(rcol);
        div()
            .id(id)
            .w(px(7.0))
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if ev.click_count >= 2 {
                        this.reset_single_column_width(rcol, cx);
                    } else {
                        this.begin_column_resize(rcol, f32::from(ev.position.x), cur_width, cx);
                    }
                }),
            )
            .child(
                div()
                    .w(if is_active { px(2.0) } else { px(1.0) })
                    .h(if is_active { px(26.0) } else { px(20.0) })
                    .rounded_full()
                    .bg(if is_active { p.accent } else { p.divider }),
            )
    };

    let header_cell = |id: &'static str,
                       resize_id: &'static str,
                       rcol: ResizableColumn,
                       width: f32,
                       label: &'static str,
                       summary: Option<String>,
                       col: UiSortColumn| {
        let is_sorted = col == sort_col;
        let icon = sort_icon(col);
        h_flex()
            .w(px(width))
            .flex_shrink_0()
            .h_full()
            .items_center()
            .child(
                v_flex()
                    .id(id)
                    .flex_1()
                    .min_w_0()
                    .justify_center()
                    .items_end()
                    .pl_1p5()
                    .pr_1()
                    .h_full()
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(|st| st.bg(p.row_hover_bg))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_sort(col, cx);
                    }))
                    .when_some(summary, |el, sum| {
                        el.child(
                            div()
                                .w_full()
                                .text_right()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .font_features(tnum.clone())
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(if is_sorted { p.accent } else { p.text_primary })
                                .child(sum),
                        )
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_end()
                            .gap(px(2.0))
                            .overflow_hidden()
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_size(px(11.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(if is_sorted { p.accent } else { p.text_muted })
                                    .child(label),
                            )
                            .when_some(icon, |el, ic| {
                                el.child(
                                    Icon::new(ic)
                                        .size(px(11.0))
                                        .flex_shrink_0()
                                        .text_color(p.accent),
                                )
                            }),
                    ),
            )
            .child(resize_handle(resize_id, rcol, width))
    };

    let name_sorted = sort_col == UiSortColumn::Core(ProcessSortColumn::Name);

    h_flex()
        .items_center()
        .w_full()
        .h(px(40.0))
        .flex_shrink_0()
        .pr(px(SCROLLBAR_GUTTER))
        .bg(p.header_bg)
        .border_b_1()
        .border_color(p.border_subtle)
        // Name column (resizable!)
        .child(
            h_flex()
                .w(px(cw.name))
                .flex_shrink_0()
                .h_full()
                .items_center()
                .child(
                    h_flex()
                        .id("hdr-name")
                        .items_center()
                        .gap_1()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .px_3()
                        .overflow_hidden()
                        .cursor_pointer()
                        .hover(|st| st.bg(p.row_hover_bg))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_sort(UiSortColumn::Core(ProcessSortColumn::Name), cx);
                        }))
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_size(px(11.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(if name_sorted {
                                    p.accent
                                } else {
                                    p.text_secondary
                                })
                                .child(s.col_name),
                        )
                        .when_some(
                            sort_icon(UiSortColumn::Core(ProcessSortColumn::Name)),
                            |el, ic| el.child(Icon::new(ic).size(px(11.0)).text_color(p.accent)),
                        ),
                )
                .child(resize_handle("res-name", ResizableColumn::Name, cw.name)),
        )
        .child(header_cell(
            "hdr-pid",
            "res-pid",
            ResizableColumn::Pid,
            cw.pid,
            s.col_pid,
            None,
            UiSortColumn::Core(ProcessSortColumn::Pid),
        ))
        .child(header_cell(
            "hdr-status",
            "res-status",
            ResizableColumn::Status,
            cw.status,
            s.col_status,
            None,
            UiSortColumn::Core(ProcessSortColumn::Status),
        ))
        .child(header_cell(
            "hdr-cpu",
            "res-cpu",
            ResizableColumn::Cpu,
            cw.cpu,
            s.col_cpu,
            Some(format_percent_int(snap.cpu.total_percent)),
            UiSortColumn::Core(ProcessSortColumn::Cpu),
        ))
        .child(header_cell(
            "hdr-mem",
            "res-mem",
            ResizableColumn::Memory,
            cw.memory,
            s.col_memory,
            Some(format_percent_int(snap.memory.usage_percent)),
            UiSortColumn::Core(ProcessSortColumn::MemoryPrivate),
        ))
        .child(header_cell(
            "hdr-disk",
            "res-disk",
            ResizableColumn::Disk,
            cw.disk,
            s.col_disk,
            Some(format_percent_int(snap.disk.total_active_percent)),
            UiSortColumn::Core(ProcessSortColumn::DiskTotal),
        ))
        .child(header_cell(
            "hdr-gpu",
            "res-gpu",
            ResizableColumn::Gpu,
            cw.gpu,
            s.col_gpu,
            Some(format_percent_int(snap.gpu.overall_percent)),
            UiSortColumn::Gpu,
        ))
        .child(header_cell(
            "hdr-threads",
            "res-threads",
            ResizableColumn::Threads,
            cw.threads,
            s.col_threads,
            None,
            UiSortColumn::Core(ProcessSortColumn::Threads),
        ))
        // Clean flexible spacer fills any remaining width on ultrawide screens
        .child(div().flex_1().min_w_0().h_full())
}

fn render_visible_rows(
    app: &mut RustMgrApp,
    range: Range<usize>,
    total_mem_bytes: u64,
    cw: ProcessColumnWidths,
    window: &mut Window,
    cx: &mut Context<RustMgrApp>,
) -> Vec<gpui::AnyElement> {
    let p = app.palette.clone();
    let lang = app.prefs.language;
    let selected_key = app.selected_process;
    let selected_group = app.selected_group_key.clone();
    let selected_prio = app.selected_priority;
    let entity = cx.entity();
    let mut items = Vec::with_capacity(range.end.saturating_sub(range.start));

    for row_idx in range {
        let Some(row) = app.projected.rows.get(row_idx).cloned() else {
            continue;
        };
        let element = match row {
            ProcessDisplayRow::CategoryHeader {
                category,
                group_count,
                process_count,
            } => render_category_row(row_idx, category, group_count, process_count, lang, &p)
                .into_any_element(),
            ProcessDisplayRow::GroupHeader {
                group_key,
                display_name,
                representative_index,
                member_count,
                expanded,
                expand_progress,
                total_cpu_percent,
                total_memory_private_bytes,
                total_disk_bytes_per_sec,
                total_gpu_percent,
                total_threads,
            } => {
                let rep_proc = app.snapshot.processes.get(representative_index).cloned();
                let icon_img = rep_proc
                    .as_ref()
                    .and_then(|pr| pr.metadata.as_deref())
                    .and_then(|m| m.icon.as_ref())
                    .and_then(|ic| app.icon_cache.get_or_insert(ic, window));
                let is_group_selected = selected_group.as_deref() == Some(group_key.as_str());
                render_group_row(
                    row_idx,
                    group_key,
                    display_name,
                    rep_proc,
                    icon_img,
                    member_count,
                    expanded,
                    expand_progress,
                    is_group_selected,
                    total_cpu_percent,
                    total_memory_private_bytes,
                    total_disk_bytes_per_sec,
                    total_gpu_percent,
                    total_threads,
                    total_mem_bytes,
                    cw,
                    selected_prio,
                    lang,
                    entity.clone(),
                    &p,
                    cx,
                )
                .into_any_element()
            }
            ProcessDisplayRow::Process {
                index,
                depth,
                has_children,
                expanded,
                search_field,
                anim_progress,
                ..
            } => {
                let Some(proc) = app.snapshot.processes.get(index).cloned() else {
                    continue;
                };
                let gpu_pct = app
                    .snapshot
                    .gpu
                    .per_process_gpu_percent
                    .get(&proc.pid)
                    .copied()
                    .unwrap_or(0.0);
                let icon_img = proc
                    .metadata
                    .as_deref()
                    .and_then(|m| m.icon.as_ref())
                    .and_then(|ic| app.icon_cache.get_or_insert(ic, window));
                let is_selected = selected_group.is_none() && selected_key == Some(proc.key());
                let cur_prio = selected_prio
                    .filter(|(pid, _)| *pid == proc.pid)
                    .map(|(_, pr)| pr);
                render_process_row(
                    row_idx,
                    proc,
                    gpu_pct,
                    icon_img,
                    depth,
                    has_children,
                    expanded,
                    search_field,
                    anim_progress,
                    is_selected,
                    total_mem_bytes,
                    cw,
                    cur_prio,
                    lang,
                    entity.clone(),
                    &p,
                    cx,
                )
                .into_any_element()
            }
        };
        items.push(element);
    }
    items
}

fn render_category_row(
    row_idx: usize,
    category: sys_core::process::ProcessCategory,
    group_count: usize,
    process_count: usize,
    lang: Language,
    p: &ThemePalette,
) -> impl IntoElement {
    h_flex()
        .id(("cat-row", row_idx))
        .items_center()
        .gap_2()
        .h(p.row_height)
        .w_full()
        .px_3()
        .pr(px(SCROLLBAR_GUTTER))
        .bg(p.header_bg.alpha(0.78))
        .border_b_1()
        .border_color(p.divider)
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(p.text_secondary)
                .child(category_label_i18n(category, lang)),
        )
        .child(
            div()
                .font_features(tabular_font_features())
                .text_size(px(11.0))
                .text_color(p.text_muted)
                .child(format!("{group_count} ({process_count})")),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_group_row(
    row_idx: usize,
    group_key: String,
    display_name: String,
    rep_proc: Option<ProcessInfo>,
    icon_img: Option<std::sync::Arc<gpui::RenderImage>>,
    member_count: usize,
    expanded: bool,
    expand_progress: f32,
    is_selected: bool,
    total_cpu: f32,
    total_mem: u64,
    total_disk: u64,
    total_gpu: f32,
    total_threads: u32,
    system_mem_bytes: u64,
    cw: ProcessColumnWidths,
    selected_prio: Option<(u32, ProcessPriority)>,
    lang: Language,
    entity: Entity<RustMgrApp>,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let base_bg = if is_selected {
        p.row_selected_bg
    } else if row_idx.is_multiple_of(2) {
        gpui::transparent_black()
    } else {
        p.row_alt_bg
    };
    let cpu_heat = p.heat_cell_bg(heat_ratio(f64::from(total_cpu), 45.0));
    let mem_heat = p.heat_cell_bg(heat_ratio(
        total_mem as f64,
        (system_mem_bytes as f64) * 0.12,
    ));
    let disk_heat = p.heat_cell_bg(heat_ratio(total_disk as f64, 20.0 * 1024.0 * 1024.0));
    let gpu_heat = p.heat_cell_bg(heat_ratio(f64::from(total_gpu), 50.0));

    let toggle_key_chevron = group_key.clone();
    let toggle_key_dbl = group_key.clone();
    let select_group_key = group_key.clone();
    let rep_key = rep_proc.as_ref().map(ProcessInfo::key);
    let rep_pid = rep_proc.as_ref().map(|pr| pr.pid);
    // Smoothly rotate chevron 0° -> 90° during group expansion/collapse!
    let chevron_radians = gpui::radians(expand_progress * std::f32::consts::FRAC_PI_2);

    let row = h_flex()
        .id(("group-row", row_idx))
        .relative()
        .items_center()
        .h(p.row_height)
        .w_full()
        .pr(px(SCROLLBAR_GUTTER))
        .bg(base_bg)
        .border_b_1()
        .border_color(p.divider.alpha(0.55))
        .when(is_selected, |el| {
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(3.0))
                    .bottom(px(3.0))
                    .w(px(2.5))
                    .rounded_r(px(2.0))
                    .bg(p.accent),
            )
        })
        .cursor_pointer()
        .hover(|st| {
            if is_selected {
                st
            } else {
                st.bg(p.row_hover_bg)
            }
        })
        // Single-click selects the main/root process of the group; double-click expands/collapses!
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                this.select_process_row(
                    rep_key,
                    rep_pid,
                    Some(select_group_key.clone()),
                    Some(row_idx),
                    cx,
                );
                if ev.click_count >= 2 {
                    this.toggle_group_expanded(toggle_key_dbl.clone(), cx);
                }
            }),
        )
        .child(
            h_flex()
                .items_center()
                .w(px(cw.name))
                .flex_shrink_0()
                .pl_2()
                .pr_2()
                .gap_1p5()
                .overflow_hidden()
                // Dedicated disclosure chevron button (click toggles expand without interfering with selection)
                .child(
                    div()
                        .id(("group-chevron", row_idx))
                        .size(px(18.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .hover(|st| st.bg(p.elevated_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_group_expanded(toggle_key_chevron.clone(), cx);
                        }))
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(px(12.0))
                                .rotate(chevron_radians)
                                .text_color(if expanded { p.accent } else { p.text_muted }),
                        ),
                )
                .child(render_icon_slot(icon_img, p))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_primary)
                        .child(ellipsis_text(display_name)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_features(tabular_font_features())
                        .text_size(px(11.0))
                        .text_color(p.text_muted)
                        .child(format!("({member_count})")),
                ),
        )
        .child(metric_cell(
            cw.pid,
            rep_pid.map_or_else(|| "—".to_string(), |id| id.to_string()),
            None,
            p.text_muted,
            true,
        ))
        .child(metric_cell(
            cw.status,
            String::new(),
            None,
            p.text_muted,
            false,
        ))
        .child(metric_cell(
            cw.cpu,
            format_percent(total_cpu),
            cpu_heat,
            if total_cpu < 0.05 {
                p.text_muted
            } else {
                p.text_primary
            },
            false,
        ))
        .child(metric_cell(
            cw.memory,
            format_memory_compact(total_mem),
            mem_heat,
            p.text_primary,
            false,
        ))
        .child(metric_cell(
            cw.disk,
            if total_disk == 0 {
                "0 B/s".to_string()
            } else {
                format_rate(total_disk)
            },
            disk_heat,
            if total_disk == 0 {
                p.text_muted
            } else {
                p.text_primary
            },
            false,
        ))
        .child(metric_cell(
            cw.gpu,
            format_percent(total_gpu),
            gpu_heat,
            if total_gpu < 0.05 {
                p.text_muted
            } else {
                p.text_primary
            },
            false,
        ))
        .child(metric_cell(
            cw.threads,
            total_threads.to_string(),
            None,
            p.text_secondary,
            false,
        ))
        .child(div().flex_1().min_w_0().h_full());

    row.context_menu(move |menu, window, cx| {
        if let Some(ref rep) = rep_proc {
            let cur_prio = selected_prio
                .filter(|(pid, _)| *pid == rep.pid)
                .map(|(_, pr)| pr);
            populate_process_menu(menu, rep, cur_prio, lang, entity.clone(), window, cx)
        } else {
            menu
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn render_process_row(
    row_idx: usize,
    proc: ProcessInfo,
    gpu_pct: f32,
    icon_img: Option<std::sync::Arc<gpui::RenderImage>>,
    depth: usize,
    has_children: bool,
    expanded: bool,
    search_field: Option<SearchMatchField>,
    anim_progress: f32,
    is_selected: bool,
    system_mem_bytes: u64,
    cw: ProcessColumnWidths,
    cur_prio: Option<ProcessPriority>,
    lang: Language,
    entity: Entity<RustMgrApp>,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let key = proc.key();
    let display = proc.display_name().to_string();
    // Only show secondary `.exe` filename when the Name column is wide enough to read comfortably.
    let show_image_sub = cw.name >= 240.0 && !display.eq_ignore_ascii_case(&proc.name);
    let disk_bps = proc.disk_total_bytes_per_sec();

    let base_bg = if is_selected {
        p.row_selected_bg
    } else if row_idx.is_multiple_of(2) {
        gpui::transparent_black()
    } else {
        p.row_alt_bg
    };

    let cpu_heat = if proc.pid == 0 {
        None
    } else {
        p.heat_cell_bg(heat_ratio(f64::from(proc.cpu_percent), 35.0))
    };
    let mem_heat = p.heat_cell_bg(heat_ratio(
        proc.memory_private_bytes as f64,
        (system_mem_bytes as f64) * 0.10,
    ));
    let disk_heat = p.heat_cell_bg(heat_ratio(disk_bps as f64, 15.0 * 1024.0 * 1024.0));
    let gpu_heat = p.heat_cell_bg(heat_ratio(f64::from(gpu_pct), 45.0));

    let slide_px = (1.0 - anim_progress.clamp(0.0, 1.0)) * 10.0;
    let indent_px = (depth.min(8) as f32) * 16.0;
    let proc_for_ctx = proc.clone();
    let proc_pid = proc.pid;

    h_flex()
        .id(("proc-row", row_idx))
        .relative()
        .items_center()
        .h(p.row_height)
        .w_full()
        .pr(px(SCROLLBAR_GUTTER))
        .bg(base_bg)
        .opacity(anim_progress.clamp(0.15, 1.0))
        .border_b_1()
        .border_color(p.divider.alpha(0.45))
        .when(is_selected, |el| {
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(3.0))
                    .bottom(px(3.0))
                    .w(px(2.5))
                    .rounded_r(px(2.0))
                    .bg(p.accent),
            )
        })
        .cursor_pointer()
        .hover(|st| {
            if is_selected {
                st
            } else {
                st.bg(p.row_hover_bg)
            }
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.select_process_row(Some(key), Some(proc_pid), None, Some(row_idx), cx);
        }))
        .child(
            h_flex()
                .items_center()
                .w(px(cw.name))
                .flex_shrink_0()
                .pl(px(12.0 + indent_px + slide_px))
                .pr_2()
                .gap_2()
                .overflow_hidden()
                .when(has_children, |el| {
                    el.child(
                        div()
                            .id(("tree-toggle", row_idx))
                            .w(px(16.0))
                            .h(px(16.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(3.0))
                            .hover(|st| st.bg(p.elevated_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_tree_node(key, cx);
                            }))
                            .child(
                                Icon::new(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(11.0))
                                .text_color(p.text_secondary),
                            ),
                    )
                })
                .child(render_icon_slot(icon_img, p))
                .child({
                    let text_color = if proc.status == ProcessStatus::Suspended {
                        p.text_muted
                    } else {
                        p.text_primary
                    };
                    let label_el = if show_image_sub {
                        ellipsis_text_with_suffix(display, proc.name.clone(), p.text_muted)
                    } else {
                        ellipsis_text(display)
                    };
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(px(12.5))
                        .text_color(text_color)
                        .child(label_el)
                })
                .when_some(search_field, |el, field| {
                    let s = tr(lang);
                    let tag = match field {
                        SearchMatchField::Name => None,
                        SearchMatchField::Pid => Some("PID"),
                        SearchMatchField::Description => Some(s.search_badge_desc),
                        SearchMatchField::ExePath => Some(s.search_badge_path),
                    };
                    el.when_some(tag, |el, t| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .px_1p5()
                                .py(px(0.5))
                                .rounded(p.radius_badge)
                                .bg(p.accent_soft)
                                .text_size(px(10.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.accent)
                                .child(t),
                        )
                    })
                }),
        )
        .child(metric_cell(
            cw.pid,
            proc.pid.to_string(),
            None,
            p.text_secondary,
            true,
        ))
        .child(render_status_cell(cw.status, proc.status, lang, p))
        .child(metric_cell(
            cw.cpu,
            format_percent(proc.cpu_percent),
            cpu_heat,
            if proc.cpu_percent < 0.05 {
                p.text_muted
            } else {
                p.text_primary
            },
            false,
        ))
        .child(metric_cell(
            cw.memory,
            format_memory_compact(proc.memory_private_bytes),
            mem_heat,
            p.text_primary,
            false,
        ))
        .child(metric_cell(
            cw.disk,
            if disk_bps == 0 {
                "0 B/s".to_string()
            } else {
                format_rate(disk_bps)
            },
            disk_heat,
            if disk_bps == 0 {
                p.text_muted
            } else {
                p.text_primary
            },
            false,
        ))
        .child(metric_cell(
            cw.gpu,
            format_percent(gpu_pct),
            gpu_heat,
            if gpu_pct < 0.05 {
                p.text_muted
            } else {
                p.text_primary
            },
            false,
        ))
        .child(metric_cell(
            cw.threads,
            proc.thread_count.to_string(),
            None,
            p.text_secondary,
            false,
        ))
        .child(div().flex_1().min_w_0().h_full())
        .context_menu(move |menu, window, cx| {
            populate_process_menu(
                menu,
                &proc_for_ctx,
                cur_prio,
                lang,
                entity.clone(),
                window,
                cx,
            )
        })
}

pub(crate) fn render_icon_slot(
    icon_img: Option<std::sync::Arc<gpui::RenderImage>>,
    p: &ThemePalette,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(16.0))
        .flex_shrink_0()
        .map(|el| match icon_img {
            Some(render_img) => el.child(img(render_img).size(px(16.0))),
            None => el.child(
                div()
                    .size(px(14.0))
                    .rounded(px(3.0))
                    .bg(p.elevated_bg)
                    .border_1()
                    .border_color(p.border_subtle),
            ),
        })
}

fn render_status_cell(
    width: f32,
    status: ProcessStatus,
    lang: Language,
    p: &ThemePalette,
) -> impl IntoElement {
    let badge = match status {
        ProcessStatus::Running => None,
        ProcessStatus::Suspended => {
            Some((status_label_i18n(status, lang), p.warning, p.warning_soft))
        }
        ProcessStatus::EfficiencyMode => Some((status_label_i18n(status, lang), p.eco, p.eco_soft)),
    };
    h_flex()
        .items_center()
        .justify_end()
        .w(px(width))
        .flex_shrink_0()
        .px_2()
        .h_full()
        .overflow_hidden()
        .when_some(badge, |el, (label, fg, bg)| {
            el.child(
                div()
                    .min_w_0()
                    .max_w_full()
                    .overflow_hidden()
                    .px_1p5()
                    .py(px(1.0))
                    .rounded(p.radius_badge)
                    .bg(bg)
                    .text_size(px(10.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(ellipsis_text(label)),
            )
        })
}

pub(crate) fn metric_cell(
    width: f32,
    text: String,
    heat_bg: Option<gpui::Hsla>,
    text_color: gpui::Hsla,
    mono: bool,
) -> impl IntoElement {
    h_flex()
        .items_center()
        .justify_end()
        .w(px(width))
        .flex_shrink_0()
        .h_full()
        .px_2()
        .overflow_hidden()
        .when_some(heat_bg, |el, bg| el.bg(bg))
        .child(
            div()
                .min_w_0()
                .max_w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .when(mono, |el| el.font_family(crate::assets::MONO_FONT_FAMILY))
                .font_features(tabular_font_features())
                .text_size(px(12.0))
                .text_color(text_color)
                .child(text),
        )
}

/// Redesigned Process Inspector drawer (316px wide, generous right scrollbar gutter,
/// scannable 2x2 live vitals tiles, ergonomic action rows, and grouped surface blocks).
fn render_process_inspector(
    app: &mut RustMgrApp,
    proc: ProcessInfo,
    p: &ThemePalette,
    window: &mut Window,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let icon_img = proc
        .metadata
        .as_deref()
        .and_then(|m| m.icon.as_ref())
        .and_then(|ic| app.icon_cache.get_or_insert(ic, window));
    let meta = proc.metadata.as_deref();
    let exe_path = meta.and_then(|m| m.exe_path.clone());
    let exe_str = exe_path
        .as_ref()
        .map(|ep| ep.display().to_string())
        .unwrap_or_else(|| s.insp_protected.to_string());
    let company = meta
        .and_then(|m| m.company_name.as_deref())
        .filter(|val| !val.trim().is_empty())
        .unwrap_or("—")
        .to_string();
    let version = meta
        .and_then(|m| m.file_version.as_deref())
        .filter(|val| !val.trim().is_empty())
        .unwrap_or("—")
        .to_string();
    let gpu_pct = app
        .snapshot
        .gpu
        .per_process_gpu_percent
        .get(&proc.pid)
        .copied()
        .unwrap_or(0.0);
    let is_exp = is_windows_explorer(&proc.name);
    let is_suspended = proc.status == ProcessStatus::Suspended;
    let is_eco = proc.status == ProcessStatus::EfficiencyMode;

    let pid = proc.pid;
    let name_for_kill = proc.name.clone();
    let name_for_tree = proc.name.clone();
    let name_for_aff = proc.name.clone();
    let name_for_loc = proc.name.clone();
    let name_for_susp = proc.name.clone();
    let name_for_eco = proc.name.clone();
    let path_for_copy = exe_str.clone();
    let path_for_open = exe_path.clone();
    let tnum = tabular_font_features();

    let stat_tile = |label: &'static str, value: String, color: gpui::Hsla| {
        v_flex()
            .px_2p5()
            .py_2()
            .gap(px(2.0))
            .min_w_0()
            .rounded(p.radius_control)
            .bg(p.surface_bg)
            .border_1()
            .border_color(p.border_subtle)
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(p.text_muted)
                    .child(label),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .font_features(tnum.clone())
                    .text_size(px(14.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(ellipsis_text(value)),
            )
    };

    let kv_row = |label: &'static str, value: String| {
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .py(px(3.5))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.5))
                    .text_color(p.text_muted)
                    .child(label),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .font_features(tnum.clone())
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p.text_primary)
                    .child(ellipsis_text(value)),
            )
    };

    let user_lbl = proc.username.clone().unwrap_or_else(|| "—".to_string());

    v_flex()
        .id("process-inspector-drawer")
        .w(px(INSPECTOR_FULL_WIDTH))
        .flex_shrink_0()
        .h_full()
        .bg(p.sidebar_bg)
        .border_l_1()
        .border_color(p.border_subtle)
        .overflow_hidden()
        // Header
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .px_4()
                .py_3()
                .border_b_1()
                .border_color(p.divider)
                .gap_2()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2p5()
                        .flex_1()
                        .min_w_0()
                        .child(render_icon_slot(icon_img, p))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_size(px(13.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.text_primary)
                                        .child(ellipsis_text(proc.display_name().to_string())),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .font_family(p.font_mono)
                                        .text_size(px(11.0))
                                        .text_color(p.text_muted)
                                        .child(ellipsis_text(format!(
                                            "PID {} · PPID {} · {}",
                                            proc.pid, proc.parent_pid, user_lbl
                                        ))),
                                ),
                        ),
                )
                .child(
                    Button::new("inspector-close")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Close))
                        .tooltip(s.insp_close_tip)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_show_inspector(false, cx);
                        })),
                ),
        )
        // Scrollable metrics body with generous 22px right gutter so scrollbar never touches text
        .child(
            div()
                .id("inspector-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .child(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .pl_4()
                        .pr(px(22.0))
                        .py_3p5()
                        .gap_3p5()
                        // 2x2 Live Vitals Tiles
                        .child(
                            div()
                                .grid()
                                .grid_cols(2)
                                .gap_2()
                                .child(stat_tile(
                                    s.col_cpu,
                                    format_percent(proc.cpu_percent),
                                    p.chart_cpu,
                                ))
                                .child(stat_tile(
                                    s.col_memory,
                                    format_memory_compact(proc.memory_private_bytes),
                                    p.chart_memory,
                                ))
                                .child(stat_tile(
                                    s.col_disk,
                                    format_rate(proc.disk_total_bytes_per_sec()),
                                    p.chart_disk,
                                ))
                                .child(stat_tile(s.col_gpu, format_percent(gpu_pct), p.chart_gpu)),
                        )
                        // Balanced action controls (2 clean rows)
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .child(
                                            Button::new("insp-primary-kill-or-restart")
                                                .flex_1()
                                                .xsmall()
                                                .map(
                                                    |b| {
                                                        if is_exp {
                                                            b.primary()
                                                        } else {
                                                            b.danger()
                                                        }
                                                    },
                                                )
                                                .icon(Icon::new(if is_exp {
                                                    AppIcon::RefreshCw
                                                } else {
                                                    AppIcon::Power
                                                }))
                                                .label(if is_exp {
                                                    s.restart_explorer
                                                } else {
                                                    s.end_task
                                                })
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        if is_exp {
                                                            this.action_restart_explorer(
                                                                pid, window, cx,
                                                            );
                                                        } else {
                                                            this.action_kill(
                                                                pid,
                                                                name_for_kill.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        }
                                                    },
                                                )),
                                        )
                                        .when(!is_exp, |el| {
                                            el.child(
                                                Button::new("insp-kill-tree")
                                                    .flex_1()
                                                    .outline()
                                                    .xsmall()
                                                    .icon(
                                                        Icon::new(AppIcon::ListTree)
                                                            .text_color(p.danger),
                                                    )
                                                    .label(s.insp_end_tree)
                                                    .tooltip(s.insp_end_tree_tip)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.action_kill_tree(
                                                                pid,
                                                                name_for_tree.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .grid()
                                        .grid_cols(2)
                                        .gap_1p5()
                                        .child(
                                            Button::new("insp-suspend")
                                                .outline()
                                                .xsmall()
                                                .icon(Icon::new(if is_suspended {
                                                    AppIcon::Play
                                                } else {
                                                    AppIcon::Pause
                                                }))
                                                .label(if is_suspended {
                                                    s.resume
                                                } else {
                                                    s.pause
                                                })
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.action_toggle_suspend(
                                                            pid,
                                                            name_for_susp.clone(),
                                                            is_suspended,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        )
                                        .child(
                                            Button::new("insp-eco")
                                                .xsmall()
                                                .map(
                                                    |b| {
                                                        if is_eco {
                                                            b.primary()
                                                        } else {
                                                            b.outline()
                                                        }
                                                    },
                                                )
                                                .icon(Icon::new(AppIcon::Leaf))
                                                .label("EcoQoS")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.action_toggle_eco(
                                                            pid,
                                                            name_for_eco.clone(),
                                                            is_eco,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        )
                                        .child(
                                            Button::new("insp-affinity")
                                                .outline()
                                                .xsmall()
                                                .icon(Icon::new(AppIcon::Sliders))
                                                .label(s.insp_affinity)
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.open_affinity_dialog(
                                                            pid,
                                                            name_for_aff.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        )
                                        .child(
                                            Button::new("insp-folder")
                                                .outline()
                                                .xsmall()
                                                .icon(Icon::new(IconName::FolderOpen))
                                                .label(s.insp_folder)
                                                .disabled(exe_path.is_none())
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.action_open_location(
                                                            path_for_open.clone(),
                                                            name_for_loc.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        ),
                                ),
                        )
                        // Memory card
                        .child(
                            v_flex()
                                .px_3()
                                .py_2p5()
                                .gap(px(2.0))
                                .rounded(p.radius_control)
                                .bg(p.surface_bg)
                                .border_1()
                                .border_color(p.border_subtle)
                                .child(inspector_section_label(s.insp_memory, p))
                                .child(kv_row(
                                    s.insp_private,
                                    format_bytes(proc.memory_private_bytes),
                                ))
                                .child(kv_row(
                                    s.insp_working_set,
                                    format_bytes(proc.memory_working_set_bytes),
                                ))
                                .child(kv_row(
                                    s.insp_peak_ws,
                                    format_bytes(proc.memory_peak_working_set_bytes),
                                ))
                                .child(kv_row(
                                    s.insp_commit,
                                    format_bytes(proc.memory_commit_bytes),
                                )),
                        )
                        // Activity card
                        .child(
                            v_flex()
                                .px_3()
                                .py_2p5()
                                .gap(px(2.0))
                                .rounded(p.radius_control)
                                .bg(p.surface_bg)
                                .border_1()
                                .border_color(p.border_subtle)
                                .child(inspector_section_label(s.insp_activity, p))
                                .child(kv_row(
                                    s.insp_total_read,
                                    format_bytes(proc.total_read_bytes),
                                ))
                                .child(kv_row(
                                    s.insp_total_write,
                                    format_bytes(proc.total_write_bytes),
                                ))
                                .child(kv_row(s.col_threads, proc.thread_count.to_string()))
                                .child(kv_row(
                                    s.col_handles,
                                    format_count(u64::from(proc.handle_count)),
                                ))
                                .child(kv_row(s.insp_base_priority, proc.base_priority.to_string()))
                                .child(kv_row(s.insp_session, proc.session_id.to_string())),
                        )
                        // Image & Executable path card
                        .child(
                            v_flex()
                                .px_3()
                                .py_2p5()
                                .gap(px(2.0))
                                .rounded(p.radius_control)
                                .bg(p.surface_bg)
                                .border_1()
                                .border_color(p.border_subtle)
                                .child(inspector_section_label(s.insp_image, p))
                                .child(kv_row(s.insp_publisher, company))
                                .child(kv_row(s.insp_version, version))
                                .child(Divider::horizontal().my_1p5().color(p.divider))
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(p.text_muted)
                                                .child(s.insp_path),
                                        )
                                        .child(
                                            Button::new("insp-copy-path")
                                                .ghost()
                                                .xsmall()
                                                .icon(Icon::new(IconName::Copy))
                                                .tooltip(s.insp_copy_path)
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                path_for_copy.clone(),
                                                            ),
                                                        );
                                                        this.notify_info(
                                                            tr(this.prefs.language)
                                                                .notif_copied_path,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .font_family(p.font_mono)
                                        .text_size(px(10.5))
                                        .text_color(p.text_secondary)
                                        .child(exe_str),
                                ),
                        ),
                ),
        )
}

fn inspector_section_label(text: &'static str, p: &ThemePalette) -> impl IntoElement {
    div()
        .pb_1()
        .text_size(px(11.5))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(p.text_secondary)
        .child(text)
}

/// Builds a vertically centered icon (`13px` with balanced alignment inside 26px `PopupMenu` pills).
fn centered_menu_icon(icon: impl Into<Icon>) -> Icon {
    icon.into().size(px(13.5)).my_auto().mr_1()
}

/// Populates a native `gpui_component::menu::PopupMenu` with full localized process actions,
/// vertically centered icons on every row (including `Set Priority`), right-side checkmarks,
/// and safe `Restart` replacement for `explorer.exe`.
pub fn populate_process_menu(
    menu: PopupMenu,
    proc: &ProcessInfo,
    cur_prio: Option<ProcessPriority>,
    lang: Language,
    entity: Entity<RustMgrApp>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let s = tr(lang);
    let pid = proc.pid;
    let name = proc.name.clone();
    let is_exp = is_windows_explorer(&name);
    let exe_path = proc.metadata.as_deref().and_then(|m| m.exe_path.clone());
    let is_suspended = proc.status == ProcessStatus::Suspended;
    let is_eco = proc.status == ProcessStatus::EfficiencyMode;

    let e1 = entity.clone();
    let n1 = name.clone();
    let e2 = entity.clone();
    let n2 = name.clone();
    let e3 = entity.clone();
    let n3 = name.clone();
    let e4 = entity.clone();
    let n4 = name.clone();
    let e5 = entity.clone();
    let n5 = name.clone();
    let e6 = entity.clone();
    let n6 = name.clone();
    let e7 = entity.clone();
    let n7 = name.clone();
    let e8 = entity.clone();
    let e9 = entity.clone();
    let path_open = exe_path.clone();
    let path_copy = exe_path.clone();

    let mut menu = menu
        .check_side(Side::Right)
        .label(format!("{} (PID {})", proc.display_name(), pid))
        .separator();

    if is_exp {
        menu = menu.item(
            PopupMenuItem::new(s.restart_explorer)
                .icon(centered_menu_icon(AppIcon::RefreshCw))
                .on_click(move |_, window, cx| {
                    e1.update(cx, |this, cx| {
                        this.action_restart_explorer(pid, window, cx);
                    });
                }),
        );
    } else {
        menu = menu
            .item(
                PopupMenuItem::new(s.end_task)
                    .icon(centered_menu_icon(AppIcon::Power))
                    .on_click(move |_, window, cx| {
                        e1.update(cx, |this, cx| {
                            this.action_kill(pid, n1.clone(), window, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new(s.ctx_end_tree)
                    .icon(centered_menu_icon(AppIcon::ListTree))
                    .on_click(move |_, window, cx| {
                        e2.update(cx, |this, cx| {
                            this.action_kill_tree(pid, n2.clone(), window, cx);
                        });
                    }),
            );
    }

    menu.separator()
        .item(
            PopupMenuItem::new(if is_suspended {
                s.ctx_resume
            } else {
                s.ctx_suspend
            })
            .icon(centered_menu_icon(if is_suspended {
                AppIcon::Play
            } else {
                AppIcon::Pause
            }))
            .on_click(move |_, window, cx| {
                e3.update(cx, |this, cx| {
                    this.action_toggle_suspend(pid, n3.clone(), is_suspended, window, cx);
                });
            }),
        )
        .item(
            PopupMenuItem::new(s.ctx_eco_mode)
                .icon(centered_menu_icon(AppIcon::Leaf))
                .checked(is_eco)
                .on_click(move |_, window, cx| {
                    e4.update(cx, |this, cx| {
                        this.action_toggle_eco(pid, n4.clone(), is_eco, window, cx);
                    });
                }),
        )
        .submenu_with_icon(
            Some(centered_menu_icon(AppIcon::Gauge)),
            s.ctx_set_priority,
            window,
            cx,
            move |mut sub, _, _| {
                sub = sub.check_side(Side::Right);
                for prio in ALL_PRIORITIES {
                    let e_p = e5.clone();
                    let n_p = n5.clone();
                    sub = sub.item(
                        PopupMenuItem::new(priority_label_i18n(prio, lang))
                            .checked(cur_prio == Some(prio))
                            .on_click(move |_, window, cx| {
                                e_p.update(cx, |this, cx| {
                                    this.action_set_priority(pid, n_p.clone(), prio, window, cx);
                                });
                            }),
                    );
                }
                sub
            },
        )
        .item(
            PopupMenuItem::new(s.ctx_set_affinity)
                .icon(centered_menu_icon(AppIcon::Sliders))
                .on_click(move |_, window, cx| {
                    e6.update(cx, |this, cx| {
                        this.open_affinity_dialog(pid, n6.clone(), window, cx);
                    });
                }),
        )
        .separator()
        .item(
            PopupMenuItem::new(s.ctx_open_location)
                .icon(centered_menu_icon(IconName::FolderOpen))
                .disabled(path_open.is_none())
                .on_click(move |_, window, cx| {
                    e7.update(cx, |this, cx| {
                        this.action_open_location(path_open.clone(), n7.clone(), window, cx);
                    });
                }),
        )
        .item(
            PopupMenuItem::new(format!("{} ({pid})", s.ctx_copy_pid))
                .icon(centered_menu_icon(IconName::Copy))
                .on_click(move |_, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(pid.to_string()));
                    e8.update(cx, |this, cx| {
                        this.notify_info(
                            format!("{} {pid}", tr(this.prefs.language).notif_copied_pid),
                            window,
                            cx,
                        );
                    });
                }),
        )
        .item(
            PopupMenuItem::new(s.ctx_copy_path)
                .icon(centered_menu_icon(IconName::Copy))
                .disabled(path_copy.is_none())
                .on_click(move |_, window, cx| {
                    if let Some(ref ep) = path_copy {
                        cx.write_to_clipboard(ClipboardItem::new_string(ep.display().to_string()));
                        e9.update(cx, |this, cx| {
                            this.notify_info(tr(this.prefs.language).notif_copied_path, window, cx);
                        });
                    }
                }),
        )
}

/// Opens a native animated `gpui_component::dialog::Dialog` to configure CPU Affinity.
///
/// IMPORTANT: Never calls `app_entity.read(cx)` inside the dialog builder closure because
/// `Root::render_dialog_layer` executes while `RustMgrApp::render` holds a mutable borrow
/// of `RustMgrApp`. All styling/text comes from `palette`/`lang` captured by value and from
/// the separate `editor: Entity<AffinityEditorState>`.
pub fn show_affinity_dialog(
    app_entity: Entity<RustMgrApp>,
    editor: Entity<AffinityEditorState>,
    palette: ThemePalette,
    lang: Language,
    window: &mut Window,
    cx: &mut App,
) {
    let s = tr(lang);
    window.open_dialog(cx, move |dialog, _, cx| {
        let state = editor.read(cx).clone();
        let p = &palette;
        let total_bits = usize::BITS as usize;
        let available_cores: Vec<usize> = (0..total_bits)
            .filter(|&bit| (state.system_mask & (1usize << bit)) != 0)
            .collect();
        let selected_count = state.selected_mask.count_ones();
        let ed_all = editor.clone();
        let ed_clear = editor.clone();
        let ed_apply = editor.clone();
        let app_all = app_entity.clone();
        let app_clear = app_entity.clone();
        let app_apply = app_entity.clone();
        let app_cb = app_entity.clone();

        dialog
            .title(s.dlg_affinity_title)
            .width(px(460.0))
            .button_props(
                DialogButtonProps::default()
                    .ok_text(s.dlg_apply)
                    .cancel_text(s.dlg_cancel),
            )
            .on_ok(move |_, window, cx| {
                let st = ed_apply.read(cx).clone();
                if st.selected_mask == 0 {
                    app_apply.update(cx, |this, cx| {
                        this.notify_error(tr(this.prefs.language).dlg_select_one_core, window, cx);
                    });
                    return false;
                }
                app_apply.update(cx, |this, cx| {
                    this.apply_affinity(st.pid, st.process_name, st.selected_mask, window, cx);
                });
                true
            })
            .footer(|ok, cancel, window, cx| vec![cancel(window, cx), ok(window, cx)])
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .font_features(tabular_font_features())
                                    .text_size(px(12.0))
                                    .text_color(p.text_secondary)
                                    .child(format!(
                                        "{} (PID {}) · {selected_count} / {} {}",
                                        state.process_name,
                                        state.pid,
                                        available_cores.len(),
                                        s.dlg_cores
                                    )),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        Button::new("aff-select-all")
                                            .ghost()
                                            .xsmall()
                                            .label(s.dlg_all)
                                            .on_click(move |_, window, cx| {
                                                ed_all.update(cx, |st, cx| {
                                                    st.selected_mask = st.system_mask;
                                                    cx.notify();
                                                });
                                                app_all.update(cx, |_, cx| cx.notify());
                                                window.refresh();
                                            }),
                                    )
                                    .child(
                                        Button::new("aff-clear")
                                            .ghost()
                                            .xsmall()
                                            .label(s.dlg_clear)
                                            .on_click(move |_, window, cx| {
                                                ed_clear.update(cx, |st, cx| {
                                                    st.selected_mask = 0;
                                                    cx.notify();
                                                });
                                                app_clear.update(cx, |_, cx| cx.notify());
                                                window.refresh();
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("affinity-core-grid")
                            .max_h(px(260.0))
                            .overflow_y_scrollbar()
                            .child(div().pr_4().grid().grid_cols(4).gap_2().children(
                                available_cores.into_iter().map(|bit| {
                                    let checked = (state.selected_mask & (1usize << bit)) != 0;
                                    let ed = editor.clone();
                                    let app_for_bit = app_cb.clone();
                                    Checkbox::new(("aff-cpu", bit))
                                        .label(format!("CPU {bit}"))
                                        .checked(checked)
                                        .on_click(move |_, window, cx| {
                                            ed.update(cx, |st, cx| {
                                                st.selected_mask ^= 1usize << bit;
                                                cx.notify();
                                            });
                                            app_for_bit.update(cx, |_, cx| cx.notify());
                                            window.refresh();
                                        })
                                }),
                            )),
                    ),
            )
    });
}

/// Opens a native `Dialog` to run a new program/command with optional admin elevation.
pub fn show_run_task_dialog(
    app_entity: Entity<RustMgrApp>,
    cmd_input: Entity<InputState>,
    state_entity: Entity<RunTaskDialogState>,
    palette: ThemePalette,
    lang: Language,
    window: &mut Window,
    cx: &mut App,
) {
    let s = tr(lang);
    window.open_dialog(cx, move |dialog, _, cx| {
        let elevated = state_entity.read(cx).elevated;
        let p = &palette;
        let st_cb = state_entity.clone();
        let st_ok = state_entity.clone();
        let in_ok = cmd_input.clone();
        let app_cb = app_entity.clone();
        let app_ok = app_entity.clone();

        dialog
            .title(s.dlg_run_title)
            .width(px(440.0))
            .button_props(
                DialogButtonProps::default()
                    .ok_text(s.dlg_run_ok)
                    .cancel_text(s.dlg_cancel),
            )
            .on_ok(move |_, window, cx| {
                let cmd = in_ok.read(cx).value().to_string();
                if cmd.trim().is_empty() {
                    return false;
                }
                let (claimed, run_elevated) =
                    st_ok.update(cx, |st, _| (st.try_claim_submit(), st.elevated));
                if !claimed {
                    return false;
                }
                app_ok.update(cx, |this, cx| {
                    this.action_run_new_task(cmd, run_elevated, window, cx);
                });
                true
            })
            .footer(|ok, cancel, window, cx| vec![cancel(window, cx), ok(window, cx)])
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.text_secondary)
                            .child(s.dlg_run_desc),
                    )
                    .child(Input::new(&cmd_input).small().cleanable(true))
                    .child(
                        Checkbox::new("run-task-elevated")
                            .label(s.dlg_run_admin)
                            .checked(elevated)
                            .on_click(move |_, window, cx| {
                                st_cb.update(cx, |st, cx| {
                                    st.elevated = !st.elevated;
                                    cx.notify();
                                });
                                app_cb.update(cx, |_, cx| cx.notify());
                                window.refresh();
                            }),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_layout_mode_prevents_overlap_across_window_widths() {
        // 900px min window with expanded 228px sidebar -> 672px content width
        assert_eq!(
            ToolbarLayoutMode::from_width(672.0),
            ToolbarLayoutMode::TwoRowCompactGroup
        );
        // 900px window with collapsed 52px sidebar -> 848px content width (Screenshot 2/4)
        assert_eq!(
            ToolbarLayoutMode::from_width(848.0),
            ToolbarLayoutMode::TwoRowFull
        );
        // 1260px default window with expanded 228px sidebar -> 1032px content width
        assert_eq!(
            ToolbarLayoutMode::from_width(1032.0),
            ToolbarLayoutMode::TwoRowFull
        );
        // 1260px default window with collapsed 52px sidebar -> 1208px content width
        assert_eq!(
            ToolbarLayoutMode::from_width(1208.0),
            ToolbarLayoutMode::SingleRow
        );
    }
}
