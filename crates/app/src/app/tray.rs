use gpui::{Context, Window, prelude::*};
use sys_core::snapshot::SystemSnapshot;
use sys_core::win32::privilege::restore_current_process_main_window;
use sys_core::win32::tray::{TrayController, TrayEvent, TrayMenuLabels};

use crate::format::format_percent_int;
use crate::i18n::{Language, tr};

use super::*;

pub(crate) fn tray_menu_labels(lang: Language, is_always_on_top: bool) -> TrayMenuLabels {
    let s = tr(lang);
    TrayMenuLabels {
        open: s.tray_open.to_string(),
        always_on_top: s.tray_always_on_top.to_string(),
        native_taskmgr: s.tray_native_taskmgr.to_string(),
        quit: s.tray_quit.to_string(),
        is_always_on_top,
    }
}

#[must_use]
pub(crate) fn format_tray_tooltip(snap: &SystemSnapshot, lang: Language) -> String {
    let s = tr(lang);
    format!(
        "rustmgr — {} {} · {} {} · GPU {}",
        s.cpu_short,
        format_percent_int(snap.cpu.total_percent),
        s.ram_short,
        format_percent_int(snap.memory.usage_percent),
        format_percent_int(snap.gpu.overall_percent),
    )
}

impl RustMgrApp {
    pub(super) fn update_tray_tooltip(&self) {
        if let Some(tray) = &self.tray {
            tray.update_tooltip(&format_tray_tooltip(&self.snapshot, self.prefs.language));
        }
    }

    pub(super) fn sync_tray_menu(&self) {
        if let Some(tray) = &self.tray {
            tray.update_menu(tray_menu_labels(
                self.prefs.language,
                self.prefs.always_on_top,
            ));
        }
    }

    pub(super) fn sync_tray_controller(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.prefs.show_tray_icon {
            self.tray = None;
            self.tray_bridge_gen = self.tray_bridge_gen.wrapping_add(1);
            return;
        }
        if self.tray.is_some() {
            self.sync_tray_menu();
            self.update_tray_tooltip();
            return;
        }
        let Ok((ctrl, tray_rx)) = TrayController::new(
            format_tray_tooltip(&self.snapshot, self.prefs.language),
            tray_menu_labels(self.prefs.language, self.prefs.always_on_top),
        ) else {
            return;
        };
        self.tray = Some(ctrl);
        self.tray_bridge_gen = self.tray_bridge_gen.wrapping_add(1);
        let bridge_gen = self.tray_bridge_gen;
        let (async_tx, async_rx) = flume::unbounded::<TrayEvent>();
        std::thread::Builder::new()
            .name("rustmgr-tray-bridge".to_string())
            .spawn(move || {
                while let Ok(ev) = tray_rx.recv() {
                    if async_tx.send(ev).is_err() {
                        break;
                    }
                }
            })
            .ok();

        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = async_rx.recv_async().await {
                let keep = cx.update_window(window_handle, |_, window, cx| {
                    this.update(cx, |app, cx| {
                        if app.tray_bridge_gen != bridge_gen {
                            return false;
                        }
                        match ev {
                            TrayEvent::Restore => {
                                let _ = restore_current_process_main_window();
                                window.activate_window();
                                cx.activate(true);
                            }
                            TrayEvent::ToggleAlwaysOnTop => {
                                app.toggle_always_on_top(window, cx);
                            }
                            TrayEvent::OpenNativeTaskMgr => {
                                app.action_launch_native_taskmgr(window, cx);
                            }
                            TrayEvent::Quit => {
                                app.save_session_state(window);
                                app.tray = None;
                                app.tray_bridge_gen = app.tray_bridge_gen.wrapping_add(1);
                                cx.quit();
                                return false;
                            }
                        }
                        true
                    })
                    .unwrap_or(false)
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }
}
