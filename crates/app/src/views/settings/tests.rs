use super::*;

#[test]
fn settings_column_widths_fit_two_style_cards_within_uniform_column() {
    for (viewport_w, sidebar_w) in [
        (720.0, 52.0),
        (860.0, 228.0), // Minimum High-DPI window with expanded sidebar
        (960.0, 228.0), // 1080p @ 200% DPI with expanded sidebar
        (960.0, 52.0),  // 1080p @ 200% DPI with collapsed sidebar
        (1080.0, 212.0),
        (1280.0, 228.0), // 1080p @ 150% DPI with expanded sidebar
        (1920.0, 212.0),
    ] {
        let (col_w, style_w) = settings_column_widths(viewport_w, sidebar_w);
        assert!((320.0..=740.0).contains(&col_w));
        // Two style cards + 12px gap + 32px card horizontal padding must never exceed `col_w`.
        assert!(
            style_w * 2.0 + 44.0 <= col_w + 0.01,
            "style cards ({style_w}*2 + 44) overflowed uniform column ({col_w}) at viewport {viewport_w}"
        );
        assert!(col_w + 48.0 <= (viewport_w - sidebar_w).max(380.0) + 0.01);
    }

    // Shortcuts grid and wide Escape Hatch row adapt on narrow High-DPI columns.
    assert_eq!(shortcuts_grid_cols(500.0), 1);
    assert_eq!(shortcuts_grid_cols(540.0), 2);
    assert!(stack_wide_setting_row(566.0));
    assert!(!stack_wide_setting_row(666.0));
}
