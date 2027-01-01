//! The programme on air on the channel that plays. The channel's own item names it, and is read when the
//! channel starts, when that programme ends, and every few minutes while the guide has nothing on.
use super::now_playing::{NowPlaying, What};
use super::{MetadataAdapter, MetadataState};
use crate::jf::convert::iso_to_unix;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// A programme as the server's guide has it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Programme {
    pub(crate) name: String,
    pub(crate) overview: String,
    /// When it starts and when it ends, in Unix seconds.
    pub(crate) times: Option<(i64, i64)>,
}

impl Programme {
    fn of(it: &crate::jf::models::BaseItemDto) -> Self {
        let at = |time: &Option<String>| time.as_deref().map(iso_to_unix).filter(|at| *at > 0);
        Self {
            name: crate::catalog_fetch::clean(&it.name),
            overview: it.overview.clone().unwrap_or_default(),
            times: at(&it.start_date).zip(at(&it.end_date)).filter(|(start, end)| end > start),
        }
    }
}

/// Before the channel is read again at the soonest, a failed read included.
const AGAIN_S: i64 = 60;
/// Before it is read again while the guide has nothing on, or does not say until when.
const GAP_S: i64 = 5 * 60;

/// How far the store is with following the channel that plays.
#[derive(Default)]
pub(super) struct Follow {
    /// When the channel is read again, in Unix seconds. `None` for what is no channel, and for a channel the
    /// server has no guide for.
    due: Option<i64>,
    /// The guide has had a programme for this channel.
    listed: bool,
    /// The read that is out, 0 for none.
    out: u32,
}

impl Follow {
    pub(super) fn from_now_on(now: &NowPlaying) -> Self {
        let What::Channel { on_air } = &now.what else { return Self::default() };
        Self { due: Some(0), listed: on_air.is_some(), out: 0 }
    }
}

/// An answered read: `None` for one that failed.
pub(super) struct Read {
    gen: u32,
    on_air: Option<Option<Programme>>,
}

/// MAIN THREAD, once a frame while the player is open: take the read that has landed, and send the next one
/// when it is due. Answers whether what is on air changed.
pub(crate) fn follow_channel(state: &mut MetadataState, adapter: &Arc<MetadataAdapter>,
    gate: &nj_machine::landgate::Gate, now_s: i64) -> bool {
    let landed = crate::stores::take_landing(gate, crate::stores::StoreId::Metadata, || {
        adapter.on_air.lock().unwrap_or_else(|e| e.into_inner()).take()
    });
    let changed = landed.is_some_and(|read| install(state, read, now_s));
    if state.follow.out == 0 && state.follow.due.is_some_and(|due| due <= now_s) {
        ask(state, adapter, now_s);
    }
    changed
}

fn ask(state: &mut MetadataState, adapter: &Arc<MetadataAdapter>, now_s: i64) {
    let Some(item) = state.asked.clone() else { return };
    let gen = adapter.on_air_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let worker = Arc::clone(adapter);
    let spawned = nj_base::task::spawn_small("on air", move || {
        // the mailbox is filled outside the guard, so a read that panics still answers
        let on_air = std::panic::catch_unwind(|| {
            let on_air = crate::catalog::client_for(item.sid)?.jf()?.on_air(&item.rk)?;
            Some(on_air.as_deref().map(Programme::of))
        }).unwrap_or(None);
        land(&worker, Read { gen, on_air });
    });
    if spawned { state.follow.out = gen } else { state.follow.due = Some(now_s + AGAIN_S) }
}

/// Leave the answer for the next frame. An older read that answers late does not take the place of a newer
/// one, which is the one that is waited for.
fn land(adapter: &MetadataAdapter, read: Read) {
    let mut landed = adapter.on_air.lock().unwrap_or_else(|e| e.into_inner());
    if landed.as_ref().is_none_or(|had| had.gen < read.gen) { *landed = Some(read); }
}

