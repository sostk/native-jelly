//! **The optional clock at the top right** (issue #108): Settings → *Show clock*, off by default.
//!
//! Two surfaces draw it at one place: the shared top bar's chrome pass, and the player's transport
//! while the controls are up — never over bare video. The right end of the bar is the profile
//! chip's empty mirror, and `app::chrome`'s `the_clock_clears_every_languages_full_tab_strip` holds
//! that the widest strip the app ships leaves it room.
//!
//! A settled page presents nothing, so a clock on screen has to ask for the frame that changes it:
//! [`MinuteWatch`] does, once a minute and only while the setting is on.

use crate::ui::consts::{MARGIN_X, SCR_W};
use crate::ui::theme::{self, size};
use crate::ui::widgets::{CHIP_FRAME, TAB_TRACK_PAD};
use crate::ui::{Painter, Rect};
use nj_machine::machine::Measure;
use std::ffi::CString;

/// The clock's right edge: the safe frame's, opposite the profile chip.
const RIGHT: f32 = SCR_W - MARGIN_X;

/// Whether the owner asked for it. `session::peek` is the in-memory cache, cheap per frame.
pub(crate) fn shown() -> bool {
    crate::catalog::session::peek().show_clock
}

/// Air between the digits and either end of the bar's capsule.
const PLATE_PAD: f32 = crate::ui::theme::space::SM;

/// The bar's capsule: the tab track's height, wide enough for any time of day. Measured on a
/// '0' template, so a changing digit never moves it.
pub(crate) fn plate(measure: &dyn Measure) -> Rect {
    let w = measure.width_str("00:00", size::BODY, true) + 2.0 * PLATE_PAD;
    Rect::new(RIGHT - w, CHIP_FRAME.y - TAB_TRACK_PAD, w, CHIP_FRAME.h + 2.0 * TAB_TRACK_PAD)
}

/// The clock on the shared top bar, on the tab track's flat ground: the page under it can be any
/// artwork, a white sky included.
pub(crate) fn draw_on_bar(p: Painter, measure: &dyn Measure) {
    let r = plate(measure);
    p.rect_sheened(r, r.h * 0.5, theme::scrim_black(theme::TAB_TRACK_A_TOP), theme::scrim_black(theme::TAB_TRACK_A_BOT));
    text(p, r.x + r.w * 0.5, 1);
}

/// The clock over the player's top scrim, flush with the safe frame like the rest of the transport.
pub(crate) fn draw_on_scrim(p: Painter) {
    text(p, RIGHT, 2);
}

/// The digits on the shared bar's centre line, aligned on `x` as `Painter::text` spells it.
fn text(p: Painter, x: f32, align: i32) {
    let Ok(text) = CString::new(crate::ui::fmt::local_clock_digits(nj_base::wallclock::unix_s())) else { return };
    let y = nj_gfx::text::text_vcenter_y(size::BODY, 1, CHIP_FRAME.cy());
    p.text(text.as_ptr(), x, y, size::BODY, theme::TEXT_PRIMARY, align, 1);
}

/// Notices the minute turning, for the loop to invalidate on.
#[derive(Default)]
pub(crate) struct MinuteWatch {
    minute: Option<i64>,
}

impl MinuteWatch {
    /// Whether a clock that is `shown` now reads differently from the last call.
    pub(crate) fn turned(&mut self, shown: bool, unix_s: i64) -> bool {
        let now = shown.then(|| unix_s.div_euclid(60));
        let turned = now.is_some() && self.minute.is_some() && now != self.minute;
        self.minute = now;
        turned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_shown_clock_asks_for_a_frame_and_only_when_the_minute_turns() {
        let mut w = MinuteWatch::default();
        assert!(!w.turned(false, 59));
        assert!(!w.turned(false, 60), "a hidden clock leaves a settled page asleep");
        assert!(!w.turned(true, 61), "turning it on repaints through the settings write");
        assert!(!w.turned(true, 119));
        assert!(w.turned(true, 120));
        assert!(!w.turned(true, 121), "one frame per minute");
        assert!(w.turned(true, 60), "a clock set back is a different time too");
    }
}
