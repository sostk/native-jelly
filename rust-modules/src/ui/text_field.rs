//! **The app's one text field**: the address, the user and the password on the sign-in page, and the
//! query on Search.
//!
//! At rest it is a dark box like the other controls; the focus lights the box a little and puts a
//! white ring around it. It never takes a button's white face: what is typed stays white on dark, and
//! the field that has the keyboard looks like the one that had the focus before it.
//!
//! The page owns the text ([`super::text_buffer`]), the keyboard and the caret's clock.
use super::icons::Icon;
use super::label::Label;
use super::screen::ClipScope;
use super::widgets::{BTN_ICON_GAP, BTN_ICON_RATIO};
use super::{theme, Painter, Rect};
use nj_machine::machine::Measure;
use std::ffi::{CStr, CString};
use std::os::raw::c_int;

/// A field's height; its width is the page's column.
pub(crate) const H: f32 = 84.0;
pub(crate) const SZ: c_int = theme::size::HEADLINE;
pub(crate) const RADIUS: f32 = 20.0;
const PAD: f32 = 28.0;
const CARET_W: f32 = 3.0;
const CARET_GAP: f32 = 2.0;

#[derive(Default)]
pub(crate) struct TextField<'a> {
    pub text: &'a str,
    /// The insertion point, a byte offset into `text`.
    pub caret: usize,
    /// Said while there is no text.
    pub placeholder: Option<&'a CStr>,
    pub icon: Option<Icon>,
    /// How far the focus has arrived, 0 to 1.
    pub focus: f32,
    /// An error is about this field.
    pub fault: bool,
    /// The keyboard types here: the run keeps the insertion point in sight, and leaves it room.
    pub editing: bool,
    /// The caret's clock has it lit.
    pub caret_lit: bool,
}

impl TextField<'_> {
    /// Draws the field and answers where its caret ends, for what a page says behind the text.
    pub(crate) fn draw(&self, p: Painter, rect: Rect, measure: &dyn Measure) -> f32 {
        let focus = self.focus.clamp(0.0, 1.0);
        let lit = |rest, focused| theme::cross(rest, focused, focus);
        p.rrect(rect, RADIUS, RADIUS, lit(theme::CONTROL_IDLE_FILL, theme::with_a(theme::TEXT_PRIMARY, 0.14)));
        let (ring_w, ring) = if self.fault { (2.0, theme::DANGER) } else { (1.5, theme::HAIRLINE) };
        p.rring(rect, RADIUS, ring_w + (3.0 - ring_w) * focus, lit(ring, theme::ACCENT));

        let mut inner = Rect::new(rect.x + PAD, rect.y, rect.w - 2.0 * PAD, rect.h);
        if let Some(icon) = self.icon {
            let side = SZ as f32 * BTN_ICON_RATIO;
            super::icons::draw(p, icon, Rect::new(inner.x, rect.cy() - side * 0.5, side, side),
                lit(theme::TEXT_SECONDARY, theme::TEXT_PRIMARY));
            inner.x += side + BTN_ICON_GAP;
            inner.w -= side + BTN_ICON_GAP;
        }

        let (run, head) = run_and_head(self.text, self.caret);
        let width = |s: &str| measure.width(&cstring(s), SZ, false);
        let run_w = width(run);
        let (run_dx, mut caret_dx) = run_layout(run_w, width(head), inner.w, self.editing);
        // Before the placeholder, not across its first letter.
        if run.is_empty() && self.placeholder.is_some() { caret_dx = -(CARET_W + CARET_GAP); }
        let _clip = (run_dx < 0.0 || run_w > inner.w).then(|| ClipScope::open_in(p, inner));
        if run.is_empty() {
            if let Some(words) = self.placeholder {
                Label::new(words.as_ptr(), SZ, theme::TEXT_TERTIARY).draw(p, inner);
            }
        } else {
            Label::new(cstring(run).as_ptr(), SZ, theme::TEXT_PRIMARY)
                .draw(p, Rect::new(inner.x + run_dx, inner.y, inner.w, inner.h));
        }
        let caret_x = inner.x + caret_dx;
        if self.editing && self.caret_lit {
            let h = measure.cap_h(SZ) * 1.7;
            p.rrect(Rect::new(caret_x, rect.cy() - h * 0.5, CARET_W, h), 1.5, 1.5, theme::ACCENT);
        }
        caret_x + CARET_W
    }
}

fn cstring(s: &str) -> CString {
    CString::new(s).unwrap_or_default()
}

/// Where a run of `run` px and the caret behind its first `caret` px stand in `width` px. A run that is
/// too long slides under the caret, so the insertion point is always in sight.
fn run_layout(run: f32, caret: f32, width: f32, editing: bool) -> (f32, f32) {
    let available = (width - if editing { CARET_W + CARET_GAP } else { 0.0 }).max(0.0);
    let overflow = (caret - available).max(0.0).min((run - available).max(0.0));
    (
        -overflow,
        (caret - overflow + CARET_GAP).min((width - CARET_W).max(0.0)),
    )
}

