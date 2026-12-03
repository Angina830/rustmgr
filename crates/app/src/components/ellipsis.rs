//! UTF-8-safe single-line ellipsis text element.
//!
//! Works around an upstream GPUI 0.2.2 bug in `TextLayout::layout` where
//! `text_overflow: Truncate("…")` mutates a captured `Vec<TextRun>` across
//! repeated Taffy measurement passes (e.g. inside CSS Grid `min_content`
//! sizing or flex shrinking), causing `DirectWriteTextSystem::layout_line` to
//! slice multi-byte UTF-8 text (such as Cyrillic) mid-character and panic.
//!
//! `EllipsisText` inherits the parent element's `window.text_style()` just like
//! built-in GPUI text, keeps its base `Vec<TextRun>` strictly immutable, shapes
//! fresh truncated runs at paint time against the final resolved bounds, and
//! enforces UTF-8 char-boundary invariants on every run.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, AvailableSpace, Bounds, ContentMask, Element, ElementId, Font, GlobalElementId, Hsla,
    InspectorElementId, IntoElement, LayoutId, Pixels, ShapedLine, SharedString, Size, Style,
    TextRun, Window, px,
};
use smallvec::SmallVec;

const ELLIPSIS: &str = "…";

/// Single-line text element that cleanly truncates overflowing text with `…`
/// without ever mutating shared `TextRun` state across layout passes.
pub struct EllipsisText {
    primary: SharedString,
    suffix: Option<(SharedString, Hsla)>,
}

/// Convenience constructor for a single-run single-line ellipsis text element.
#[must_use]
pub fn ellipsis_text(text: impl Into<SharedString>) -> EllipsisText {
    EllipsisText {
        primary: normalize_single_line(text.into()),
        suffix: None,
    }
}

/// Convenience constructor for primary text followed by a muted secondary suffix
/// (separated by two spaces), truncated seamlessly across both runs.
#[must_use]
pub fn ellipsis_text_with_suffix(
    primary: impl Into<SharedString>,
    suffix: impl Into<SharedString>,
    suffix_color: Hsla,
) -> EllipsisText {
    EllipsisText {
        primary: normalize_single_line(primary.into()),
        suffix: Some((normalize_single_line(suffix.into()), suffix_color)),
    }
}

fn normalize_single_line(s: SharedString) -> SharedString {
    if s.contains(['\n', '\r']) {
        let cleaned: String = s
            .chars()
            .map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c })
            .collect();
        SharedString::from(cleaned)
    } else {
        s
    }
}

/// Internal layout state retained across `request_layout` and `paint`.
pub struct EllipsisState {
    full_text: SharedString,
    base_runs: SmallVec<[TextRun; 2]>,
    font: Font,
    font_size: Pixels,
    line_height: Pixels,
    full_shaped: Option<ShapedLine>,
}

impl EllipsisState {
    fn ensure_full_shaped(&mut self, window: &Window) -> &ShapedLine {
        if self.full_shaped.is_none() {
            let shaped = if self.full_text.is_empty() {
                window
                    .text_system()
                    .shape_line(SharedString::default(), self.font_size, &[], None)
            } else {
                window.text_system().shape_line(
                    self.full_text.clone(),
                    self.font_size,
                    &self.base_runs,
                    None,
                )
            };
            self.full_shaped = Some(shaped);
        }
        self.full_shaped
            .as_ref()
            .expect("full_shaped initialized above")
    }
}

/// Ensures `runs` sums to exactly `text.len()` and every cumulative offset lands
/// on a valid UTF-8 character boundary.
fn sanitize_runs(text: &str, runs: &mut SmallVec<[TextRun; 2]>, fallback: &TextRun) {
    let total_len = text.len();
    if total_len == 0 {
        runs.clear();
        return;
    }

    let mut offset = 0usize;
    let mut kept = 0usize;

    for i in 0..runs.len() {
        if offset >= total_len {
            break;
        }
        let target_end = offset.saturating_add(runs[i].len).min(total_len);
        let mut end = target_end;
        while end > offset && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == offset && target_end > offset {
            end = target_end;
            while end < total_len && !text.is_char_boundary(end) {
                end += 1;
            }
        }
        let len = end.saturating_sub(offset);
        if len > 0 {
            runs[kept] = runs[i].clone();
            runs[kept].len = len;
            kept += 1;
            offset = end;
        }
    }
    runs.truncate(kept);

    if offset < total_len {
        let remainder = total_len - offset;
        if let Some(last) = runs.last_mut() {
            last.len += remainder;
        } else {
            let mut r = fallback.clone();
            r.len = remainder;
            runs.push(r);
        }
    }
}

