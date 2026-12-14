use std::ops::Range;

use gpui::{Context, IntoElement, div, prelude::*, px, uniform_list};
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use sys_core::process::SortDirection;

use crate::app::{AppHistorySort, RustMgrApp, ScrollTarget};
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::controls::{ICON_BTN_COMPACT, icon_btn};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{format_bytes, format_cpu_time_ms};
use crate::i18n::tr;
use crate::theme::TypeScale;

use super::common::*;
use super::*;

/// Renders the App History tab (`Журнал приложений`).
pub fn render_app_history_view(app: &RustMgrApp, cx: &mut Context<RustMgrApp>) -> impl IntoElement {
    let p = app.palette.clone();
    let s = tr(app.prefs.language);
    let q = app.extra_search_query.as_ref().trim().to_ascii_lowercase();
    let (sort_col, sort_dir) = app.app_history_sort;

    let mut entries: Vec<_> = app
        .snapshot
        .app_history
        .iter()
        .filter(|e| {
            q.is_empty()
                || e.display_name.to_ascii_lowercase().contains(&q)
                || e.image_name.to_ascii_lowercase().contains(&q)
        })
        .cloned()
        .collect();

    entries.sort_by(|a, b| {
        let ord = match sort_col {
            AppHistorySort::Name => a
                .display_name
                .to_ascii_lowercase()
                .cmp(&b.display_name.to_ascii_lowercase()),
            AppHistorySort::CpuTime => a.total_cpu_ms.cmp(&b.total_cpu_ms),
            AppHistorySort::DiskRead => a.total_read_bytes.cmp(&b.total_read_bytes),
            AppHistorySort::DiskWrite => a.total_write_bytes.cmp(&b.total_write_bytes),
            AppHistorySort::PeakMemory => a.peak_memory_bytes.cmp(&b.peak_memory_bytes),
        };
        let directed = match sort_dir {
            SortDirection::Ascending => ord,
            SortDirection::Descending => ord.reverse(),
        };
        directed.then_with(|| b.total_cpu_ms.cmp(&a.total_cpu_ms))
    });

    let total_count = entries.len();
    let sort_hdr = |id: &'static str,
                    label: &'static str,
                    col: AppHistorySort,
                    width: Option<f32>,
                    right: bool| {
        let active = sort_col == col;
        let arrow = if active {
            match sort_dir {
                SortDirection::Ascending => " ▲",
                SortDirection::Descending => " ▼",
            }
        } else {
            ""
        };
        h_flex()
            .id(id)
            .map(|el| match width {
                Some(w) => el.w(px(w)).flex_shrink_0(),
                None => el.flex_1().min_w(px(200.0)),
            })
            .h_full()
            .px_2()
            .items_center()
            .map(|el| if right { el.justify_end() } else { el })
            .cursor_pointer()
            .text_size(TypeScale::body_sm())
            .font_weight(if active {
                gpui::FontWeight::SEMIBOLD
            } else {
                gpui::FontWeight::MEDIUM
            })
            .text_color(if active { p.accent } else { p.text_muted })
            .hover(|st| st.text_color(p.text_primary))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_app_history_sort(col, cx);
            }))
            .child(format!("{label}{arrow}"))
    };

    v_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(render_tab_header(
            s.tab_app_history,
            s.hist_subtitle,
            total_count,
            app,
            &p,
            h_flex().into_any_element(),
        ))
        .child(
            h_flex()
                .w_full()
                .h(px(30.0))
                .flex_shrink_0()
                .pr(px(SCROLLBAR_GUTTER))
                .bg(p.header_bg)
                .border_b_1()
                .border_color(p.border_subtle)
                .child(sort_hdr(
                    "ah-name",
                    s.col_name,
                    AppHistorySort::Name,
                    None,
                    false,
                ))
                .child(
                    div()
                        .w(px(96.0))
                        .flex_shrink_0()
                        .px_2()
                        .flex()
                        .items_center()
                        .text_size(TypeScale::body_sm())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.text_muted)
                        .child(s.col_status),
                )
                .child(sort_hdr(
                    "ah-cpu",
                    s.hist_cpu_time,
                    AppHistorySort::CpuTime,
                    Some(108.0),
                    true,
                ))
                .child(sort_hdr(
                    "ah-read",
                    s.hist_disk_read,
                    AppHistorySort::DiskRead,
                    Some(112.0),
                    true,
                ))
                .child(sort_hdr(
                    "ah-write",
                    s.hist_disk_write,
                    AppHistorySort::DiskWrite,
                    Some(112.0),
                    true,
                ))
                .child(sort_hdr(
                    "ah-ram",
                    s.hist_peak_ram,
                    AppHistorySort::PeakMemory,
                    Some(116.0),
                    true,
                )),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                    this.handle_smooth_wheel(ScrollTarget::AppHistory, ev, window, cx);
                }))
                .child(
                    uniform_list(
                        "app-history-list",
                        total_count,
                        cx.processor(move |this, range: Range<usize>, _window, cx| {
                            let pal = &this.palette;
                            let s = tr(this.prefs.language);
                            let tnum = tabular_font_features();
                            range
                                .map(|idx| {
                                    let entry = &entries[idx];
                                    let active = entry.active_instances > 0;
                                    let path_opt = entry.exe_path.clone();
                                    let name_for_open = entry.display_name.clone();
                                    let row_bg = if idx % 2 == 1 {
                                        pal.row_alt_bg
                                    } else {
                                        gpui::transparent_black()
                                    };
                                    h_flex()
                                        .id(("ah-row", idx))
                                        .w_full()
                                        .h(px(ROW_HEIGHT))
                                        .pr(px(SCROLLBAR_GUTTER))
                                        .items_center()
                                        .bg(row_bg)
                                        .border_b_1()
                                        .border_color(pal.divider.alpha(0.5))
                                        .hover(|st| st.bg(pal.row_hover_bg))
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w(px(200.0))
                                                .px_2()
                                                .gap_2()
                                                .items_center()
                                                .overflow_hidden()
                                                .child(
                                                    Icon::new(AppIcon::Clock)
                                                        .xsmall()
                                                        .flex_shrink_0()
                                                        .text_color(if active {
                                                            pal.accent
                                                        } else {
                                                            pal.text_muted
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .text_size(TypeScale::body_lg())
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(pal.text_primary)
                                                        .child(ellipsis_text(
                                                            entry.display_name.clone(),
                                                        )),
                                                )
                                                .when(entry.active_instances > 1, |el| {
                                                    el.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .px_1()
                                                            .h(px(16.0))
                                                            .flex()
                                                            .items_center()
                                                            .rounded(pal.radius_badge)
                                                            .bg(pal.elevated_bg)
                                                            .font_features(tnum.clone())
                                                            .text_size(TypeScale::caption())
                                                            .text_color(pal.text_muted)
                                                            .child(format!(
                                                                "×{}",
                                                                entry.active_instances
                                                            )),
                                                    )
                                                })
                                                .when_some(path_opt, |el, path| {
                                                    el.child(
                                                        icon_btn(
                                                            ("ah-open", idx),
                                                            Icon::new(IconName::FolderOpen),
                                                            ICON_BTN_COMPACT,
                                                            false,
                                                            false,
                                                            Some(s.ctx_open_location),
                                                            pal,
                                                        )
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.action_open_location(
                                                                    Some(path.clone()),
                                                                    name_for_open.clone(),
                                                                    window,
                                                                    cx,
                                                                );
                                                            },
                                                        )),
                                                    )
                                                }),
                                        )
                                        .child(
                                            h_flex()
                                                .w(px(96.0))
                                                .flex_shrink_0()
                                                .h_full()
                                                .px_2()
                                                .items_center()
                                                .child(status_pill(
                                                    ("ah-status", idx),
                                                    if active {
                                                        s.hist_state_active
                                                    } else {
                                                        s.hist_state_exited
                                                    },
                                                    active,
                                                    pal,
                                                )),
                                        )
                                        .child(num_cell(
                                            108.0,
                                            format_cpu_time_ms(entry.total_cpu_ms),
                                            pal.text_primary,
                                        ))
                                        .child(num_cell(
                                            112.0,
                                            format_bytes(entry.total_read_bytes),
                                            pal.text_secondary,
                                        ))
                                        .child(num_cell(
                                            112.0,
                                            format_bytes(entry.total_write_bytes),
                                            pal.text_secondary,
                                        ))
                                        .child(num_cell(
                                            116.0,
                                            format_bytes(entry.peak_memory_bytes),
                                            pal.text_primary,
                                        ))
                                        .into_any_element()
                                })
                                .collect()
                        }),
                    )
                    .size_full()
                    .track_scroll(app.app_history_scroll_handle.clone()),
                )
                .child(Scrollbar::vertical(&app.app_history_scroll_handle)),
        )
}

// ============================================================================
// 2. Startup Apps
// ============================================================================
