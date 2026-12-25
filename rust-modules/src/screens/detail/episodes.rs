//! Episode-filmstrip state, geometry and painting for [`super::DetailScreen`].
//!
//! A filmstrip cell owns two element identities: the still plays (and may be held for its item
//! menu), while the text block opens the episode's own detail page. Encoding the row in the key
//! keeps both targets distinct through restoration and reconciliation.

use std::ffi::CString;

use crate::metadata::{Detail, Episode};
use nj_machine::machine::GroupId;
use crate::ui::card_row::{CardAt, RowLifts, RowStyle, Shelf};
use crate::ui::text_lift::{TextLift, TOP_CENTRE};
use crate::ui::text_view::TextView;
use crate::ui::widgets::{self, PosterMark};
use crate::ui::{theme, Painter, Rect};

/// The strip's places are the last range and have no end: a season is as long as the server says.
/// A place is not what the engine holds (that is the episode's identity, `DetailScreen::sync_keys`).
pub(crate) const EPISODES_ELEM_RANGE_START: u32 = 1 << 16;
pub(crate) const EPISODES_GROUP: GroupId = GroupId(2);

pub(crate) const STYLE: RowStyle = RowStyle { text_h: 0.0, ..RowStyle::EPISODE };
pub(crate) const W: f32 = STYLE.w;
pub(crate) const H: f32 = STYLE.h;
const TITLE_DY: f32 = 46.0;
const TITLE_LEAD: f32 = 34.0;
const SUMMARY_LEAD: f32 = 34.0;
const SUMMARY_MAX_LINES: usize = 8;
const META_BOTTOM_PAD: f32 = 24.0;
const TEXT_PAD_X: f32 = theme::space::XS;
const TEXT_PAD_Y: f32 = theme::space::SM;
pub(crate) const STALE_ALPHA: f32 = 0.35;
/// The still's corner radius, shared by its scrim, progress bar and the label block's platter.
const CARD_RADIUS: f32 = 12.0;
/// The platter's padding around the label block.
const PLATTER_PAD: f32 = theme::space::MD;
/// Over the label block, where the still is near.
const PLATTER_PAD_TOP: f32 = theme::space::SM;
/// From the edge of the popped still to the platter.
const PLATTER_GAP: f32 = theme::space::SM;
/// From the top of a resting still to the capitals of the kicker. What is next to the still is the platter
/// and not the text, so the text stands farther away than under the other cards ([`RowStyle::text_top`]).
const TEXT_TOP: f32 = H + STYLE.grow_y() + PLATTER_GAP + PLATTER_PAD_TOP;
/// The label block's wrap width: the column inset by [`PLATTER_PAD`], focused or not.
const TEXT_W: f32 = W - 2.0 * PLATTER_PAD;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Row {
    #[default]
    Still,
    Text,
}

pub(crate) fn elem(index: usize, row: Row) -> Option<u32> {
    let place = u32::try_from(index).ok()?.checked_mul(2)? + u32::from(row == Row::Text);
    EPISODES_ELEM_RANGE_START.checked_add(place)
}

