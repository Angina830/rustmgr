use std::ops::Range;

use gpui::{Context, IntoElement, div, prelude::*, px, uniform_list};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, Sizable as _, h_flex, v_flex};
use sys_core::inspector::ThreadState;
use sys_core::process::ProcessInfo;

use crate::app::{LoadState, RustMgrApp, ScrollTarget};
use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::ellipsis::ellipsis_text;
use crate::format::{format_count, format_percent};
use crate::i18n::{thread_state_label, tr};
use crate::theme::{ThemePalette, TypeScale};

use super::THREAD_ROW_HEIGHT;
use super::common::*;

pub(super) fn render_threads_tab(
    app: &RustMgrApp,
    proc: &ProcessInfo,
    p: &ThemePalette,
    cx: &mut Context<RustMgrApp>,
) -> impl IntoElement {
    let lang = app.prefs.language;
    let s = tr(lang);
    let tnum = tabular_font_features();

    match &app.inspector.threads {
        LoadState::Idle | LoadState::Loading => {
            inspector_padded_state(inspector_card(p).child(muted_notice(s.insp_loading, p)))
                .into_any_element()
        }
        LoadState::AccessDenied => inspector_padded_state(inspector_card(p).child(
            access_denied_notice("insp-threads-uac", s.insp_access_denied, app, p, cx),
        ))
        .into_any_element(),
        LoadState::Error(msg) => {
            inspector_padded_state(inspector_card(p).child(muted_notice(msg.clone(), p)))
                .into_any_element()
        }
        LoadState::Loaded(threads) => {
            if threads.is_empty() {
                return inspector_padded_state(
                    inspector_card(p).child(muted_notice(s.insp_threads_empty, p)),
                )
                .into_any_element();
            }
            let total = threads.len();
            let pid = proc.pid;
            let can_act = pid > 4 && pid != std::process::id();

            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .pl_3()
                        .pr_4()
                        .pt_3()
                        .pb_2()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_features(tnum.clone())
                                .text_size(TypeScale::body_sm())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(p.text_secondary)
                                .child(format!("{total} {}", s.threads_word)),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .on_scroll_wheel(cx.listener(|this, ev, window, cx| {
                            this.handle_smooth_wheel(ScrollTarget::InspectorList, ev, window, cx);
                        }))
                        .child(
                            uniform_list(
                                "insp-threads-list",
                                total,
                                cx.processor(move |this, range: Range<usize>, _window, cx| {
                                    let pal = this.palette.clone();
                                    let lang = this.prefs.language;
                                    let s = tr(lang);
                                    let tnum = tabular_font_features();
                                    let LoadState::Loaded(ref list) = this.inspector.threads else {
                                        return Vec::new();
                                    };
                                    range
                                        .filter_map(|idx| {
                                            let th = list.get(idx)?;
                                            let tid = th.tid;
                                            let suspended = th.is_suspended();
                                            let state_str = if let Some(reason) = th.wait_reason {
                                                format!(
                                                    "{} · {}",
                                                    thread_state_label(th.state, lang),
                                                    reason.as_str()
                                                )
                                            } else {
                                                thread_state_label(th.state, lang).to_string()
                                            };
                                            let (st_fg, st_bg) = if suspended {
                                                (pal.warning, pal.warning_soft)
                                            } else if th.state == ThreadState::Running {
                                                (pal.success, pal.eco_soft)
                                            } else {
                                                (pal.text_secondary, pal.elevated_bg)
                                            };
                                            let start_label =
                                                th.start_symbol.clone().unwrap_or_else(|| {
                                                    if th.start_address == 0 {
                                                        "—".to_string()
                                                    } else {
                                                        format!("0x{:016X}", th.start_address)
                                                    }
                                                });

                                            Some(
                                                div()
                                                    .w_full()
                                                    .h(px(THREAD_ROW_HEIGHT))
                                                    .pl_3()
                                                    .pr_4()
                                                    .pb_1()
                                                    .child(
                                                        v_flex()
                                                            .size_full()
                                                            .min_w_0()
                                                            .justify_between()
                                                            .px_3()
                                                            .py_1()
                                                            .rounded(pal.radius_control)
                                                            .bg(pal.surface_bg)
                                                            .border_1()
                                                            .border_color(pal.border_subtle)
                                                            .overflow_hidden()
                                                            .child(
                                                                h_flex()
                                                                    .w_full()
                                                                    .items_center()
                                                                    .justify_between()
                                                                    .gap_1()
                                                                    .child(
                                                                        h_flex()
                                                                            .items_center()
                                                                            .gap_1()
                                                                            .min_w_0()
                                                                            .flex_1()
                                                                            .child(
                                                                                div()
                                                                                    .flex_shrink_0()
                                                                                    .font_family(
                                                                                        pal.font_mono,
                                                                                    )
                                                                                    .font_features(
                                                                                        tnum.clone(),
                                                                                    )
                                                                                    .text_size(
                                                                                        TypeScale::body_sm(),
                                                                                    )
                                                                                    .font_weight(
                                                                                        gpui::FontWeight::SEMIBOLD,
                                                                                    )
                                                                                    .text_color(
                                                                                        pal.text_primary,
                                                                                    )
                                                                                    .child(format!(
                                                                                        "TID {tid}"
                                                                                    )),
                                                                            )
                                                                            .child(
                                                                                badge_pill_truncating(
                                                                                    state_str,
                                                                                    st_fg,
                                                                                    st_bg,
                                                                                    &pal,
                                                                                ),
                                                                            ),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .flex_shrink_0()
                                                                            .font_features(
                                                                                tnum.clone(),
                                                                            )
                                                                            .text_size(
                                                                                TypeScale::body_sm(),
                                                                            )
                                                                            .font_weight(
                                                                                gpui::FontWeight::SEMIBOLD,
                                                                            )
                                                                            .text_color(
                                                                                if th.cpu_percent
                                                                                    >= 0.1
                                                                                {
                                                                                    pal.chart_cpu
                                                                                } else {
                                                                                    pal.text_muted
                                                                                },
                                                                            )
                                                                            .child(format_percent(
                                                                                th.cpu_percent,
                                                                            )),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .w_full()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .font_family(pal.font_mono)
                                                                    .text_size(TypeScale::body_sm())
                                                                    .text_color(pal.text_secondary)
                                                                    .child(ellipsis_text(
                                                                        start_label,
                                                                    )),
                                                            )
                                                            .child(
                                                                h_flex()
                                                                    .w_full()
                                                                    .items_center()
                                                                    .justify_between()
                                                                    .gap_2()
                                                                    .child(
                                                                        div()
                                                                            .flex_1()
                                                                            .min_w_0()
                                                                            .overflow_hidden()
                                                                            .font_features(
                                                                                tnum.clone(),
                                                                            )
                                                                            .text_size(
                                                                                TypeScale::body_sm(),
                                                                            )
                                                                            .text_color(
                                                                                pal.text_muted,
                                                                            )
                                                                            .child(ellipsis_text(
                                                                                format!(
                                                                                    "{} {} ({} {}) · {} {}",
                                                                                    s.insp_thread_prio,
                                                                                    th.priority,
                                                                                    s.insp_thread_base,
                                                                                    th.base_priority,
                                                                                    format_count(
                                                                                        u64::from(
                                                                                            th.context_switches
                                                                                        )
                                                                                    ),
                                                                                    s.insp_thread_ctx_switches
                                                                                ),
                                                                            )),
                                                                    )
                                                                    .when(can_act, |el| {
                                                                        el.child(
                                                                            h_flex()
                                                                                .flex_shrink_0()
                                                                                .items_center()
                                                                                .gap_1()
                                                                                .child(
                                                                                    Button::new((
                                                                                        "th-susp",
                                                                                        tid as usize,
                                                                                    ))
                                                                                    .ghost()
                                                                                    .xsmall()
                                                                                    .icon(Icon::new(
                                                                                        if suspended
                                                                                        {
                                                                                            AppIcon::Play
                                                                                        } else {
                                                                                            AppIcon::Pause
                                                                                        },
                                                                                    ))
                                                                                    .tooltip(
                                                                                        if suspended
                                                                                        {
                                                                                            s.insp_thread_resume
                                                                                        } else {
                                                                                            s.insp_thread_suspend
                                                                                        },
                                                                                    )
                                                                                    .on_click(
                                                                                        cx.listener(
                                                                                            move |this, _, window, cx| {
                                                                                                if suspended {
                                                                                                    this.action_resume_thread(
                                                                                                        tid, window, cx,
                                                                                                    );
                                                                                                } else {
                                                                                                    this.action_suspend_thread(
                                                                                                        tid, window, cx,
                                                                                                    );
                                                                                                }
                                                                                            },
                                                                                        ),
                                                                                    ),
                                                                                )
                                                                                .child(
                                                                                    Button::new((
                                                                                        "th-kill",
                                                                                        tid as usize,
                                                                                    ))
                                                                                    .ghost()
                                                                                    .xsmall()
                                                                                    .icon(
                                                                                        Icon::new(
                                                                                            AppIcon::Power,
                                                                                        )
                                                                                        .text_color(
                                                                                            pal.danger,
                                                                                        ),
                                                                                    )
                                                                                    .tooltip(
                                                                                        s.insp_thread_terminate,
                                                                                    )
                                                                                    .on_click(
                                                                                        cx.listener(
                                                                                            move |this, _, window, cx| {
                                                                                                this.action_terminate_thread(
                                                                                                    tid, window, cx,
                                                                                                );
                                                                                            },
                                                                                        ),
                                                                                    ),
                                                                                ),
                                                                        )
                                                                    }),
                                                            ),
                                                    )
                                                    .into_any_element(),
                                            )
                                        })
                                        .collect::<Vec<gpui::AnyElement>>()
                                }),
                            )
                            .size_full()
                            .track_scroll(app.inspector_list_scroll_handle.clone()),
                        )
                        .child(Scrollbar::vertical(&app.inspector_list_scroll_handle)),
                )
                .into_any_element()
        }
    }
}
