use gpui::{Context, CursorStyle, IntoElement, MouseButton, MouseDownEvent, div, prelude::*, px};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::{Icon, IconName, Side, h_flex, v_flex};
use sys_core::process::{ProcessSortColumn, SortDirection};

use crate::app::{ResizableColumn, RustMgrApp};
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::format::format_percent_int;
use crate::i18n::tr;
use crate::process_model::UiSortColumn;
use crate::theme::{ProcessColumnWidths, ThemePalette, TypeScale};

use super::SCROLLBAR_GUTTER;
use super::menus::populate_columns_menu;

pub(super) fn render_table_header(
    app: &RustMgrApp,
    cw: ProcessColumnWidths,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let snap = &app.snapshot;
    let s = tr(app.prefs.language);
    let lang = app.prefs.language;
    let vis = app.prefs.visible_columns;
    let sort_col = app.sort_column;
    let sort_dir = app.sort_direction;
    let resizing_col = app.resizing_column.map(|(c, _, _)| c);
    let entity_hdr = cx.entity();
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
                    .pl_2()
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
                                .text_size(TypeScale::body())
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
                            .gap_1()
                            .overflow_hidden()
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_size(TypeScale::body_sm())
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
                                .text_size(TypeScale::body_sm())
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
        .when(vis.pid, |el| {
            el.child(header_cell(
                "hdr-pid",
                "res-pid",
                ResizableColumn::Pid,
                cw.pid,
                s.col_pid,
                None,
                UiSortColumn::Core(ProcessSortColumn::Pid),
            ))
        })
        .when(vis.status, |el| {
            el.child(header_cell(
                "hdr-status",
                "res-status",
                ResizableColumn::Status,
                cw.status,
                s.col_status,
                None,
                UiSortColumn::Core(ProcessSortColumn::Status),
            ))
        })
        .when(vis.cpu, |el| {
            el.child(header_cell(
                "hdr-cpu",
                "res-cpu",
                ResizableColumn::Cpu,
                cw.cpu,
                s.col_cpu,
                Some(format_percent_int(snap.cpu.total_percent)),
                UiSortColumn::Core(ProcessSortColumn::Cpu),
            ))
        })
        .when(vis.memory, |el| {
            el.child(header_cell(
                "hdr-mem",
                "res-mem",
                ResizableColumn::Memory,
                cw.memory,
                s.col_memory,
                Some(format_percent_int(snap.memory.usage_percent)),
                UiSortColumn::Core(ProcessSortColumn::MemoryPrivate),
            ))
        })
        .when(vis.disk, |el| {
            el.child(header_cell(
                "hdr-disk",
                "res-disk",
                ResizableColumn::Disk,
                cw.disk,
                s.col_disk,
                Some(format_percent_int(snap.disk.total_active_percent)),
                UiSortColumn::Core(ProcessSortColumn::DiskTotal),
            ))
        })
        .when(vis.gpu, |el| {
            el.child(header_cell(
                "hdr-gpu",
                "res-gpu",
                ResizableColumn::Gpu,
                cw.gpu,
                s.col_gpu,
                Some(format_percent_int(snap.gpu.overall_percent)),
                UiSortColumn::Gpu,
            ))
        })
        .when(vis.threads, |el| {
            el.child(header_cell(
                "hdr-threads",
                "res-threads",
                ResizableColumn::Threads,
                cw.threads,
                s.col_threads,
                None,
                UiSortColumn::Core(ProcessSortColumn::Threads),
            ))
        })
        // Clean flexible spacer fills any remaining width on ultrawide screens
        .child(div().flex_1().min_w_0().h_full())
        .context_menu(move |menu, window, cx| {
            populate_columns_menu(
                menu.check_side(Side::Right),
                vis,
                lang,
                entity_hdr.clone(),
                window,
                cx,
            )
        })
}
