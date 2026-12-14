use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt as _, App, Context, FocusHandle, Focusable, IntoElement,
    ModifiersChangedEvent, MouseButton, MouseMoveEvent, Render, Window, div, point, prelude::*, px,
};
use gpui_component::animation::cubic_bezier;
use gpui_component::{Icon, Root, WindowExt as _, h_flex, v_flex};

use crate::assets::{AppIcon, TabularStyled as _, tabular_font_features};
use crate::components::controls::{ButtonTone, action_btn};
use crate::format::{format_count, format_percent_int, format_uptime};
use crate::i18n::tr;
use crate::theme::TypeScale;
use crate::views;

use super::*;

/// Whether the operational footer has enough horizontal width to show the uptime clock
/// without clipping mid-timestamp at the 900px minimum window size.
#[must_use]
pub(crate) fn footer_shows_uptime(viewport_width: f32) -> bool {
    viewport_width >= 980.0
}

impl RustMgrApp {
    /// Renders a clean, well-proportioned 34px operational footer with Less/More details toggle,
    /// live telemetry pills, clickable speed selector, and labeled Pause/Refresh controls.
    pub(super) fn render_footer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = &self.palette;
        let s = tr(self.prefs.language);
        let snap = &self.snapshot;
        let tnum = tabular_font_features();
        let less = self.prefs.less_details;
        let show_uptime = footer_shows_uptime(f32::from(window.viewport_size().width));
        let speed_label = UPDATE_SPEEDS_MS
            .iter()
            .find(|&&(ms, _)| ms == self.prefs.poll_interval_ms)
            .map(|&(_, label)| label)
            .unwrap_or("1.0s");
        let proc_count = snap.processes.iter().filter(|pr| pr.pid != 0).count();

        h_flex()
            .w_full()
            .h(px(28.0))
            .flex_shrink_0()
            .overflow_hidden()
            .items_center()
            .justify_between()
            .px_3()
            .gap_3()
            .bg(p.titlebar_bg)
            .border_t_1()
            .border_color(p.border_subtle)
            .text_size(TypeScale::body_sm())
            .text_color(p.text_muted)
            // Left: Less/More details + live counts & load readouts
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        action_btn(
                            "footer-less-more-btn",
                            ButtonTone::Ghost,
                            Some(Icon::new(if less {
                                AppIcon::Maximize2
                            } else {
                                AppIcon::Minimize2
                            })),
                            Some(if less { s.more_details } else { s.less_details }),
                            false,
                            22.0,
                            None,
                            p,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_less_details(!less, cx);
                        })),
                    )
                    .when(!less, |el| {
                        el.child(div().w(px(1.0)).h(px(14.0)).bg(p.divider))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_3()
                                    .font_features(tnum.clone())
                                    .child(format!(
                                        "{} {}",
                                        format_count(proc_count as u64),
                                        s.processes_word
                                    ))
                                    .child(format!(
                                        "{} {}",
                                        format_count(u64::from(snap.cpu.thread_count)),
                                        s.threads_word
                                    ))
                                    .child(format!(
                                        "{} {}",
                                        format_count(u64::from(snap.cpu.handle_count)),
                                        s.handles_word
                                    )),
                            )
                            .child(div().w(px(1.0)).h(px(14.0)).bg(p.divider))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .font_features(tnum.clone())
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div().size(px(6.0)).rounded_full().bg(p.chart_cpu),
                                            )
                                            .child(format!(
                                                "{} {}",
                                                s.cpu_short,
                                                format_percent_int(snap.cpu.total_percent)
                                            )),
                                    )
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .size(px(6.0))
                                                    .rounded_full()
                                                    .bg(p.chart_memory),
                                            )
                                            .child(format!(
                                                "{} {}",
                                                s.ram_short,
                                                format_percent_int(snap.memory.usage_percent)
                                            )),
                                    )
                                    .when(show_uptime, |el| {
                                        el.child(div().whitespace_nowrap().child(format!(
                                            "{} {}",
                                            s.uptime_word,
                                            format_uptime(snap.cpu.uptime_seconds)
                                        )))
                                    }),
                            )
                    }),
            )
            // Right: intuitive pill controls for Speed, Pause/Resume, and Refresh
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .child(
                        action_btn(
                            "footer-speed-btn",
                            ButtonTone::Ghost,
                            Some(Icon::new(AppIcon::Clock)),
                            Some(speed_label),
                            false,
                            22.0,
                            Some(s.update_speed_tip),
                            p,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cycle_poll_interval(window, cx);
                        })),
                    )
                    .child({
                        let effective_paused = self.effective_paused();
                        let pause_label = if self.is_paused {
                            s.resume
                        } else if self.ctrl_freeze_active {
                            s.footer_paused_ctrl
                        } else {
                            s.pause
                        };
                        action_btn(
                            "footer-pause",
                            if effective_paused {
                                ButtonTone::Warning
                            } else {
                                ButtonTone::Ghost
                            },
                            Some(Icon::new(if effective_paused && self.is_paused {
                                AppIcon::Play
                            } else {
                                AppIcon::Pause
                            })),
                            Some(pause_label),
                            false,
                            22.0,
                            Some(if self.is_paused {
                                s.resume_tip
                            } else {
                                s.pause_tip
                            }),
                            p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_pause(cx);
                        }))
                    })
                    .child(
                        action_btn(
                            "footer-refresh",
                            ButtonTone::Ghost,
                            Some(Icon::new(AppIcon::RefreshCw)),
                            Some(s.refresh),
                            false,
                            22.0,
                            Some(s.refresh_tip),
                            p,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.refresh_current_view(window, cx);
                        })),
                    ),
            )
    }
}

