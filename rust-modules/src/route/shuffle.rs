//! A series' Shuffle: the episode order is drawn by the server off the main thread, and the
//! first episode starts through [`super::request_play_shuffled`] once it lands. Every queue
//! neighbour after that walks the same order (`ResolveEnv::queue_order`).
use std::sync::{Arc, Mutex};

use crate::catalog::ServerId;

/// A drawn shuffle, ready to play: its first episode's queue row and the whole order.
#[derive(Clone)]
pub(crate) struct Shuffle {
    pub(crate) sid: ServerId,
    pub(crate) first: super::UpNext,
    pub(crate) order: Arc<[String]>,
}

/// The ticket of the latest request and what its worker found: `None` while drawing, then
/// `Some(None)` for a draw that failed. A later request's ticket supersedes an earlier landing.
static SLOT: Mutex<(u64, Option<Option<Shuffle>>)> = Mutex::new((0, None));

/// Draw `series_rk`'s order on `sid` off the main thread. Returns the ticket [`take`] answers to.
pub(crate) fn request(sid: ServerId, series_rk: &str) -> u64 {
    let ticket = issue();
    let series_rk = series_rk.to_owned();
    let work = move || {
        let found = std::panic::catch_unwind(|| draw(sid, &series_rk)).ok().flatten();
        crate::player::log(&format!("shuffle: series={series_rk} drawn={}", found.as_ref().map_or(0, |s| s.order.len())));
        land(ticket, found);
    };
    if !nj_base::task::spawn_small("shuffle", work) {
        land(ticket, None);
    }
    ticket
}

/// The landing for `ticket`, once: `Some(None)` when the draw failed, `None` while it is still
/// drawing or after a later request superseded it.
pub(crate) fn take(ticket: u64) -> Option<Option<Shuffle>> {
    let mut slot = SLOT.lock().unwrap_or_else(|e| e.into_inner());
    if slot.0 == ticket { slot.1.take() } else { None }
}

/// A new ticket, superseding every earlier one and whatever it found.
fn issue() -> u64 {
    let mut slot = SLOT.lock().unwrap_or_else(|e| e.into_inner());
    *slot = (slot.0 + 1, None);
    slot.0
}

fn land(ticket: u64, found: Option<Shuffle>) {
    let mut slot = SLOT.lock().unwrap_or_else(|e| e.into_inner());
    if slot.0 == ticket {
        slot.1 = Some(found);
    }
}

/// The order, and its first episode as a queue row: the same one-item queue read a play start
/// makes, so the row carries the part and codecs `request_play` needs.
fn draw(sid: ServerId, series_rk: &str) -> Option<Shuffle> {
    let client = crate::catalog::client_for(sid)?;
    let order: Arc<[String]> = client.shuffled_episodes(series_rk)?.into();
    let queue = client.create_play_queue(order.first()?, false, &[])?;
    let first = queue.items.iter().find_map(super::plan::up_next_of)?;
    Some(Shuffle { sid, first, order })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn() -> Shuffle {
        Shuffle { sid: ServerId::UNSET, first: super::super::UpNext::default(), order: Arc::from(vec!["1".to_owned()]) }
    }

    #[test]
    fn a_landing_answers_its_own_ticket_once() {
        let _g = nj_base::testlock::serial();
        let t = issue();
        assert!(take(t).is_none(), "nothing while the draw is out");
        land(t, Some(drawn()));
        assert!(matches!(take(t), Some(Some(s)) if s.order.len() == 1));
        assert!(take(t).is_none(), "a landing is taken once");
    }

    #[test]
    fn a_later_press_supersedes_an_earlier_draw() {
        let _g = nj_base::testlock::serial();
        let first = issue();
        let second = issue();
        land(first, Some(drawn()));
        assert!(take(first).is_none() && take(second).is_none(), "the superseded draw never lands");
        land(second, None);
        assert!(matches!(take(second), Some(None)), "a failed draw still answers its ticket");
    }
}
