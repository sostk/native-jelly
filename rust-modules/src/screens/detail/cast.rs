//! Cast-and-crew shelf geometry and Person navigation.


use crate::metadata::Detail;
use crate::catalog::ServerId;
use crate::ui::card_row::{self, CardAt, Face, RowStyle};
use crate::ui::label::HAlign;
use nj_machine::machine::{GroupId, Measure};
use crate::ui::text_view::TextView;
use crate::ui::consts::HEADING_H;
use crate::ui::widgets::Art;
#[cfg(test)]
use crate::ui::widgets::CARD_FOCUS_SCALE;
use crate::ui::{theme, Painter, Rect};

pub(crate) const CAST_ELEM_RANGE_START: u32 = 1152;
pub(crate) const CAST_ELEM_RANGE_END: u32 = 1664;
pub(crate) const CAST_GROUP: GroupId = GroupId(4);
const ROLE_LEADING: f32 = theme::size::CAPTION as f32 + theme::space::XS;
const ROLE_LINES: usize = 2;
const UNDER_H: f32 = RowStyle::CAST.name_h + theme::space::XS + ROLE_LEADING * ROLE_LINES as f32;

pub(crate) fn elem(index: usize) -> Option<u32> {
    (index < (CAST_ELEM_RANGE_END - CAST_ELEM_RANGE_START) as usize)
        .then_some(CAST_ELEM_RANGE_START + index as u32)
}

pub(crate) fn locate(key: u32) -> Option<usize> {
    (CAST_ELEM_RANGE_START..CAST_ELEM_RANGE_END)
        .contains(&key)
        .then(|| (key - CAST_ELEM_RANGE_START) as usize)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Action {
    None,
    OpenPerson {
        sid: ServerId,
        key: String,
        guid: String,
        name: String,
        thumb: String,
    },
}

pub(crate) fn action(d: &Detail, key: u32) -> Action {
    let Some(c) = locate(key).and_then(|i| d.credit(i)) else {
        return Action::None;
    };
    let person_key = c.person_key();
    if person_key.is_empty() {
        return Action::None;
    }
    Action::OpenPerson {
        sid: d.sid,
        key: person_key,
        guid: c.tag_key.clone(),
        name: c.tag.clone(),
        thumb: c.thumb.clone(),
    }
}

/// The headshots with their heading and the text under them, which is there with and without the focus.
pub(crate) fn block_h() -> f32 {
    HEADING_H + RowStyle::CAST.h + UNDER_H
}

pub(crate) fn face(d: &Detail, i: usize) -> Option<Face<'_>> {
    let c = d.credit(i)?;
    let art = Art::Person { sid: d.sid.raw(), key: c.thumb.as_str(), res: (300, 300) };
    Some(Face { art, resume: None })
}

/// The name and the job under a headshot, which every credit shows and not the focused one alone.
pub(crate) fn caption(p: Painter, d: &Detail, i: usize, at: &CardAt, focused: bool, measure: &dyn Measure) {
    let Some(c) = d.credit(i) else { return };
    label(p, &c.tag, d.credit_role(i).unwrap_or_default(), at.stands().cx(), at.rest.y, focused, measure);
}

/// Each person's own text slot, centred under the headshot. The label is PART of its tile: it
/// scrolls past either panel edge with it, at the slot's full width, and is never narrowed or
/// re-elided against the safe frame — which is what printed early ellipses on the names of tiles
/// sliding in or out at both edges.
fn label_frames(cx: f32, row_y: f32, measure: &dyn Measure) -> (Rect, Rect) {
    let budget = RowStyle::CAST.cell_w;
    let left = cx - budget * 0.5;
    let top = row_y + RowStyle::CAST.text_top();
    let name = Rect::new(left, top, budget, theme::size::LABEL as f32 + theme::space::XS);
    let role = Rect::new(left, top + measure.cap_h(theme::size::LABEL) + theme::space::XS,
        budget, ROLE_LEADING * ROLE_LINES as f32);
    (name, role)
}

fn role_view<'a>(role: &'a str, measure: &'a dyn Measure) -> TextView<'a> {
    TextView::new(role, theme::size::CAPTION, theme::TEXT_TERTIARY)
        .with_measure(measure).h(HAlign::Center).leading(ROLE_LEADING)
        .max_lines(ROLE_LINES).break_long_words()
}

