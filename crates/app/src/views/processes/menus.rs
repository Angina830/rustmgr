use gpui::{ClipboardItem, Context, Entity, Window, prelude::*, px};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{Icon, IconName, Side};
use sys_core::inspector::DumpKind;
use sys_core::process::{ProcessInfo, ProcessPriority, ProcessStatus, is_windows_explorer};

use crate::app::{ExportScope, RustMgrApp, ToggleableColumn, can_dump_process};
use crate::assets::AppIcon;
use crate::export::ExportFormat;
use crate::format::ALL_PRIORITIES;
use crate::i18n::{Language, priority_label_i18n, tr};
use crate::theme::ProcessColumnVisibility;

/// Builds a vertically centered icon (`13px` with balanced alignment inside 26px `PopupMenu` pills).
pub(super) fn centered_menu_icon(icon: impl Into<Icon>) -> Icon {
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
    let e_mini = entity.clone();
    let n_mini = name.clone();
    let e_full = entity.clone();
    let n_full = name.clone();
    let e_restart = entity.clone();
    let n_restart = name.clone();
    let e_details = entity.clone();
    let e_cmdline = entity.clone();
    let n_cmdline = name.clone();
    let e_props = entity.clone();
    let n_props = name.clone();
    let e_google = entity.clone();
    let n_google = name.clone();
    let e_vt = entity.clone();
    let n_vt = name.clone();
    let can_dump = can_dump_process(pid);
    let path_open = exe_path.clone();
    let path_copy = exe_path.clone();
    let path_props = exe_path.clone();
    let path_vt = exe_path;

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
                            this.action_kill(pid, n1.to_string(), window, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new(s.ctx_end_tree)
                    .icon(centered_menu_icon(AppIcon::ListTree))
                    .on_click(move |_, window, cx| {
                        e2.update(cx, |this, cx| {
                            this.action_kill_tree(pid, n2.to_string(), window, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new(s.ctx_restart_process)
                    .icon(centered_menu_icon(AppIcon::RefreshCw))
                    .disabled(!can_dump)
                    .on_click(move |_, window, cx| {
                        e_restart.update(cx, |this, cx| {
                            this.action_restart_process(pid, n_restart.to_string(), window, cx);
                        });
                    }),
            );
    }

    menu.item(
        PopupMenuItem::new(s.ctx_go_to_details)
            .icon(centered_menu_icon(AppIcon::List))
            .on_click(move |_, window, cx| {
                e_details.update(cx, |this, cx| {
                    this.jump_to_details_pid(pid, window, cx);
                });
            }),
    )
    .separator()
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
                this.action_toggle_suspend(pid, n3.to_string(), is_suspended, window, cx);
            });
        }),
    )
    .item(
        PopupMenuItem::new(s.ctx_eco_mode)
            .icon(centered_menu_icon(AppIcon::Leaf))
            .checked(is_eco)
            .on_click(move |_, window, cx| {
                e4.update(cx, |this, cx| {
                    this.action_toggle_eco(pid, n4.to_string(), is_eco, window, cx);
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
                                this.action_set_priority(pid, n_p.to_string(), prio, window, cx);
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
                    this.open_affinity_dialog(pid, n6.to_string(), window, cx);
                });
            }),
    )
    .separator()
    .item(
        PopupMenuItem::new(s.ctx_dump_mini)
            .icon(centered_menu_icon(AppIcon::HardDrive))
            .disabled(!can_dump)
            .on_click(move |_, window, cx| {
                e_mini.update(cx, |this, cx| {
                    this.action_create_dump(pid, n_mini.to_string(), DumpKind::Mini, window, cx);
                });
            }),
    )
    .item(
        PopupMenuItem::new(s.ctx_dump_full)
            .icon(centered_menu_icon(AppIcon::HardDrive))
            .disabled(!can_dump)
            .on_click(move |_, window, cx| {
                e_full.update(cx, |this, cx| {
                    this.action_create_dump(pid, n_full.to_string(), DumpKind::Full, window, cx);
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
                    this.action_open_location(path_open.clone(), n7.to_string(), window, cx);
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
    .item(
        PopupMenuItem::new(s.ctx_copy_cmdline)
            .icon(centered_menu_icon(AppIcon::Terminal))
            .disabled(pid == 0)
            .on_click(move |_, window, cx| {
                e_cmdline.update(cx, |this, cx| {
                    this.action_copy_command_line(pid, n_cmdline.to_string(), window, cx);
                });
            }),
    )
    .item(
        PopupMenuItem::new(s.ctx_properties)
            .icon(centered_menu_icon(IconName::Info))
            .disabled(path_props.is_none())
            .on_click(move |_, window, cx| {
                e_props.update(cx, |this, cx| {
                    this.action_open_properties(
                        path_props.clone(),
                        n_props.to_string(),
                        window,
                        cx,
                    );
                });
            }),
    )
    .separator()
    .submenu_with_icon(
        Some(centered_menu_icon(AppIcon::Globe)),
        s.ctx_lookup,
        window,
        cx,
        move |sub, _, _| {
            let eg = e_google.clone();
            let ng = n_google.clone();
            let ev = e_vt.clone();
            let pv = path_vt.clone();
            let nv = n_vt.clone();
            sub.item(
                PopupMenuItem::new(s.ctx_search_google)
                    .icon(centered_menu_icon(IconName::Search))
                    .on_click(move |_, window, cx| {
                        eg.update(cx, |this, cx| {
                            this.action_search_online(ng.to_string(), window, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new(s.ctx_virustotal_sha256)
                    .icon(centered_menu_icon(AppIcon::ShieldCheck))
                    .disabled(pv.is_none())
                    .on_click(move |_, window, cx| {
                        ev.update(cx, |this, cx| {
                            this.action_virustotal_sha256(pv.clone(), nv.to_string(), window, cx);
                        });
                    }),
            )
        },
    )
}

pub(crate) fn populate_columns_menu(
    mut menu: PopupMenu,
    vis: ProcessColumnVisibility,
    lang: Language,
    entity: Entity<RustMgrApp>,
    _window: &mut Window,
    _cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let s = tr(lang);
    let cols = [
        (ToggleableColumn::Pid, s.col_pid, vis.pid),
        (ToggleableColumn::Status, s.col_status, vis.status),
        (ToggleableColumn::Cpu, s.col_cpu, vis.cpu),
        (ToggleableColumn::Memory, s.col_memory, vis.memory),
        (ToggleableColumn::Disk, s.col_disk, vis.disk),
        (ToggleableColumn::Gpu, s.col_gpu, vis.gpu),
        (ToggleableColumn::Threads, s.col_threads, vis.threads),
    ];
    for (col, label, checked) in cols {
        let ent = entity.clone();
        menu = menu.item(
            PopupMenuItem::new(label)
                .checked(checked)
                .on_click(move |_, _, cx| {
                    ent.update(cx, |this, cx| {
                        this.toggle_column_visibility(col, cx);
                    });
                }),
        );
    }
    let ent_reset = entity;
    menu.separator().item(
        PopupMenuItem::new(s.menu_show_all_columns)
            .icon(centered_menu_icon(AppIcon::Columns))
            .on_click(move |_, _, cx| {
                ent_reset.update(cx, |this, cx| {
                    this.reset_column_visibility(cx);
                });
            }),
    )
}

pub(super) fn populate_table_tools_menu(
    menu: PopupMenu,
    vis: ProcessColumnVisibility,
    lang: Language,
    entity: Entity<RustMgrApp>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let s = tr(lang);
    let ent_cols = entity.clone();
    let ent_csv = entity.clone();
    let ent_json = entity.clone();
    let ent_keys = entity;
    menu.check_side(Side::Right)
        .label(s.menu_table_section)
        .submenu_with_icon(
            Some(centered_menu_icon(AppIcon::Columns)),
            s.menu_columns,
            window,
            cx,
            move |sub, w, cx| populate_columns_menu(sub, vis, lang, ent_cols.clone(), w, cx),
        )
        .item(
            PopupMenuItem::new(s.export_csv)
                .icon(centered_menu_icon(AppIcon::Download))
                .on_click(move |_, window, cx| {
                    ent_csv.update(cx, |this, cx| {
                        this.action_export_table(
                            ExportScope::Processes,
                            ExportFormat::Csv,
                            window,
                            cx,
                        );
                    });
                }),
        )
        .item(
            PopupMenuItem::new(s.export_json)
                .icon(centered_menu_icon(AppIcon::Download))
                .on_click(move |_, window, cx| {
                    ent_json.update(cx, |this, cx| {
                        this.action_export_table(
                            ExportScope::Processes,
                            ExportFormat::Json,
                            window,
                            cx,
                        );
                    });
                }),
        )
        .separator()
        .item(
            PopupMenuItem::new(s.menu_shortcuts_help)
                .icon(centered_menu_icon(AppIcon::Keyboard))
                .on_click(move |_, window, cx| {
                    ent_keys.update(cx, |this, cx| {
                        this.open_shortcuts_dialog(window, cx);
                    });
                }),
        )
}
