use gpui::{App, Entity, Window, div, prelude::*, px};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{Input, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Sizable as _, WindowExt as _, h_flex, v_flex};

use crate::app::{AffinityEditorState, RunTaskDialogState, RustMgrApp};
use crate::assets::{TabularStyled as _, tabular_font_features};
use crate::i18n::{Language, tr};
use crate::theme::{ThemePalette, TypeScale};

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
                                    .text_size(TypeScale::body())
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
                            .text_size(TypeScale::body())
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