fn label(
    p: Painter,
    name: &str,
    role: &str,
    cx: f32,
    row_y: f32,
    focused: bool,
    measure: &dyn Measure,
) {
    let (name_frame, role_frame) = label_frames(cx, row_y, measure);
    card_row::draw_name(p, name, card_row::LabelPlace::around(cx, name_frame.w), name_frame.y, theme::size::LABEL, focused, measure);
    if !role.is_empty() {
        role_view(role, measure).draw(p, role_frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct LabelMeasure;
    impl Measure for LabelMeasure {
        fn width(&self, text: &std::ffi::CStr, size: i32, _: bool) -> f32 {
            crate::ui::fit::estimated_width(&text.to_string_lossy(), size, 0.62)
        }
        fn cap_h(&self, size: i32) -> f32 { size as f32 * 0.75 }
        fn line_h(&self, size: i32) -> f32 { size as f32 * 1.2 }
    }

    /// Issue 13: a cast label is part of its tile. A headshot scrolling out past either panel edge
    /// carries its name and role with it at the slot's full width — no clamp to the safe frame,
    /// which narrowed and re-elided the names of tiles near both edges. `label_frames` takes no
    /// painter: nothing about a label's frame depends on where the shelf has scrolled to.
    #[test]
    fn a_cast_label_moves_off_screen_with_its_tile_and_keeps_its_own_width() {
        let measure = LabelMeasure;
        let budget = RowStyle::CAST.cell_w;
        let scr_w = crate::ui::consts::SCR_W;
        for cx in [-40.0, 60.0, scr_w - 60.0, scr_w + 40.0, 2300.0 + scr_w - 60.0] {
            let (name, role) = label_frames(cx, 100.0, &measure);
            for frame in [name, role] {
                assert_eq!(frame.x, cx - budget * 0.5, "the label rides its tile at {cx}");
                assert_eq!(frame.w, budget, "the label is never re-truncated at {cx}");
            }
            assert!(role.y + role.h <= 100.0 + RowStyle::CAST.h + UNDER_H,
                "both caption lines fit in the space the next shelf reserves");
        }
    }

    #[test]
    fn combined_crew_captions_fit_two_caption_lines_at_both_safe_edges() {
        let measure = LabelMeasure;
        let safe = crate::ui::consts::SAFE;
        for preference in nj_platform::i18n::SHIPPED {
            let locale = nj_platform::i18n::LocaleContext::resolve(preference, None, None, None, None);
            let caption = nj_platform::i18n::msg::browse_crew_director_writer_in(&locale);
            for center in [safe.x + RowStyle::CAST.w * 0.5,
                safe.x + safe.w - RowStyle::CAST.w * 0.5] {
                let (_, frame) = label_frames(center, 100.0, &measure);
                let view = role_view(caption, &measure);
                assert!(!view.truncates(frame.w), "combined {preference:?} job must remain complete");
                assert!(view.measure_h(frame.w) <= frame.h);
                // The premise only holds where the combined job is longer than one line; the
                // Chinese ones ("导演、编剧") and the Czech one ("Režie, scénář") fit a single line,
                // which the asserts above still grade.
                if !matches!(preference, nj_platform::i18n::Preference::ZhHans | nj_platform::i18n::Preference::ZhHant
                    | nj_platform::i18n::Preference::Cs) {
                    assert!(view.measure_h(frame.w) > ROLE_LEADING, "exercise the old one-line truncation");
                }
            }
        }
    }

    #[test]
    fn a_popped_headshot_stays_clear_of_its_name() {
        let (name, _) = label_frames(500.0, 100.0, &LabelMeasure);
        let popped = Rect::new(0.0, 100.0, RowStyle::CAST.w, RowStyle::CAST.h).scaled(CARD_FOCUS_SCALE);
        assert!(name.y - (popped.y + popped.h) >= theme::space::MD);
    }

    #[test]
    fn ok_on_a_crew_tile_opens_that_crew_members_page_not_an_actor_at_the_same_index() {
        fn credit(name: &str, role: &str, id: i64) -> crate::metadata::Cast {
            crate::metadata::Cast {
                tag: name.into(),
                role: role.into(),
                thumb: String::new(),
                id,
                tag_key: String::new(),
            }
        }
        let detail = Detail {
            sid: ServerId::UNSET,
            cast: vec![credit("Actor", "Role", 1)],
            crew: vec![credit("Writer", "Writer", 2)],
            ..Default::default()
        };
        assert_eq!(
            action(&detail, elem(1).unwrap()),
            Action::OpenPerson {
                sid: ServerId::UNSET,
                key: "2".into(),
                guid: String::new(),
                name: "Writer".into(),
                thumb: String::new(),
            }
        );
    }
}