/// Truncates a fresh copy of `base_runs` so it covers `prefix_bytes` of the
/// original string followed by `suffix_bytes` (the ellipsis), preserving per-run
/// styles and enforcing UTF-8 boundaries.
fn truncate_runs_to_prefix(
    truncated: &str,
    prefix_bytes: usize,
    suffix_bytes: usize,
    runs: &mut SmallVec<[TextRun; 2]>,
    fallback: &TextRun,
) {
    let mut remaining = prefix_bytes;
    let runs_len = runs.len();
    let mut cut_at = None;
    for (idx, run) in runs.iter_mut().enumerate() {
        if run.len <= remaining && idx + 1 < runs_len {
            remaining -= run.len;
        } else {
            run.len = remaining.saturating_add(suffix_bytes);
            cut_at = Some(idx + 1);
            break;
        }
    }
    if let Some(len) = cut_at {
        runs.truncate(len);
    }
    sanitize_runs(truncated, runs, fallback);
}

impl IntoElement for EllipsisText {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for EllipsisText {
    type RequestLayoutState = Rc<RefCell<EllipsisState>>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = text_style
            .line_height
            .to_pixels(font_size.into(), window.rem_size());
        let font = text_style.font();

        let (full_text, mut base_runs): (SharedString, SmallVec<[TextRun; 2]>) = match &self.suffix
        {
            Some((sub, sub_color)) if !sub.is_empty() => {
                let sep = "  ";
                let full = SharedString::from(format!("{}{sep}{sub}", self.primary));
                let mut runs = SmallVec::new();
                if !self.primary.is_empty() {
                    runs.push(text_style.to_run(self.primary.len()));
                }
                let mut sub_run = text_style.to_run(sep.len() + sub.len());
                sub_run.color = *sub_color;
                runs.push(sub_run);
                (full, runs)
            }
            _ => {
                let full = self.primary.clone();
                let mut runs = SmallVec::new();
                if !full.is_empty() {
                    runs.push(text_style.to_run(full.len()));
                }
                (full, runs)
            }
        };

        let fallback = text_style.to_run(0);
        sanitize_runs(&full_text, &mut base_runs, &fallback);

        let state = Rc::new(RefCell::new(EllipsisState {
            full_text,
            base_runs,
            font,
            font_size,
            line_height,
            full_shaped: None,
        }));

        let measure_state = state.clone();
        let layout_id = window.request_measured_layout(
            Style::default(),
            move |known_dimensions, available_space, window, _cx| {
                let mut st = measure_state.borrow_mut();
                let height = known_dimensions.height.unwrap_or(st.line_height);
                let width = match known_dimensions.width {
                    Some(w) => w,
                    None => match available_space.width {
                        AvailableSpace::Definite(avail) => {
                            let nat = st.ensure_full_shaped(window).width.ceil();
                            nat.min(avail.max(px(0.0)))
                        }
                        AvailableSpace::MinContent | AvailableSpace::MaxContent => {
                            st.ensure_full_shaped(window).width.ceil()
                        }
                    },
                };
                Size { width, height }
            },
        );

        (layout_id, state)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state_rc: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if bounds.size.width <= px(0.5) || bounds.size.height <= px(0.5) {
            return;
        }

        let mut st = state_rc.borrow_mut();
        if st.full_text.is_empty() {
            return;
        }

        let line_height = st.line_height;
        let avail_w = bounds.size.width;
        let full_width = st.ensure_full_shaped(window).width;

        if full_width <= avail_w + px(0.5) {
            if let Some(shaped) = st.full_shaped.as_ref() {
                let _ = shaped.paint(bounds.origin, line_height, window, cx);
            }
            return;
        }

        // Truncate against fresh immutable base_runs so no prior layout pass can
        // ever leave stale byte lengths.
        let fallback_run = st
            .base_runs
            .first()
            .cloned()
            .unwrap_or_else(|| window.text_style().to_run(0));
        let mut raw_runs: Vec<TextRun> = st.base_runs.iter().cloned().collect();
        let trunc_text = {
            let mut wrapper = cx.text_system().line_wrapper(st.font.clone(), st.font_size);
            wrapper.truncate_line(st.full_text.clone(), avail_w, ELLIPSIS, &mut raw_runs)
        };
        let mut runs: SmallVec<[TextRun; 2]> = raw_runs.into_iter().collect();
        sanitize_runs(&trunc_text, &mut runs, &fallback_run);

        let mut shaped =
            window
                .text_system()
                .shape_line(trunc_text.clone(), st.font_size, &runs, None);

