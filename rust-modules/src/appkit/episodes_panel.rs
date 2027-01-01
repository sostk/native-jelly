//! In-player Episodes strip: the season of the episode that plays as a [card strip](crate::appkit::card_strip)
//! (still, number and title, and what the strip on the title's page says of each), opened from the HUD's
//! Episodes tab. It opens on the episode that plays; OK starts another where the viewer left it, as Next does.
//!
//! The season is the metadata store's ([`crate::metadata::follow_season`]).
use crate::appkit::card_strip::{CardStripState, StripCard};
use crate::appkit::episode_state;
use crate::metadata::{Episode, MetadataView};
use crate::ui::widgets::Art;

/// How many episodes the strip lists.
pub(crate) fn count(meta: MetadataView<'_>) -> usize {
    meta.playing_season().len()
}

fn plays(meta: MetadataView<'_>, ep: &Episode) -> bool {
    meta.asked().is_some_and(|item| item.rk == ep.rk)
}

/// The strip as it opens: on the episode that plays.
pub(crate) fn open(meta: MetadataView<'_>) -> CardStripState {
    CardStripState::at(meta.playing_season().iter().position(|ep| plays(meta, ep)).unwrap_or(0))
}

/// The episode OK on card `sel` starts: `None` on the one that plays.
pub(crate) fn pick(meta: MetadataView<'_>, sel: i32) -> Option<String> {
    meta.playing_season().get(sel.max(0) as usize).filter(|ep| !plays(meta, ep)).map(|ep| ep.rk.clone())
}

pub(crate) fn draw(
    strip: &CardStripState,
    ps: &crate::route::PlaybackSession,
    appear: f32,
    measure: &dyn nj_machine::machine::Measure,
    meta: MetadataView<'_>,
) {
    let season = meta.playing_season();
    let sid = crate::route::asked_for(ps).0.raw();
    let at_ms = crate::player::intended_pos_ns(ps) / 1_000_000;
    strip.draw(appear, measure, season.len(), |i| card(&season[i], sid, plays(meta, &season[i]).then_some(at_ms)));
}

/// The card of `ep` on server `sid`. `playing` is where the one that plays is: its card goes along with the
/// transport, which the list does not.
fn card(ep: &Episode, sid: u16, playing: Option<i64>) -> StripCard<'_> {
    let state = episode_state::at(ep, playing.unwrap_or(ep.resume_ms));
    StripCard {
        art: Art::Thumb { sid, key: &ep.thumb, res: (480, 270) },
        title: if ep.index > 0 { format!("{}  {}", ep.index, ep.title) } else { ep.title.clone() },
        detail: state.label,
        marked: playing.is_some(),
        seen: state.mark,
        progress: state.progress,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::widgets::PosterMark;

    /// A card names the episode by its number and title, and says how it stands as the title's page does. The
    /// one that plays wears the mark and stands where the playback is.
    #[test]
    fn a_card_says_what_the_titles_page_says_and_the_playing_one_where_it_is() {
        let _g = nj_base::testlock::serial();
        let min = 60_000;
        let begun = Episode { index: 3, title: "Third".into(), dur_ms: 40 * min, resume_ms: 10 * min, ..Default::default() };
        let shown = |ep: &Episode, playing| {
            let card = card(ep, 0, playing);
            (card.title, card.detail, card.marked, card.seen, card.progress)
        };
        let page = episode_state::of(&begun);
        assert_eq!(shown(&begun, None), ("3  Third".into(), page.label, false, PosterMark::InProgress, Some(0.25)));
        assert_eq!(shown(&begun, Some(30 * min)),
            ("3  Third".into(), crate::ui::fmt::time_left(10 * min), true, PosterMark::InProgress, Some(0.75)));
        let watched = Episode { watched: true, resume_ms: 0, index: 0, ..begun };
        assert_eq!(shown(&watched, None), ("Third".into(), crate::ui::fmt::dur_long(40 * min), false, PosterMark::Watched, None),
            "an episode without a number has none on its card");
    }
}
