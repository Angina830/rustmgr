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

mod dialogs;
mod less_details;
mod menus;
mod process_row;
mod rows;
mod table_header;
#[cfg(test)]
mod tests;
mod toolbar;

pub use dialogs::{show_affinity_dialog, show_run_task_dialog};
use less_details::render_less_details_view;
pub use menus::populate_process_menu;
use rows::render_visible_rows;
use table_header::render_table_header;
use toolbar::render_toolbar;

use std::ops::Range;

use gpui::{
    Context, CursorStyle, IntoElement, MouseButton, MouseDownEvent, Window, div, prelude::*, px,
    uniform_list,
};
use gpui_component::scroll::Scrollbar;
use gpui_component::{h_flex, v_flex};

use crate::app::{RustMgrApp, ScrollTarget};
use crate::views::inspector::{inspector_target_width, render_process_inspector};
use crate::views::performance::{
    SPLIT_SASH_W, SPLIT_VIEW_MIN_VIEWPORT_W, render_performance_split_pane,
    split_pane_widths_with_custom, split_view_fits,
};

pub(super) const SCROLLBAR_GUTTER: f32 = 14.0;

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
    let viewport_w = f32::from(window.viewport_size().width);
    let avail_width = (viewport_w - app.animated_sidebar_width()).max(320.0);
    let split_can_expand = split_view_fits(viewport_w)
        || window
            .display(cx)
            .is_none_or(|d| f32::from(d.bounds().size.width) >= SPLIT_VIEW_MIN_VIEWPORT_W);
    let show_split_perf =
        !show_inspector_slot && app.prefs.split_view && split_view_fits(viewport_w);
    let split_right_w = if show_split_perf {
        split_pane_widths_with_custom(
            (avail_width - SPLIT_SASH_W).max(320.0),
            app.prefs.split_pane_width.map(f32::from),
        )
        .1
    } else {
        0.0
    };
    let inspector_anim_w = if show_inspector_slot {
        (inspector_target_width(avail_width) * insp_frac).max(0.0)
    } else {
        0.0
    };
    let split_total_w = if show_split_perf {
        split_right_w + SPLIT_SASH_W
    } else {
        0.0
    };
    let table_avail_width = (avail_width - inspector_anim_w.max(split_total_w)).max(280.0);
    let vis = app.prefs.visible_columns;
    let cw = app.prefs.column_widths.resolve_for_width(
        vis,
        table_avail_width,
        app.prefs.language,
        SCROLLBAR_GUTTER,
        !app.prefs.column_widths_customized,
    );
    let total_table_width = cw.name + cw.visible_fixed_sum(vis) + SCROLLBAR_GUTTER;

    v_flex()
        .size_full()
        .bg(p.panel_bg)
        .overflow_hidden()
        .child(render_toolbar(
            app,
            selected.as_ref(),
            viewport_w,
            avail_width,
            split_can_expand,
            &p,
            cx,
        ))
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
                                .map(|mut el| {
                                    // Never convert ordinary vertical wheel scrolling into
                                    // horizontal table drift; horizontal scrolling still works
                                    // via the bottom scrollbar, horizontal trackpad gestures,
                                    // and `Shift + Wheel`.
                                    el.style().restrict_scroll_to_axis = Some(true);
                                    el
                                })
                                .track_scroll(&app.table_hscroll_handle)
                                .child(
                                    v_flex()
                                        .min_w_full()
                                        .w(px(total_table_width))
                                        .h_full()
                                        .overflow_hidden()
                                        .on_scroll_wheel(cx.listener(
                                            |this, ev: &gpui::ScrollWheelEvent, window, cx| {
                                                let d = ev.delta.pixel_delta(window.line_height());
                                                let dx = f32::from(d.x);
                                                let dy = f32::from(d.y);
                                                if ev.modifiers.shift
                                                    && dx.abs() < 0.5
                                                    && dy.abs() >= 0.5
                                                {
                                                    this.scroll_process_table_horizontally(dy, cx);
                                                    cx.stop_propagation();
                                                }
                                            },
                                        ))
                                        .child(render_table_header(app, cw, &p, cx))
                                        .child(
                                            div()
                                                .relative()
                                                .flex_1()
                                                .min_h_0()
                                                .w_full()
                                                .overflow_hidden()
                                                .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                                                    this.handle_smooth_wheel(
                                                        ScrollTarget::Processes,
                                                        ev,
                                                        window,
                                                        cx,
                                                    );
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
                // Right slot: Deep Process Inspector (temporarily overrides Split View when open),
                // or compact Performance split pane when Split View is enabled.
                .when_some(
                    show_inspector_slot.then_some(inspector_proc).flatten(),
                    |el, proc| {
                        let full_w = inspector_target_width(avail_width);
                        let anim_w = (full_w * insp_frac).max(0.0);
                        el.child(
                            div()
                                .w(px(anim_w))
                                .h_full()
                                .flex_shrink_0()
                                .overflow_hidden()
                                .opacity(insp_frac.clamp(0.0, 1.0))
                                .child(render_process_inspector(
                                    app, proc, full_w, &p, window, cx,
                                )),
                        )
                    },
                )
                .when(show_split_perf, |el| {
                    let is_resizing_split = app.resizing_split_pane.is_some();
                    el.child(
                        div()
                            .id("split-pane-resizer")
                            .w(px(SPLIT_SASH_W))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::ResizeLeftRight)
                            .hover(|st| st.bg(p.row_hover_bg))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    if ev.click_count >= 2 {
                                        this.reset_split_pane_width(cx);
                                    } else {
                                        this.begin_split_pane_resize(
                                            f32::from(ev.position.x),
                                            split_right_w,
                                            cx,
                                        );
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .w(if is_resizing_split { px(2.0) } else { px(1.0) })
                                    .h_full()
                                    .bg(if is_resizing_split {
                                        p.accent
                                    } else {
                                        p.divider
                                    }),
                            ),
                    )
                    .child(render_performance_split_pane(
                        app,
                        split_right_w,
                        &p,
                        cx,
                    ))
                }),
        )
        .into_any_element()
}
