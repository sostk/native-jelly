//! Extras shelf: captioned preview tiles for trailers, behind-the-scenes, and the rest.
//!
//! OK plays a playable extra only. A missing thumb draws the card placeholder. The hero Trailer
//! disc is a separate control and stays until a preview path replaces it.

use crate::metadata::{extra_play_context, Detail, Extra};
use crate::screens::registry::PlayIntent;
use crate::ui::card_row::{Face, RowStyle, TileLabel};
use nj_machine::machine::GroupId;
use crate::ui::widgets::Art;

pub(crate) const EXTRAS_ELEM_RANGE_START: u32 = 1728;
/// Stops before published detail keys (`FIRST_ITEM_ELEM` 2048). 32 tiles is the shelf cap.
pub(crate) const EXTRAS_ELEM_RANGE_END: u32 = 1760;
pub(crate) const EXTRAS_GROUP: GroupId = GroupId(6);
const MAX: usize = (EXTRAS_ELEM_RANGE_END - EXTRAS_ELEM_RANGE_START) as usize;
pub(crate) const STYLE: RowStyle = RowStyle::EPISODE;

pub(crate) fn elem(index: usize) -> Option<u32> {
    (index < MAX).then_some(EXTRAS_ELEM_RANGE_START + index as u32)
}

pub(crate) fn locate(key: u32) -> Option<usize> {
    (EXTRAS_ELEM_RANGE_START..EXTRAS_ELEM_RANGE_END)
        .contains(&key)
        .then(|| (key - EXTRAS_ELEM_RANGE_START) as usize)
}

pub(crate) fn len(d: &Detail) -> usize {
    d.extras.len().min(MAX)
}

/// Play fields for one extra. `None` when the tile is missing or has no playable file.
pub(crate) fn play(d: &Detail, key: u32) -> Option<PlayIntent> {
    let extra = locate(key).and_then(|i| d.extras.get(i)).filter(|e| e.playable())?;
    Some(PlayIntent::Item {
        sid: crate::route::item_sid(d.sid),
        rk: extra.rk.clone(),
        part: extra.part.clone(),
        vcodec: extra.vcodec.clone(),
        acodec: extra.acodec.clone(),
        title: extra.hud_title(d.title.as_str()).to_string(),
        context: extra_play_context(extra).into(),
    })
}

pub(crate) fn face(d: &Detail, i: usize) -> Option<Face<'_>> {
    let extra = d.extras.get(i)?;
    Some(Face {
        art: Art::Thumb { sid: d.sid.raw(), key: extra.thumb.as_str(), res: (STYLE.w as i32, STYLE.h as i32) },
        resume: None,
    })
}

pub(crate) fn label(extra: &Extra) -> TileLabel {
    let title = if extra.title.is_empty() { extra.caption() } else { extra.title.as_str() };
    TileLabel::titled(title, extra.caption())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extras_range_abuts_about_and_stays_below_published_keys() {
        assert_eq!(super::super::about::ABOUT_ELEM_RANGE_END, EXTRAS_ELEM_RANGE_START);
        assert!(EXTRAS_ELEM_RANGE_END <= 2048);
        assert!(EXTRAS_ELEM_RANGE_START < EXTRAS_ELEM_RANGE_END);
    }

    #[test]
    fn every_extras_key_round_trips() {
        for i in 0..MAX {
            assert_eq!(locate(elem(i).unwrap()), Some(i));
        }
        assert!(elem(MAX).is_none());
    }

    #[test]
    fn ok_plays_a_playable_extra_and_refuses_one_without_a_file() {
        let playable = Extra {
            rk: "9".into(),
            part: "/p".into(),
            title: "Featurette".into(),
            subtype: "behindTheScenes".into(),
            extra_type: 5,
            ..Default::default()
        };
        let dead = Extra {
            rk: "8".into(),
            title: "No file".into(),
            subtype: "trailer".into(),
            extra_type: 1,
            ..Default::default()
        };
        let d = Detail {
            title: "Movie".into(),
            extras: vec![playable, dead],
            ..Default::default()
        };
        let intent = play(&d, elem(0).unwrap()).expect("playable extra");
        match intent {
            PlayIntent::Item { rk, part, context, .. } => {
                assert_eq!(rk, "9");
                assert_eq!(part, "/p");
                assert_eq!(context, crate::metadata::EXTRA_CONTEXT);
            }
            PlayIntent::Movie(_) => panic!("an extra is not the parent movie"),
        }
        assert!(play(&d, elem(1).unwrap()).is_none());
    }
}
