use std::fs;

use gpui::WindowBackgroundAppearance;

use crate::i18n::Language;

use super::*;

#[test]
fn all_four_theme_combinations_build_distinct_opaque_palettes() {
    let mut palettes = Vec::new();
    for style in ThemeStyle::ALL {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let id = ThemeId { style, mode };
            let p = ThemePalette::for_theme(id);
            assert_eq!(p.id, id);
            assert_eq!(p.window_background, WindowBackgroundAppearance::Opaque);
            assert_eq!(p.use_heat_map_cells, style == ThemeStyle::TaskManager);
            palettes.push(p);
        }
    }
    assert_eq!(palettes.len(), 4);
    for i in 0..palettes.len() {
        for j in (i + 1)..palettes.len() {
            assert_ne!(
                palettes[i].canvas_bg, palettes[j].canvas_bg,
                "themes {:?} and {:?} should have distinct canvas surfaces",
                palettes[i].id, palettes[j].id
            );
        }
    }
}

#[test]
fn preferences_roundtrip_migrates_removed_liquid_glass_and_handles_corrupt_json() {
    let dir = std::env::temp_dir().join(format!("rustmgr_prefs_test_{}", std::process::id()));
    let path = dir.join("preferences.json");
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(AppPreferences::load_from(&path), AppPreferences::default());
    assert!(AppPreferences::default().keep_selected_in_place);
    assert!(AppPreferences::default().group_by_type);
    assert!(!AppPreferences::default().eco_charts_1fps);
    assert_eq!(AppPreferences::default().split_pane_width, None);

    let custom = AppPreferences {
        theme: ThemeId {
            style: ThemeStyle::TaskManager,
            mode: ColorMode::Light,
        },
        language: Language::Ru,
        poll_interval_ms: 500,
        sidebar_collapsed: true,
        show_process_inspector: false,
        keep_selected_in_place: false,
        group_by_type: false,
        always_on_top: true,
        less_details: true,
        eco_charts_1fps: true,
        show_tray_icon: false,
        minimize_to_tray: true,
        highlight_process_lifecycle: false,
        remember_window_geometry: false,
        window_geometry: Some(SavedWindowGeometry {
            x: 100.0,
            y: 80.0,
            width: 1180.0,
            height: 760.0,
            maximized: true,
        }),
        last_tab_slug: Some("performance".to_string()),
        last_view_mode: Some("tree".to_string()),
        split_view: true,
        split_pane_width: Some(480),
        column_widths: ProcessColumnWidths {
            name: 340.0,
            ..ProcessColumnWidths::default()
        },
        column_widths_customized: true,
        visible_columns: ProcessColumnVisibility {
            threads: false,
            ..ProcessColumnVisibility::default()
        },
    };
    custom.save_to(&path).expect("save preferences");
    assert_eq!(AppPreferences::load_from(&path), custom);

    // Out-of-range split_pane_width values clamp safely into 300..=760 on load.
    fs::write(
        &path,
        r#"{"theme":{"style":"Antigravity","mode":"Dark"},"poll_interval_ms":1000,"split_pane_width":120}"#,
    )
    .expect("write low split width");
    assert_eq!(AppPreferences::load_from(&path).split_pane_width, Some(300));
    fs::write(
        &path,
        r#"{"theme":{"style":"Antigravity","mode":"Dark"},"poll_interval_ms":1000,"split_pane_width":1400}"#,
    )
    .expect("write high split width");
    assert_eq!(AppPreferences::load_from(&path).split_pane_width, Some(760));

    // Legacy JSON referencing removed `"LiquidGlass"` migrates cleanly to `Antigravity`
    // with all new QoL fields receiving safe defaults.
    let legacy = r#"{"theme":{"style":"LiquidGlass","mode":"Dark"},"poll_interval_ms":2000}"#;
    fs::write(&path, legacy).expect("write legacy json");
    let loaded = AppPreferences::load_from(&path);
    assert_eq!(loaded.theme.style, ThemeStyle::Antigravity);
    assert_eq!(loaded.poll_interval_ms, 2000);
    assert!(loaded.keep_selected_in_place);
    assert!(loaded.group_by_type);
    assert!(loaded.show_process_inspector);
    assert!(loaded.show_tray_icon);
    assert!(!loaded.minimize_to_tray);
    assert!(loaded.highlight_process_lifecycle);
    assert!(loaded.remember_window_geometry);
    assert!(!loaded.split_view);
    assert_eq!(loaded.split_pane_width, None);
    assert!(!loaded.column_widths_customized);
    assert_eq!(loaded.visible_columns, ProcessColumnVisibility::default());
    assert!(!loaded.eco_charts_1fps);

    let with_bom = format!("\u{FEFF}{}", serde_json::to_string(&custom).unwrap());
    fs::write(&path, with_bom).expect("write bom json");
    assert_eq!(AppPreferences::load_from(&path), custom);

    fs::write(&path, "{not valid json").expect("write corrupt json");
    assert_eq!(AppPreferences::load_from(&path), AppPreferences::default());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn window_geometry_clamping_and_visible_column_widths_behave_safely() {
    let displays = [(0.0, 0.0, 1920.0, 1080.0)];

    // Valid bounds stay intact (subject to minimum sizes).
    let ok = clamp_window_geometry(
        SavedWindowGeometry {
            x: 150.0,
            y: 90.0,
            width: 1100.0,
            height: 700.0,
            maximized: false,
        },
        &displays,
    );
    assert_eq!(ok.x, 150.0);
    assert_eq!(ok.width, 1100.0);

    // Off-screen monitor coordinates snap cleanly back onto the primary display.
    let offscreen = clamp_window_geometry(
        SavedWindowGeometry {
            x: 3200.0,
            y: -500.0,
            width: 500.0,
            height: 300.0,
            maximized: true,
        },
        &displays,
    );
    assert!(offscreen.x >= 0.0 && offscreen.x < 1920.0);
    assert!(offscreen.y >= 0.0 && offscreen.y < 1080.0);
    assert_eq!(offscreen.width, 860.0);
    assert_eq!(offscreen.height, 460.0);
    assert!(offscreen.maximized);

    let w = ProcessColumnWidths::default();
    let all_vis = ProcessColumnVisibility::default();
    let full_sum = w.pid + w.status + w.cpu + w.memory + w.disk + w.gpu + w.threads;
    assert_eq!(w.visible_fixed_sum(all_vis), full_sum);
    assert!(all_vis.all_visible());
    let no_threads = ProcessColumnVisibility {
        threads: false,
        gpu: false,
        ..all_vis
    };
    assert!(!no_threads.all_visible());
    assert_eq!(
        w.visible_fixed_sum(no_threads),
        full_sum - w.threads - w.gpu
    );
}

#[test]
fn heat_cell_bg_respects_threshold_and_bounds() {
    let tm = ThemePalette::for_theme(ThemeId {
        style: ThemeStyle::TaskManager,
        mode: ColorMode::Dark,
    });
    assert!(tm.heat_cell_bg(0.0).is_none());
    assert!(tm.heat_cell_bg(0.01).is_none());
    let mid = tm.heat_cell_bg(0.5).expect("0.5 heat should produce tint");
    let high = tm.heat_cell_bg(1.0).expect("1.0 heat should produce tint");
    assert!(high.a > mid.a);
}

#[test]
fn design_tokens_match_approved_scale() {
    assert_eq!(
        [
            TypeScale::CAPTION,
            TypeScale::BODY_SM,
            TypeScale::BODY,
            TypeScale::BODY_LG,
            TypeScale::TITLE,
            TypeScale::DISPLAY,
        ],
        [10.0, 11.0, 12.0, 13.0, 15.0, 20.0]
    );
    assert_eq!(
        [Space::S1, Space::S2, Space::S3, Space::S4, Space::S6],
        [4.0, 8.0, 12.0, 16.0, 24.0]
    );
}

#[test]
fn proportional_column_widths_fill_space_and_respect_language_minimums() {
    let base = ProcessColumnWidths::default();
    let vis = ProcessColumnVisibility::default();
    let gutter = 14.0;

    // Wide desktop (e.g. 1600px table width): expands Name and metrics proportionally without dead space.
    let wide = base.resolve_for_width(vis, 1600.0, Language::Ru, gutter, true);
    assert!(wide.name > base.name);
    assert!(wide.memory > base.memory);
    let wide_sum = wide.name + wide.visible_fixed_sum(vis) + gutter;
    assert!(
        (1585.0..=1600.0).contains(&wide_sum),
        "wide sum {wide_sum} should fill ~1600px table"
    );

    // Narrow Split View / 860px window with auto-compress: shrinks slack while never clipping RU headers.
    let ru_min = ProcessColumnWidths::min_widths(Language::Ru);
    let narrow = base.resolve_for_width(vis, 720.0, Language::Ru, gutter, true);
    assert!(narrow.name >= ru_min.name);
    assert!(narrow.status >= ru_min.status);
    assert!(narrow.memory >= ru_min.memory);
    assert!(narrow.threads >= ru_min.threads);
    assert!(narrow.name < base.name);

    // Customized columns never compress below user-set widths (horizontal scroll handles overflow).
    let custom = ProcessColumnWidths {
        name: 420.0,
        ..base
    };
    let kept = custom.resolve_for_width(vis, 720.0, Language::En, gutter, false);
    assert_eq!(kept.name, 420.0);
}
