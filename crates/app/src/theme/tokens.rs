//! Approved typography and spacing scale tokens from `docs/DESIGN_PRINCIPLES.md`.
//!
//! All UI views and components use these discrete integer pixel steps rather than
//! ad-hoc inline values or half-pixel increments.

use gpui::{Pixels, px};

/// Approved 6-step typography scale (integer logical pixels).
pub struct TypeScale;

impl TypeScale {
    /// 10 px — footers, secondary badges, compact metadata labels.
    pub const CAPTION: f32 = 10.0;
    /// 11 px — table headers/cells, chips, secondary descriptions.
    pub const BODY_SM: f32 = 11.0;
    /// 12 px — default UI text, buttons, numeric cells, inputs.
    pub const BODY: f32 = 12.0;
    /// 13 px — emphasized rows, card/panel headers, titlebar labels.
    pub const BODY_LG: f32 = 13.0;
    /// 15 px — section and page titles.
    pub const TITLE: f32 = 15.0;
    /// 20 px — large headline figures on Performance.
    pub const DISPLAY: f32 = 20.0;

    #[must_use]
    pub const fn caption() -> Pixels {
        px(Self::CAPTION)
    }

    #[must_use]
    pub const fn body_sm() -> Pixels {
        px(Self::BODY_SM)
    }

    #[must_use]
    pub const fn body() -> Pixels {
        px(Self::BODY)
    }

    #[must_use]
    pub const fn body_lg() -> Pixels {
        px(Self::BODY_LG)
    }

    #[must_use]
    pub const fn title() -> Pixels {
        px(Self::TITLE)
    }

    #[must_use]
    pub const fn display() -> Pixels {
        px(Self::DISPLAY)
    }
}

/// Approved 5-step spacing scale (4 / 8 / 12 / 16 / 24 px).
pub struct Space;

#[allow(dead_code)]
impl Space {
    /// 4 px — gap inside a chip or between icon and label.
    pub const S1: f32 = 4.0;
    /// 8 px — gap between controls, default row padding.
    pub const S2: f32 = 8.0;
    /// 12 px — padding inside cards and panels.
    pub const S3: f32 = 12.0;
    /// 16 px — gap between sections, window content padding, scrollbar clearance.
    pub const S4: f32 = 16.0;
    /// 24 px — large separation between page blocks.
    pub const S6: f32 = 24.0;

    #[must_use]
    pub const fn s1() -> Pixels {
        px(Self::S1)
    }

    #[must_use]
    pub const fn s2() -> Pixels {
        px(Self::S2)
    }

    #[must_use]
    pub const fn s3() -> Pixels {
        px(Self::S3)
    }

    #[must_use]
    pub const fn s4() -> Pixels {
        px(Self::S4)
    }

    #[must_use]
    pub const fn s6() -> Pixels {
        px(Self::S6)
    }
}