pub(crate) fn locate(key: u32) -> Option<(usize, Row)> {
    let raw = key.checked_sub(EPISODES_ELEM_RANGE_START)?;
    Some((
        (raw / 2) as usize,
        if raw & 1 == 0 { Row::Still } else { Row::Text },
    ))
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Action {
    None,
    Play(usize),
    OpenDetail(crate::catalog::ServerId, String),
}

pub(crate) fn action(d: &Detail, key: u32, loading: bool) -> Action {
    if loading {
        return Action::None;
    }
    let Some((i, row)) = locate(key) else {
        return Action::None;
    };
    let Some(ep) = d.episodes.get(i) else {
        return Action::None;
    };
    match row {
        Row::Still => Action::Play(i),
        Row::Text => Action::OpenDetail(d.sid, ep.rk.clone()),
    }
}

pub(crate) fn meta_layout(ep: &Episode, measure: &dyn nj_machine::machine::Measure) -> (f32, f32, f32) {
    let title_h = TextView::new(&ep.title, theme::size::BODY, theme::TEXT_PRIMARY)
        .bold()
        .with_measure(measure)
        .leading(TITLE_LEAD)
        .max_lines(2)
        .measure_h(TEXT_W)
        .max(TITLE_LEAD);
    let summary_y = TITLE_DY + title_h + theme::space::MD;
    let summary_h = if ep.summary.is_empty() {
        0.0
    } else {
        TextView::new(&ep.summary, theme::size::CAPTION, theme::TEXT_SECONDARY)
            .with_measure(measure)
            .leading(SUMMARY_LEAD)
            .max_lines(SUMMARY_MAX_LINES)
            .measure_h(TEXT_W)
    };
    let date_y = summary_y
        + summary_h
        + if ep.aired.is_empty() {
            0.0
        } else {
            theme::space::MD
        };
    let bottom = if ep.aired.is_empty() {
        summary_y + summary_h
    } else {
        date_y + theme::size::MICRO as f32
    };
    (date_y, summary_y, bottom + META_BOTTOM_PAD)
}

/// The label block under the still that stands at `still`.
pub(crate) fn meta_rect(ep: &Episode, still: Rect, measure: &dyn nj_machine::machine::Measure) -> Rect {
    let (_, _, h) = meta_layout(ep, measure);
    Rect::new(
        still.x - TEXT_PAD_X,
        still.y + meta_top() - TEXT_PAD_Y,
        W + 2.0 * TEXT_PAD_X,
        h + 2.0 * TEXT_PAD_Y,
    )
}

pub(crate) fn block_h(d: &Detail, measure: &dyn nj_machine::machine::Measure) -> f32 {
    d
        .episodes
        .iter()
        .map(|e| meta_layout(e, measure).2)
        .fold(0.0, f32::max)
        + meta_top()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Glyph {
    Play,
    Watched,
    None,
}

struct State {
    glyph: Glyph,
    label: String,
    progress: Option<f32>,
}

fn state(ep: &Episode) -> State {
    let in_progress = ep.dur_ms > 0 && ep.resume_ms > 0 && ep.resume_ms < ep.dur_ms;
    if in_progress {
        return State {
            glyph: Glyph::None,
            label: crate::ui::fmt::time_left(ep.dur_ms - ep.resume_ms),
            progress: Some((ep.resume_ms as f32 / ep.dur_ms as f32).clamp(0.0, 1.0)),
        };
    }
    State {
        glyph: if ep.watched {
            Glyph::Watched
        } else {
            Glyph::Play
        },
        label: if ep.dur_ms > 0 {
            crate::ui::fmt::dur_long(ep.dur_ms)
        } else {
            String::new()
        },
        progress: None,
    }
}

pub(crate) fn watch_state(ep: &Episode) -> PosterMark {
    let st = state(ep);
    if st.progress.is_some() {
        PosterMark::InProgress
    } else if st.glyph == Glyph::Watched {
        PosterMark::Watched
    } else {
        PosterMark::None
    }
}

/// From the top of a resting still to the line of its kicker.
fn meta_top() -> f32 { TEXT_TOP - kicker_cap_top() }

/// The kicker's cap-top offset from its texture origin — fixed by the font, so callers compute it
/// once per draw rather than once per cell.
fn kicker_cap_top() -> f32 {
    nj_gfx::text::text_cap_band(theme::size::CAPTION, 0).0
}

pub(crate) fn draw(
    p: Painter,
    d: &Detail,
    shelf: &Shelf<'_>,
    lifts: &RowLifts,
    measure: &dyn nj_machine::machine::Measure,
    meta: crate::metadata::MetadataView<'_>,
) {
    let (p, cap_top) = (p.alpha(stale_alpha(d, meta)), kicker_cap_top());
    shelf.each(|i, at, _| draw_cell(p, d, &d.episodes[i], &at, &lifts.lift(i), cap_top, measure));
}

/// Episode `i` alone, whichever of its two stops holds focus.
pub(crate) fn draw_one(
    p: Painter,
    d: &Detail,
    i: usize,
    shelf: &Shelf<'_>,
    lifts: &RowLifts,
    measure: &dyn nj_machine::machine::Measure,
    meta: crate::metadata::MetadataView<'_>,
) {
    let Some(ep) = d.episodes.get(i) else { return };
    draw_cell(p.alpha(stale_alpha(d, meta)), d, ep, &shelf.at(i), &lifts.lift(i), kicker_cap_top(), measure);
}

fn stale_alpha(d: &Detail, meta: crate::metadata::MetadataView<'_>) -> f32 {
    if meta.season_loading(d.sid, &d.rk) { STALE_ALPHA } else { 1.0 }
}

/// One filmstrip cell. `at` is the still's place and pop; `lift` is the label block's own focus
/// state (earned by the TEXT stop alone). The block's plate shows for either stop, at whichever of
/// the two is further along.
#[allow(clippy::too_many_arguments)]
fn draw_cell(
    p: Painter,
    d: &Detail,
    ep: &Episode,
    at: &CardAt,
    lift: &TextLift,
    kicker_cap_top: f32,
    measure: &dyn nj_machine::machine::Measure,
) {
    let (x, scale) = (at.stands().x, at.scale);
    let pop = widgets::pop_factor(scale);
    let popped = pop > 0.0;
    let card = Rect::new(x, at.rest.y, W, H);
    widgets::draw_card(
        p,
        card,
        d.sid.raw(),
        &ep.thumb,
        (640, 360),
        CARD_RADIUS,
        popped,
        scale,
    );
    let drawn = if popped {
        card.scaled(scale)
    } else {
        card
    };
    let st = state(ep);
    widgets::art_scrim(
        p,
        drawn,
        CARD_RADIUS,
        widgets::STILL_SCRIM_H_1,
        widgets::STILL_SCRIM_A,
    );
    widgets::still_line(
        p,
        drawn,
        watch_state(ep),
        "",
        &st.label,
        true,
        st.progress.is_some(),
        measure,
    );
    if let Some(frac) = st.progress {
        widgets::progress_bar(p, drawn, CARD_RADIUS, 5.0, frac);
    }

    // Every episode's label block draws in the same ink; focus is marked by the shared
    // `ui::text_lift` treatment. The plate shows while the still pops or the text is lifted; the
    // scale and shadow belong to the text stop alone, and the still above does not follow them.
    let text_top = at.rest.y + TEXT_TOP - kicker_cap_top;
    let (date_y, summary_y, content_h_with_pad) = meta_layout(ep, measure);
    let text_x = x + PLATTER_PAD;
    let labels = |p: Painter| {
        if let Ok(kicker) = CString::new(nj_platform::i18n::msg::browse_detail_episode_number(ep.index as i64)) {
            p.text(
                kicker.as_ptr(),
                text_x,
                text_top,
                theme::size::CAPTION,
                theme::EP_META_INK,
                0,
                1,
            );
        }
        TextView::new(&ep.title, theme::size::BODY, theme::EP_TITLE_INK)
        .bold()
        .with_measure(measure)
        .leading(TITLE_LEAD)
        .max_lines(2)
        .draw(p, Rect::new(text_x, text_top + TITLE_DY, TEXT_W, 0.0));
        if !ep.summary.is_empty() {
            TextView::new(&ep.summary, theme::size::CAPTION, theme::EP_SUMMARY_INK)
            .with_measure(measure)
            .leading(SUMMARY_LEAD)
            .max_lines(SUMMARY_MAX_LINES)
            .draw(p, Rect::new(text_x, text_top + summary_y, TEXT_W, 0.0));
        }
        let date = crate::ui::fmt::pretty_date(&ep.aired, 0);
        if let Ok(date) = CString::new(date) {
            let width = p.text(
                date.as_ptr(),
                text_x,
                text_top + date_y,
                theme::size::MICRO,
                theme::EP_META_INK,
                0,
                0,
            );
            if !ep.rating.is_empty() {
                let (top, baseline) = nj_gfx::text::text_cap_band(theme::size::MICRO, 0);
                crate::ui::widgets::keyline_chip(
                    p,
                    text_x + width + theme::space::SM,
                    text_top + date_y + (top + baseline) * 0.5,
                    &ep.rating,
                    theme::EP_META_INK,
                    measure,
                );
            }
        }
    };
    let plate_factor = pop.max(lift.factor());
    if plate_factor <= 0.0 {
        return labels(p);
    }
    // Hug the content: the top sits `PLATTER_PAD_TOP` above the kicker's cap-top, the bottom
    // `PLATTER_PAD` below the date/rating row `meta_layout` measured to.
    let platter_top = text_top + kicker_cap_top - PLATTER_PAD_TOP;
    let content_h = content_h_with_pad - META_BOTTOM_PAD - kicker_cap_top;
    let platter = Rect::new(x, platter_top, W, content_h + PLATTER_PAD_TOP + PLATTER_PAD);
    crate::ui::text_lift::draw(p, platter, CARD_RADIUS, lift, plate_factor, TOP_CENTRE, labels);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_and_text_have_distinct_stable_keys() {
        for i in (0..600).chain([100_000]) {
            let still = elem(i, Row::Still).unwrap();
            let text = elem(i, Row::Text).unwrap();
            assert_ne!(still, text);
            assert_eq!(locate(still), Some((i, Row::Still)));
            assert_eq!(locate(text), Some((i, Row::Text)));
        }
    }

    #[test]
    fn in_progress_wins_over_watched() {
        let ep = Episode {
            watched: true,
            resume_ms: 30,
            dur_ms: 100,
            ..Default::default()
        };
        assert_eq!(watch_state(&ep), PosterMark::InProgress);
    }

    #[test]
    fn a_resume_at_the_end_is_not_in_progress() {
        let ep = Episode {
            watched: true,
            resume_ms: 100,
            dur_ms: 100,
            ..Default::default()
        };
        assert_eq!(watch_state(&ep), PosterMark::Watched);
    }

    #[test]
    fn an_episode_still_resolves_its_three_states_into_one_mark() {
        let fresh = Episode {
            dur_ms: 100,
            ..Default::default()
        };
        let partial = Episode {
            dur_ms: 100,
            resume_ms: 25,
            ..Default::default()
        };
        let watched = Episode {
            dur_ms: 100,
            watched: true,
            ..Default::default()
        };
        assert_eq!(
            (state(&fresh).glyph, state(&fresh).progress),
            (Glyph::Play, None)
        );
        assert_eq!(state(&partial).glyph, Glyph::None);
        assert_eq!(state(&partial).progress, Some(0.25));
        assert_eq!(
            (state(&watched).glyph, state(&watched).progress),
            (Glyph::Watched, None)
        );
    }

    #[test]
    fn an_episode_resolves_the_same_three_states_for_the_menu_opened_on_it() {
        for (ep, expected) in [
            (
                Episode {
                    dur_ms: 100,
                    ..Default::default()
                },
                PosterMark::None,
            ),
            (
                Episode {
                    dur_ms: 100,
                    resume_ms: 25,
                    ..Default::default()
                },
                PosterMark::InProgress,
            ),
            (
                Episode {
                    dur_ms: 100,
                    watched: true,
                    ..Default::default()
                },
                PosterMark::Watched,
            ),
        ] {
            assert_eq!(watch_state(&ep), expected);
        }
    }

    #[test]
    fn the_state_line_clears_the_full_bleed_bar_at_every_pop_phase() {
        const BAR_H: f32 = 5.0;
        assert!(crate::ui::widgets::STILL_LINE_BOT > BAR_H);
        assert!(
            crate::ui::widgets::STILL_SCRIM_H_1
                > crate::ui::widgets::STILL_LINE_BOT + crate::ui::widgets::STILL_GLYPH_D
        );
        let card = Rect::new(0.0, 0.0, W, H);
        for scale in [1.0, 1.045, widgets::CARD_FOCUS_SCALE] {
            let drawn = card.scaled(scale);
            let bar = Rect::new(drawn.x, drawn.y + drawn.h - BAR_H, drawn.w, BAR_H);
            assert_eq!((bar.x, bar.w), (drawn.x, drawn.w), "the bar is full bleed");
            assert!((bar.y + bar.h - (drawn.y + drawn.h)).abs() < 0.01);
            assert!(crate::ui::widgets::STILL_SCRIM_H_1 < drawn.h);
        }
    }

    fn cell_census(scale: f32, lift: &TextLift) -> Vec<(u64, Rect)> {
        let measure = crate::ui::fixture::FixtureMeasure;
        let d = Detail::default();
        let ep = Episode { dur_ms: 100, ..Default::default() };
        crate::ui::draw_census::capture(|| {
            let at = CardAt { rest: Rect::new(0.0, 0.0, W, H), aside: 0.0, scale };
            draw_cell(Painter::recording(), &d, &ep, &at, lift, kicker_cap_top(), &measure)
        })
    }

    fn settled_lift(focused: bool) -> TextLift {
        let mut lift = TextLift::new();
        for _ in 0..240 {
            lift.step(focused, 1.0 / 60.0);
        }
        lift
    }

    /// The label block's plate shows while either stop of the cell holds focus, and nothing of it
    /// survives once focus has left and the spring has settled.
    #[test]
    fn the_label_plate_shows_for_either_stop_and_leaves_nothing_at_rest() {
        let _g = nj_base::testlock::serial();
        let rest = cell_census(1.0, &TextLift::new());
        assert!(
            cell_census(widgets::CARD_FOCUS_SCALE, &TextLift::new()).len() > rest.len(),
            "the still's pop shows the plate"
        );
        assert!(
            cell_census(1.0, &settled_lift(true)).len() > rest.len(),
            "the text stop's lift shows the plate"
        );

        let mut lift = settled_lift(true);
        for _ in 0..240 {
            lift.step(false, 1.0 / 60.0);
        }
        assert_eq!(cell_census(1.0, &lift), rest);
    }
}