impl Focusable for RustMgrApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RustMgrApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Step 0: Reclaim GPU sprite atlas icons when deferred by an icon-less tab switch or
        // minimize transition, and clear stale cross-tab filter text between extra sidebar tabs.
        if self.pending_icon_cache_clear {
            self.pending_icon_cache_clear = false;
            self.icon_cache.clear(window);
        }
        if self.extra_search_clear_pending {
            self.extra_search_clear_pending = false;
            self.extra_search_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
        }

        // Step 1: Advance smooth mouse-wheel scrolling across all scrollable views (yielding
        // immediately if the user dragged a scrollbar thumb away from our last written offset).
        for target in ScrollTarget::ALL {
            let base = self.scroll_base_handle(target);
            let cur = base.offset();
            let cur_y = f32::from(cur.y);
            let state = &mut self.smooth_scrolls[target as usize];
            if state.active {
                if (cur_y - state.last_written_y).abs() > 2.0 {
                    // External scroll (e.g., scrollbar drag or programmatic jump) took over.
                    state.active = false;
                    state.last_y = cur_y;
                } else {
                    let max_y = f32::from(base.max_offset().height).max(0.0);
                    let raw_y = state.anim.value();
                    let done = !state.anim.is_active() || (raw_y - state.anim.to).abs() < 0.25;
                    let y = if done {
                        state.anim.to.clamp(-max_y, 0.0)
                    } else {
                        raw_y.clamp(-max_y, 0.0)
                    };
                    base.set_offset(point(cur.x, px(y)));
                    state.last_written_y = y;
                    state.last_y = y;
                    if done {
                        state.active = false;
                    }
                }
            } else {
                state.last_y = cur_y;
            }
        }

        // Step 2: Advance phase-locked continuous oscilloscope head and sync cached chart series
        // once per telemetry sequence when viewing Performance (or Split View, at <= 1 FPS when unfocused / Eco).
        let window_active = window.is_window_active();
        let viewport_w = f32::from(window.viewport_size().width);
        self.last_window_active = window_active;
        self.last_viewport_width = viewport_w;
        if !window_active && self.ctrl_freeze_active {
            self.ctrl_freeze_active = false;
            if let Some(pending) = self.pending_snapshot_during_ctrl.take() {
                self.snapshot = pending;
                self.projected_dirty = true;
            }
        }
        let perf_visible =
            !self.window_minimized_or_hidden && self.is_performance_visible(viewport_w);
        if perf_visible {
            self.advance_chart_scroll(window_active);
            if self.prefs.eco_charts_1fps {
                if self.perf_chart_cache.sequence == 0
                    || self.last_eco_chart_sync.elapsed() >= Duration::from_millis(950)
                {
                    self.perf_chart_cache.sync_from(&self.snapshot);
                    self.last_eco_chart_sync = Instant::now();
                }
            } else {
                self.perf_chart_cache.sync_from(&self.snapshot);
            }
        }

        // Step 3: Recompute process projection only while the Processes view is active and visible.
        if !self.window_minimized_or_hidden
            && (self.active_tab == ActiveTab::Processes || self.prefs.less_details)
        {
            self.ensure_projected();
        }

        // Step 4: Clear closing inspector snapshot and release heavy per-tab payloads once close
        // animation settles so closed inspector tabs never linger in RAM.
        if self.inspector_anim.to < 0.01 && !self.inspector_anim.is_active() {
            self.closing_inspector_snapshot = None;
            if !self.prefs.show_process_inspector || self.selected_process.is_none() {
                self.inspector.release_heavy_payloads();
            }
        }

        // Step 5: Drive short interactive UI transitions and smooth mouse-wheel scrolling at native
        // VSync cadence while active (0% idle GPU once complete), while pacing continuous
        // Performance oscilloscope scrolling at 20/10/1 FPS.
        let any_smooth_scroll = self.smooth_scrolls.iter().any(|s| s.active);
        let need_anim_frame = self.sidebar_width_anim.is_active()
            || self.inspector_anim.is_active()
            || !self.group_anims.is_empty()
            || any_smooth_scroll;
        if need_anim_frame {
            window.request_animation_frame();
        }

        let need_perf_scroll = perf_chart_should_animate(
            window_active,
            perf_visible,
            self.is_paused,
            self.snapshot.sequence,
        );
        if need_perf_scroll && !self.perf_chart_frame_scheduled {
            self.perf_chart_frame_scheduled = true;
            let interval = perf_chart_frame_interval(
                &self.perf_resource,
                self.cpu_chart_view,
                self.prefs.eco_charts_1fps,
            );
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(interval).await;
                let _ = this.update(cx, |app, cx| {
                    app.perf_chart_frame_scheduled = false;
                    let perf_vis = app.is_performance_visible(app.last_viewport_width);
                    if perf_chart_should_animate(
                        app.last_window_active,
                        perf_vis,
                        app.is_paused,
                        app.snapshot.sequence,
                    ) {
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        let need_flash_frame = window_active
            && self.active_tab == ActiveTab::Processes
            && !self.prefs.less_details
            && self.has_active_flashes();
        if need_flash_frame && !self.flash_anim_frame_scheduled {
            self.flash_anim_frame_scheduled = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FLASH_ANIM_INTERVAL).await;
                let _ = this.update(cx, |app, cx| {
                    app.flash_anim_frame_scheduled = false;
                    if app.last_window_active
                        && app.active_tab == ActiveTab::Processes
                        && !app.prefs.less_details
                        && app.has_active_flashes()
                    {
                        app.projected_dirty = true;
                        cx.notify();
                    } else if !app.exiting_flashes.is_empty() {
                        app.exiting_flashes.clear();
                        app.projected_dirty = true;
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        let p = self.palette.clone();
        let tab = self.active_tab;
        let less_details = self.prefs.less_details;

        let main_content = if less_details {
            views::processes::render_processes_view(self, window, cx).into_any_element()
        } else {
            match tab {
                ActiveTab::Processes => {
                    views::processes::render_processes_view(self, window, cx).into_any_element()
                }
                ActiveTab::Performance => {
                    views::performance::render_performance_view(self, window, cx).into_any_element()
                }
                ActiveTab::AppHistory => {
                    views::extra_tabs::render_app_history_view(self, cx).into_any_element()
                }
                ActiveTab::Startup => {
                    views::extra_tabs::render_startup_view(self, cx).into_any_element()
                }
                ActiveTab::Users => {
                    views::extra_tabs::render_users_view(self, cx).into_any_element()
                }
                ActiveTab::Details => {
                    views::extra_tabs::render_details_view(self, cx).into_any_element()
                }
                ActiveTab::Services => {
                    views::extra_tabs::render_services_view(self, cx).into_any_element()
                }
                ActiveTab::Settings => {
                    views::settings::render_settings_view(self, window, cx).into_any_element()
                }
            }
        };

        // IMPORTANT:
        // 1. `.overflow_hidden()` on `rustmgr-shell` prevents any stray clipped glyph from ever
        //    protruding below the bottom window edge.
        // 2. The outer container MUST NOT carry `.track_focus(...)` so `TitleBar`'s native Windows
        //    `WindowControlArea::{Min, Max, Close, Drag}` hitboxes always work reliably.
        v_flex()
            .id("rustmgr-shell")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(p.canvas_bg)
            .text_color(p.text_primary)
            .font_family(p.font_ui)
            .child(views::titlebar::render_titlebar(self, window, cx))
            .child(
                v_flex()
                    .id("rustmgr-workspace")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .key_context("RustMgr")
                    .track_focus(&self.focus_handle)
                    .on_modifiers_changed(cx.listener(
                        |this, ev: &ModifiersChangedEvent, window, cx| {
                            let freeze = should_ctrl_freeze(
                                ev.modifiers.control,
                                ev.modifiers.alt,
                                window.is_window_active(),
                                window.has_focused_input(cx),
                                window.has_active_dialog(cx),
                                this.active_tab,
                            );
                            if freeze != this.ctrl_freeze_active {
                                if freeze {
                                    this.ctrl_freeze_active = true;
                                    cx.notify();
                                } else {
                                    this.clear_ctrl_freeze(cx);
                                }
                            }
                        },
                    ))
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        if let Some((col, start_x, start_w)) = this.resizing_column {
                            let new_w = start_w + (f32::from(ev.position.x) - start_x);
                            match col {
                                ResizableColumn::Name => this.prefs.column_widths.name = new_w,
                                ResizableColumn::Pid => this.prefs.column_widths.pid = new_w,
                                ResizableColumn::Status => this.prefs.column_widths.status = new_w,
                                ResizableColumn::Cpu => this.prefs.column_widths.cpu = new_w,
                                ResizableColumn::Memory => this.prefs.column_widths.memory = new_w,
                                ResizableColumn::Disk => this.prefs.column_widths.disk = new_w,
                                ResizableColumn::Gpu => this.prefs.column_widths.gpu = new_w,
                                ResizableColumn::Threads => {
                                    this.prefs.column_widths.threads = new_w
                                }
                            }
                            this.prefs.column_widths_customized = true;
                            this.prefs
                                .column_widths
                                .clamp_for_language(this.prefs.language);
                            cx.notify();
                        } else if let Some((start_x, start_w)) = this.resizing_split_pane {
                            use crate::views::performance::{
                                SPLIT_LEFT_MIN_W, SPLIT_PANE_MAX_W, SPLIT_PANE_MIN_W, SPLIT_SASH_W,
                            };
                            let delta = start_x - f32::from(ev.position.x);
                            let avail_width = (this.last_viewport_width
                                - this.animated_sidebar_width())
                            .max(320.0);
                            let max_right = ((avail_width - SPLIT_SASH_W).max(320.0)
                                - SPLIT_LEFT_MIN_W)
                                .clamp(SPLIT_PANE_MIN_W, SPLIT_PANE_MAX_W);
                            let new_w =
                                (start_w + delta).clamp(SPLIT_PANE_MIN_W, max_right).round() as u16;
                            if this.prefs.split_pane_width != Some(new_w) {
                                this.prefs.split_pane_width = Some(new_w);
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            let col_done = this.resizing_column.take().is_some();
                            let split_done = this.resizing_split_pane.take().is_some();
                            if col_done || split_done {
                                this.prefs.save();
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            let col_done = this.resizing_column.take().is_some();
                            let split_done = this.resizing_split_pane.take().is_some();
                            if col_done || split_done {
                                this.prefs.save();
                                cx.notify();
                            }
                        }),
                    )
                    .on_action(cx.listener(Self::on_focus_search))
                    .on_action(cx.listener(Self::on_dismiss_or_clear))
                    .on_action(cx.listener(Self::on_refresh_now))
                    .on_action(cx.listener(Self::on_toggle_pause))
                    .on_action(cx.listener(Self::on_kill_selected))
                    .on_action(cx.listener(Self::on_kill_tree_selected))
                    .on_action(cx.listener(Self::on_copy_selection))
                    .on_action(cx.listener(Self::on_export_current_table))
                    .on_action(cx.listener(Self::on_show_shortcuts_help))
                    .on_action(cx.listener(Self::on_nav_up))
                    .on_action(cx.listener(Self::on_nav_down))
                    .on_action(cx.listener(Self::on_nav_page_up))
                    .on_action(cx.listener(Self::on_nav_page_down))
                    .on_action(cx.listener(Self::on_nav_home))
                    .on_action(cx.listener(Self::on_nav_end))
                    .on_action(cx.listener(Self::on_nav_collapse))
                    .on_action(cx.listener(Self::on_nav_expand))
                    .on_action(cx.listener(Self::on_nav_activate))
                    .on_action(cx.listener(Self::on_tab_processes))
                    .on_action(cx.listener(Self::on_tab_performance))
                    .on_action(cx.listener(Self::on_tab_app_history))
                    .on_action(cx.listener(Self::on_tab_startup))
                    .on_action(cx.listener(Self::on_tab_users))
                    .on_action(cx.listener(Self::on_tab_details))
                    .on_action(cx.listener(Self::on_tab_services))
                    .on_action(cx.listener(Self::on_tab_settings))
                    .on_action(cx.listener(Self::on_toggle_sidebar))
                    .on_action(cx.listener(Self::on_toggle_split_view))
                    .on_action(cx.listener(Self::on_cycle_theme))
                    .on_action(cx.listener(Self::on_toggle_mode))
                    .on_action(cx.listener(Self::on_run_new_task))
                    .on_action(cx.listener(Self::on_open_file_lock_finder))
                    .on_action(cx.listener(Self::on_toggle_always_on_top))
                    .on_action(cx.listener(Self::on_open_native_taskmgr))
                    .on_action(cx.listener(Self::on_restart_as_admin))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_hidden()
                            .when(!less_details, |el| {
                                el.child(views::sidebar::render_sidebar(self, cx))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .overflow_hidden()
                                    .child(main_content)
                                    .with_animation(
                                        ("tab-transition", tab as usize),
                                        Animation::new(Duration::from_millis(180))
                                            .with_easing(cubic_bezier(0.22, 1.0, 0.36, 1.0)),
                                        |el, delta| {
                                            el.opacity(0.65 + 0.35 * delta)
                                                .mt(px((1.0 - delta) * 6.0))
                                        },
                                    ),
                            ),
                    )
                    .when(!less_details, |el| el.child(self.render_footer(window, cx))),
            )
            .children(Root::render_dialog_layer(window, cx))
            .children(Root::render_sheet_layer(window, cx))
            .children(Root::render_notification_layer(window, cx))
    }
}