fn install(state: &mut MetadataState, read: Read, now_s: i64) -> bool {
    let follow = &mut state.follow;
    if read.gen != follow.out { return false; } // another item has been asked for since
    follow.out = 0;
    let Some(fresh) = read.on_air else {
        follow.due = Some(now_s + AGAIN_S);
        return false;
    };
    follow.listed |= fresh.is_some();
    follow.due = match fresh.as_ref().map(|programme| programme.times) {
        Some(Some((_, end))) => Some(end.max(now_s + AGAIN_S)),
        Some(None) => Some(now_s + GAP_S),
        None => follow.listed.then_some(now_s + GAP_S),
    };
    let Some(What::Channel { on_air }) = state.now.as_mut().map(|now| &mut now.what) else { return false };
    let changed = *on_air != fresh;
    *on_air = fresh;
    changed
}

#[cfg(test)]
mod tests {
    use super::super::now_playing::{ask_for, PlayItem};
    use super::*;

    /// What each answer says on the transport, and when the channel is read after it.
    #[test]
    fn the_programme_follows_the_guide() {
        let _g = nj_base::testlock::serial();
        const NOW: i64 = 1_765_000_000;
        let programme = |times| Some(Programme { name: "News".into(), overview: "Of the day.".into(), times });
        let mut state = MetadataState::default();
        let mut answer = |channel: &str, on_air: Option<Option<Programme>>, now_s: i64| {
            if state.asked.as_ref().is_none_or(|asked| asked.rk != channel) {
                ask_for(&mut state, &PlayItem::channel_for_test(crate::catalog::ServerId::UNSET, channel).into());
                assert_eq!(state.follow.due, Some(0), "read as it starts");
            }
            state.follow.out = 7;
            assert!(!install(&mut state, Read { gen: 6, on_air: Some(programme(None)) }, now_s), "an answer for another item");
            install(&mut state, Read { gen: 7, on_air }, now_s);
            let What::Channel { on_air } = state.now.clone().unwrap().what else { panic!() };
            (on_air, state.follow.due.map(|due| due - now_s))
        };
        let half_an_hour = Some((NOW - 600, NOW + 1_200));
        assert_eq!(answer("guide", Some(programme(half_an_hour)), NOW), (programme(half_an_hour), Some(1_200)), "until it ends");
        assert_eq!(answer("guide", None, NOW + 1_200), (programme(half_an_hour), Some(60)), "a failed read keeps what is known");
        assert_eq!(answer("guide", Some(programme(half_an_hour)), NOW + 1_260), (programme(half_an_hour), Some(60)),
            "the server has not moved on yet");
        assert_eq!(answer("guide", Some(None), NOW + 1_320), (None, Some(300)), "a gap in the guide");
        assert_eq!(answer("guide", Some(None), NOW + 1_620), (None, Some(300)));
        assert_eq!(answer("guide", Some(programme(None)), NOW + 1_920), (programme(None), Some(300)), "without times");
        assert_eq!(answer("no guide", Some(None), NOW), (None, None), "not asked again");

        let film = PlayItem::for_test(crate::catalog::ServerId::UNSET, "film", "/p");
        ask_for(&mut state, &film.into());
        assert_eq!(state.follow.due, None, "a film has no programme");
    }

    /// The channel before this one may answer last: a slow server and a viewer who goes on, or an app that
    /// takes no answers while it is in the background. The answer that is waited for still arrives.
    #[test]
    fn a_late_answer_for_the_channel_before_does_not_take_this_ones_place() {
        let _g = nj_base::testlock::serial();
        let adapter = Arc::new(MetadataAdapter::default());
        let mut state = MetadataState::default();
        ask_for(&mut state, &PlayItem::channel_for_test(crate::catalog::ServerId::UNSET, "this").into());
        state.follow.out = 2;
        let named = |name: &str| Some(Some(Programme { name: name.into(), ..Default::default() }));
        land(&adapter, Read { gen: 2, on_air: named("This one's") });
        land(&adapter, Read { gen: 1, on_air: named("The one before's") });
        assert!(follow_channel(&mut state, &adapter, nj_machine::landgate::fixture_gate(), 1_765_000_000));
        let What::Channel { on_air } = state.now.unwrap().what else { panic!() };
        assert_eq!(on_air.map(|programme| programme.name).as_deref(), Some("This one's"));
    }
}