        // Guard against minor kerning/bold advance discrepancies between per-char
        // wrapper widths and actual DirectWrite shaped width using binary search
        // on UTF-8 char boundaries (O(log N) shapings instead of O(N)).
        if shaped.width > avail_w + px(0.5) && trunc_text.ends_with(ELLIPSIS) {
            let prefix_end = trunc_text.len() - ELLIPSIS.len();
            if prefix_end > 0 {
                // `prefix_end` itself was already shaped above and exceeded `avail_w`,
                // so only strictly shorter char-boundary prefixes need to be searched.
                let boundaries: SmallVec<[usize; 64]> = trunc_text[..prefix_end]
                    .char_indices()
                    .map(|(i, _)| i)
                    .collect();

                let mut lo = 0usize;
                let mut hi = boundaries.len().saturating_sub(1);
                let mut best: Option<ShapedLine> = None;

                while lo <= hi {
                    let mid = lo + (hi - lo) / 2;
                    let cut = boundaries[mid];
                    let candidate = SharedString::from(format!("{}{ELLIPSIS}", &trunc_text[..cut]));
                    let mut candidate_runs = st.base_runs.clone();
                    truncate_runs_to_prefix(
                        &candidate,
                        cut,
                        ELLIPSIS.len(),
                        &mut candidate_runs,
                        &fallback_run,
                    );
                    let cand_shaped = window.text_system().shape_line(
                        candidate,
                        st.font_size,
                        &candidate_runs,
                        None,
                    );
                    if cand_shaped.width <= avail_w + px(0.5) {
                        best = Some(cand_shaped);
                        lo = mid + 1;
                    } else if mid == 0 {
                        best = Some(cand_shaped);
                        break;
                    } else {
                        hi = mid - 1;
                    }
                }
                if let Some(b) = best {
                    shaped = b;
                }
            }
        }

        if shaped.width > avail_w + px(0.5) {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                let _ = shaped.paint(bounds.origin, line_height, window, cx);
            });
        } else {
            let _ = shaped.paint(bounds.origin, line_height, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Hsla, font};

    fn dummy_run(len: usize) -> TextRun {
        TextRun {
            len,
            font: font("Segoe UI"),
            color: Hsla::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }

    #[test]
    fn sanitize_runs_fixes_mid_cyrillic_byte_offset() {
        // Reproduces the exact GPUI 0.2.2 panic condition: run.len = 3 on a
        // Cyrillic string where char boundaries are 0, 2, 4, ...
        let text = "Кодир. видео";
        let fallback = dummy_run(0);
        let mut runs: SmallVec<[TextRun; 2]> = smallvec::smallvec![dummy_run(3)];
        sanitize_runs(text, &mut runs, &fallback);

        let sum: usize = runs.iter().map(|r| r.len).sum();
        assert_eq!(sum, text.len());
        let mut off = 0;
        for r in &runs {
            off += r.len;
            assert!(text.is_char_boundary(off));
        }
    }

    #[test]
    fn sanitize_runs_handles_emoji_and_empty() {
        let emoji = "🚀Запуск🔥";
        let fallback = dummy_run(0);
        let mut runs: SmallVec<[TextRun; 2]> =
            smallvec::smallvec![dummy_run(2), dummy_run(3), dummy_run(1)];
        sanitize_runs(emoji, &mut runs, &fallback);
        assert_eq!(runs.iter().map(|r| r.len).sum::<usize>(), emoji.len());
        let mut off = 0;
        for r in &runs {
            off += r.len;
            assert!(emoji.is_char_boundary(off));
        }

        let mut empty_runs: SmallVec<[TextRun; 2]> = smallvec::smallvec![dummy_run(5)];
        sanitize_runs("", &mut empty_runs, &fallback);
        assert!(empty_runs.is_empty());
    }

    #[test]
    fn truncate_runs_preserves_multi_run_styles_across_cyrillic_boundary() {
        let primary = "Проводник"; // 18 bytes
        let suffix = "  explorer.exe"; // 14 bytes
        let fallback = dummy_run(0);
        let base: SmallVec<[TextRun; 2]> =
            smallvec::smallvec![dummy_run(primary.len()), dummy_run(suffix.len())];

        // Case 1: truncated inside suffix ("Проводник  exp…")
        let truncated1 = "Проводник  exp…";
        let mut runs1 = base.clone();
        truncate_runs_to_prefix(
            truncated1,
            truncated1.len() - ELLIPSIS.len(),
            ELLIPSIS.len(),
            &mut runs1,
            &fallback,
        );
        assert_eq!(runs1.len(), 2);
        assert_eq!(runs1[0].len, primary.len());
        assert_eq!(runs1[1].len, truncated1.len() - primary.len());

        // Case 2: truncated inside primary ("Прово…")
        let truncated2 = "Прово…";
        let mut runs2 = base;
        truncate_runs_to_prefix(
            truncated2,
            truncated2.len() - ELLIPSIS.len(),
            ELLIPSIS.len(),
            &mut runs2,
            &fallback,
        );
        assert_eq!(runs2.len(), 1);
        assert_eq!(runs2[0].len, truncated2.len());
    }
}
