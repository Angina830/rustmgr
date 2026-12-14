use super::toolbar::*;

#[test]
fn toolbar_layout_mode_prevents_overlap_across_window_widths() {
    // 860px min window with expanded 228px sidebar -> 632px content width
    assert_eq!(
        ToolbarLayoutMode::from_width(632.0),
        ToolbarLayoutMode::TwoRowCompact
    );
    // 960px (1080p @ 200% DPI) with expanded 228px sidebar -> 732px content width
    assert_eq!(
        ToolbarLayoutMode::from_width(732.0),
        ToolbarLayoutMode::TwoRowCompact
    );
    // Compact single-row bar with icon-only secondary & run controls
    assert_eq!(
        ToolbarLayoutMode::from_width(760.0),
        ToolbarLayoutMode::SingleRowTight
    );
    // Standard desktop width with collapsed 48px sidebar (e.g. 908px..954px window -> 860..906px)
    assert_eq!(
        ToolbarLayoutMode::from_width(860.0),
        ToolbarLayoutMode::SingleRowCompact
    );
    assert_eq!(
        ToolbarLayoutMode::from_width(906.0),
        ToolbarLayoutMode::SingleRowCompact
    );
    // 1280px (1080p @ 150% DPI) with expanded 228px sidebar -> 1052px content width
    assert_eq!(
        ToolbarLayoutMode::from_width(1052.0),
        ToolbarLayoutMode::SingleRowCompact
    );
    // Wide single-row bar with all button labels visible
    assert_eq!(
        ToolbarLayoutMode::from_width(1080.0),
        ToolbarLayoutMode::SingleRowFull
    );
    // 1280px with collapsed 48px sidebar -> 1232px / 1228px content width
    assert_eq!(
        ToolbarLayoutMode::from_width(1228.0),
        ToolbarLayoutMode::SingleRowFull
    );
}