/// The text up to a NUL, which the text engine cannot draw past, and the part of it before the caret.
fn run_and_head(q: &str, caret: usize) -> (&str, &str) {
    let run = &q[..q.find('\0').unwrap_or(q.len())];
    let mut caret = caret.min(run.len());
    while caret > 0 && !run.is_char_boundary(caret) {
        caret -= 1;
    }
    (run, &run[..caret])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_that_fits_starts_at_the_edge_and_the_caret_trails_it() {
        let (run, caret) = run_layout(100.0, 100.0, 756.0, true);
        assert_eq!(run, 0.0);
        assert_eq!(caret, 100.0 + CARET_GAP);
    }

    #[test]
    fn an_overlong_run_slides_left_so_the_caret_lands_on_the_boxs_right_edge() {
        let box_w = 756.0;
        let (run, caret) = run_layout(900.0, 900.0, box_w, true);
        assert!(run < 0.0);
        assert_eq!(run + 900.0, box_w - CARET_GAP - CARET_W);
        assert_eq!(caret + CARET_W, box_w);
    }

    #[test]
    fn with_no_caret_the_run_uses_the_whole_box() {
        let box_w = 756.0;
        let (run, _) = run_layout(900.0, 900.0, box_w, false);
        assert_eq!(run + 900.0, box_w);
    }

    #[test]
    fn an_empty_run_keeps_the_designs_caret_gap() {
        let (run, caret) = run_layout(0.0, 0.0, 756.0, true);
        assert_eq!(run, 0.0);
        assert_eq!(caret, CARET_GAP);
    }

    #[test]
    fn the_caret_follows_the_insertion_point_whether_or_not_the_run_has_slid() {
        for run_w in [0.0, 1.0, 400.0, 753.0, 900.0, 5000.0] {
            let (run, caret) = run_layout(run_w, run_w, 756.0, true);
            assert_eq!(caret, run + run_w + CARET_GAP, "run_w={run_w}");
        }
    }

    #[test]
    fn the_run_scrolls_to_the_caret_rather_than_to_the_tail() {
        let box_w = 756.0;
        let avail = box_w - CARET_GAP - CARET_W;
        assert_eq!(run_layout(2000.0, 0.0, box_w, true), (0.0, CARET_GAP));
        assert_eq!(
            run_layout(2000.0, avail - 10.0, box_w, true),
            (0.0, avail - 10.0 + CARET_GAP)
        );
        let (run, caret) = run_layout(2000.0, 1000.0, box_w, true);
        assert_eq!(run, -(1000.0 - avail));
        assert_eq!(caret + CARET_W, box_w);
        for c in [0.0, 1.0, 500.0, 1999.0, 2000.0] {
            let (_, caret) = run_layout(2000.0, c, box_w, true);
            assert!(
                (0.0..=box_w - CARET_W).contains(&caret),
                "caret at {c} drew at {caret}"
            );
        }
    }

    #[test]
    fn the_head_is_the_text_before_the_insertion_point() {
        assert_eq!(run_and_head("wallace", 0), ("wallace", ""));
        assert_eq!(run_and_head("wallace", 3), ("wallace", "wal"));
        assert_eq!(run_and_head("wallace", 7), ("wallace", "wallace"));
        assert_eq!(run_and_head("wallace ", 8), ("wallace ", "wallace "));
        assert_eq!(run_and_head("", 0), ("", ""));
    }

    #[test]
    fn a_caret_inside_a_multi_byte_character_never_splits_it() {
        for q in ["суббота", "千と千尋", "Amélie", "🎬🎬", "aé千🎬z"] {
            for c in 0..=q.len() + 4 {
                let (run, head) = run_and_head(q, c);
                assert_eq!(run, q);
                assert!(q.starts_with(head), "the head must be a prefix: {head:?}");
                assert!(head.len() <= c.min(q.len()));
                assert!(c.min(q.len()) - head.len() < 4);
            }
        }
    }

    #[test]
    fn a_nul_cuts_the_run_and_the_caret_lands_inside_what_is_left() {
        assert_eq!(run_and_head("wal\0lace", 3), ("wal", "wal"));
        assert_eq!(run_and_head("wal\0lace", 8), ("wal", "wal"));
        assert_eq!(run_and_head("\0wallace", 4), ("", ""));
        assert_eq!(run_and_head("су\0ббота", 99), ("су", "су"));
    }

    #[test]
    fn a_box_too_narrow_for_the_caret_does_not_go_negative() {
        assert_eq!(run_layout(0.0, 0.0, 2.0, true), (0.0, 0.0));
    }
}
