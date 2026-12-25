//! Related-shelf geometry and actions for [`super::DetailScreen`].

use crate::metadata::Detail;
use crate::catalog_fetch::PmsMovie;
use crate::screens::registry::tile_facts;
use crate::ui::card_row::{Face};
use nj_machine::machine::GroupId;
use crate::ui::widgets::Art;

pub(crate) const RELATED_ELEM_RANGE_START: u32 = 640;
pub(crate) const RELATED_ELEM_RANGE_END: u32 = 1152;
pub(crate) const RELATED_GROUP: GroupId = GroupId(3);
pub(crate) fn elem(index: usize) -> Option<u32> {
    (index < (RELATED_ELEM_RANGE_END - RELATED_ELEM_RANGE_START) as usize)
        .then_some(RELATED_ELEM_RANGE_START + index as u32)
}

pub(crate) fn locate(key: u32) -> Option<usize> {
    (RELATED_ELEM_RANGE_START..RELATED_ELEM_RANGE_END)
        .contains(&key)
        .then(|| (key - RELATED_ELEM_RANGE_START) as usize)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Action {
    None,
    OpenDetail(crate::catalog::ServerId, String),
}

pub(crate) fn action(d: &Detail, key: u32) -> Action {
    let Some(m) = locate(key).and_then(|i| d.related.get(i)) else {
        return Action::None;
    };
    if m.rk.is_empty() {
        return Action::None;
    }
    Action::OpenDetail(m.sid, m.rk.clone())
}

pub(crate) fn item<'a>(d: &'a Detail, key: u32) -> Option<&'a PmsMovie> {
    d.related.get(locate(key)?)
}

/// The face of a title in a row of posters: this section's, and the collection's.
pub(crate) fn face(item: &PmsMovie) -> Face<'_> {
    Face {
        art: Art::Poster(Some(tile_facts::of(item))),
        resume: item.resume_frac(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_related_key_round_trips() {
        for i in 0..512 {
            assert_eq!(locate(elem(i).unwrap()), Some(i));
        }
    }
}
