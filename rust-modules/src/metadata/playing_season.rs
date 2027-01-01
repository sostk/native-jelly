//! The season of the episode that plays, for the player's row of episodes. It is known without a request
//! where the page of the show lies under the player, and read otherwise once the episode has started. The
//! next episode of it goes on with the list ([`leave`]), because a long season is a large answer to ask for
//! with each of its episodes. The server has the last word on what is watched and how far: the list is read
//! again when the viewer goes to the row, whose cards stay meanwhile.
use super::{fetch_episodes, Episode, MetadataState, What};
use crate::catalog::ServerId;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

/// What the player shows of the season, or is about to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SeasonNeed {
    #[default]
    Nothing,
    /// Whether it has another episode: the transport is up, with the button for the row in it.
    Button,
    /// The row, or the buttons that open it have the focus.
    Row,
}

/// A season as it was read: the episodes of it that the server has a file for, in its order.
#[derive(Default)]
pub(super) struct Listed {
    sid: ServerId,
    /// Its key, empty where the page that listed it did not name one.
    season: String,
    episodes: Vec<Episode>,
}

impl Listed {
    fn new(sid: ServerId, season: String, episodes: impl IntoIterator<Item = Episode>) -> Self {
        Self { sid, season, episodes: episodes.into_iter().filter(|ep| !ep.missing).collect() }
    }

    fn has(&self, sid: ServerId, rk: &str) -> bool {
        self.sid == sid && self.episodes.iter().any(|ep| ep.rk == rk)
    }
}

/// How far the store is with the season of the episode that plays. One for each episode that is asked for, so
/// the answer to a read for the one before has nowhere to go.
#[derive(Default)]
pub(super) struct PlayingSeason {
    listed: Option<Listed>,
    /// The player goes from this episode to another one.
    goes_on: bool,
    /// `listed` was read since the episode was asked for.
    fresh: bool,
    /// The most it was read for while that was needed: a read that failed is tried again when more is, or
    /// when it is needed again.
    asked: SeasonNeed,
    out: Option<Receiver<Option<Listed>>>,
}

impl PlayingSeason {
    pub(super) fn episodes(&self) -> &[Episode] {
        self.listed.as_ref().map_or(&[], |listed| &listed.episodes)
    }
}

/// The player goes from its episode to another one. `at` is where it leaves it, in ms, and whether that counts
/// as watched: what the list says of it until the server is asked, so that it can be gone back to at once.
/// `None` where the server is told nothing either.
pub(super) fn leave(state: &mut MetadataState, at: Option<(i64, bool)>) {
    let season = &mut state.season;
    season.goes_on = true;
    let (Some((at_ms, watched)), Some(item), Some(listed)) = (at, &state.asked, &mut season.listed) else { return };
    if let Some(ep) = listed.episodes.iter_mut().find(|ep| ep.rk == item.rk) {
        ep.watched |= watched;
        ep.resume_ms = if watched { 0 } else { at_ms };
    }
}

/// The player was asked for `(sid, rk)`, and `state.now` says what that is. An episode that is started from
/// anywhere but the player takes nothing over: its page can have been read since.
pub(super) fn ask_for(state: &mut MetadataState, sid: ServerId, rk: &str) {
    let before = std::mem::take(&mut state.season);
    if !matches!(state.now.as_ref().map(|now| &now.what), Some(What::Episode { .. })) { return; }
    let held = before.listed.filter(|listed| before.goes_on && listed.has(sid, rk));
    state.season.listed = held.or_else(|| {
        let open = state.pages.iter().rev().filter_map(|page| page.detail.as_ref());
        open.filter(|d| d.sid == sid && d.episodes.iter().any(|ep| ep.rk == rk))
            .map(|d| Listed::new(sid, d.listed.clone(), d.episodes.iter().cloned())).next()
    });
}

/// MAIN THREAD, once a frame while the player is open: take in the read that has landed, and send the one that
/// `need` asks for. Answers whether the season changed.
pub(crate) fn follow_season(state: &mut MetadataState, gate: &nj_machine::landgate::Gate, need: SeasonNeed) -> bool {
    let changed = take_in(state, gate);
    if let Some((sid, rk, season, reply)) = due(state, need) {
        // A worker that does not start or does not come back drops `reply`, which is a read that failed.
        nj_base::task::spawn_small("season", move || { let _ = reply.send(read(sid, &rk, season)); });
    }
    changed
}

fn take_in(state: &mut MetadataState, gate: &nj_machine::landgate::Gate) -> bool {
    let season = &mut state.season;
    let landed = crate::stores::take_landing(gate, crate::stores::StoreId::Metadata, || {
        match season.out.as_ref()?.try_recv() {
            Err(TryRecvError::Empty) => None,
            answer => Some(answer.ok().flatten()),
        }
    });
    if landed.is_some() { season.out = None; }
    let Some(listed) = landed.flatten() else { return false };
    season.fresh = true;
    // The row can be open. An answer that takes the episode from one of its cards is not taken: the list goes on
    // as it is while the player stays in this season.
    let moves = season.episodes().iter().enumerate().any(|(i, card)| listed.episodes.get(i).is_none_or(|now| now.rk != card.rk));
    if !moves { season.listed = Some(listed); }
    !moves
}

/// What to read now, and where to answer: the server, the episode, its season's key where that is known.
fn due(state: &mut MetadataState, need: SeasonNeed) -> Option<(ServerId, String, String, Sender<Option<Listed>>)> {
    let season = &mut state.season;
    season.asked = season.asked.min(need);
    let from = if season.listed.is_some() { SeasonNeed::Row } else { SeasonNeed::Button };
    // the start of the episode comes first: its own item is in with its plan
    let waits = season.fresh || season.out.is_some() || state.playing.is_none();
    if waits || need < from || need <= season.asked
        || !matches!(state.now.as_ref().map(|now| &now.what), Some(What::Episode { .. })) {
        return None;
    }
    let item = state.asked.as_ref()?;
    season.asked = need;
    let (reply, out) = mpsc::channel();
    season.out = Some(out);
    let key = season.listed.as_ref().map(|listed| listed.season.clone()).unwrap_or_default();
    Some((item.sid, item.rk.clone(), key, reply))
}

/// WORKER. `None` for a read that failed.
fn read(sid: ServerId, rk: &str, season: String) -> Option<Listed> {
    let season = if season.is_empty() { crate::catalog::client_for(sid)?.metadata(rk)?.parent_rating_key } else { season };
    // an episode without a season is alone
    let episodes = if season.is_empty() { Vec::new() } else { fetch_episodes(sid, &season)? };
    Some(Listed::new(sid, season, episodes))
}

/// `store`, whose player was asked for `playing` of the season `episodes` on the page of its show, "show".
#[cfg(test)]
pub(crate) fn season_for_test(store: &mut crate::stores::metadata::MetadataStore, episodes: &[&str], playing: &str) {
    let episodes = episodes.iter().zip(1..).map(|(rk, index)| Episode {
        rk: (*rk).into(), index, season: 1, title: format!("Episode {index}"), part: format!("/p/{rk}"), dur_ms: 100_000, ..Default::default()
    }).collect();
    let show = super::Detail { sid: ServerId::from_raw(0), rk: "show".into(), kind: "show".into(), is_show: true,
        title: "Show".into(), listed: "season".into(), episodes, ..Default::default() };
    let item = super::PlayItem::episode(&show, show.episodes.iter().find(|ep| ep.rk == playing).unwrap());
    super::set_current_for_test(store.state_mut(), Some(show));
    store.run(crate::stores::metadata::MetadataCmd::AskFor(item.into()));
}

#[cfg(test)]
mod tests {
    use super::super::{set_current_for_test, Detail, Extra, PlayItem, PlayingItem};
    use super::*;
    use crate::stores::metadata::{MetadataCmd, MetadataStore};
    use nj_machine::landgate::fixture_gate;

    const SID: ServerId = ServerId::from_raw(0);

    fn episode(rk: &str) -> Episode {
        Episode { rk: rk.into(), part: "/p".into(), ..Default::default() }
    }

    fn season(rks: &[&str]) -> Listed {
        Listed::new(SID, "season".into(), rks.iter().map(|rk| episode(rk)))
    }

    fn listed(store: &MetadataStore) -> Vec<&str> {
        store.view().playing_season().iter().map(|ep| ep.rk.as_str()).collect()
    }

    /// The player is asked for an episode that no page describes, and its plan lands.
    fn start(store: &mut MetadataStore, rk: &str) {
        let show = Detail { sid: SID, rk: "show".into(), ..Default::default() };
        let item = std::sync::Arc::new(PlayItem::episode(&show, &episode(rk)));
        super::super::now_playing::ask_for(store.state_mut(), &item);
        store.run(MetadataCmd::InstallPlaying(Some(PlayingItem::with_subs(Vec::new()))));
    }

    /// What is asked for at `need`: the episode, and its season's key.
    fn asked(store: &mut MetadataStore, need: SeasonNeed) -> Option<((String, String), Sender<Option<Listed>>)> {
        take_in(store.state_mut(), fixture_gate());
        due(store.state_mut(), need).map(|(_, rk, season, reply)| ((rk, season), reply))
    }

    /// The page an episode is started from lists its season already. Episodes without a file are not in the
    /// row, and what is no episode has none, although it was started from the page of a show.
    #[test]
    fn the_page_of_the_show_gives_the_season_without_a_read() {
        let _g = nj_base::testlock::serial();
        let mut store = MetadataStore::default();
        season_for_test(&mut store, &["1", "2"], "2");
        assert_eq!(listed(&store), ["1", "2"]);

        let extra = Extra { rk: "9".into(), part: "/p".into(), ..Default::default() };
        let show = Detail { sid: SID, rk: "show".into(), is_show: true, extras: vec![extra.clone()],
            episodes: vec![episode("5"), Episode { missing: true, ..episode("6") }, episode("7")], ..Default::default() };
        set_current_for_test(store.state_mut(), Some(show.clone()));
        store.run(MetadataCmd::AskFor(PlayItem::episode(&show, &show.episodes[0]).into()));
        assert_eq!(listed(&store), ["5", "7"], "an episode the server has no file for");
        store.run(MetadataCmd::AskFor(PlayItem::extra(&show, &extra).into()));
        assert!(listed(&store).is_empty(), "an extra");
        start(&mut store, "5");
        assert_eq!(listed(&store), ["5", "7"]);
        store.run(MetadataCmd::AskFor(PlayItem::for_test(SID, "film", "/p").into()));
        store.run(MetadataCmd::InstallPlaying(Some(PlayingItem::with_subs(Vec::new()))));
        assert!(listed(&store).is_empty() && asked(&mut store, SeasonNeed::Row).is_none(), "a film");
    }

    /// Without the page the season is read, once the episode's own start is through. A read that failed is no
    /// season without episodes: it is asked for again when more of it is needed, and when it is needed again.
    #[test]
    fn a_season_is_read_once_and_a_failed_read_is_tried_again() {
        let _g = nj_base::testlock::serial();
        let mut store = MetadataStore::default();
        start(&mut store, "1");
        assert!(asked(&mut store, SeasonNeed::Nothing).is_none(), "nothing of it is shown");
        let playing = store.state_mut().playing.take();
        assert!(asked(&mut store, SeasonNeed::Button).is_none(), "the start comes first");
        store.state_mut().playing = playing;

        let of_the_episode = ("1".to_string(), String::new());
        for need in [SeasonNeed::Button, SeasonNeed::Row, SeasonNeed::Button] {
            let (what, reply) = asked(&mut store, need).unwrap_or_else(|| panic!("{need:?}: read"));
            assert_eq!(what, of_the_episode, "its season is not known yet");
            assert!(asked(&mut store, need).is_none(), "one read at a time");
            if need == SeasonNeed::Row { drop(reply) } else { reply.send(None).unwrap() }
            assert!(asked(&mut store, need).is_none(), "{need:?}: a failed read is not repeated at once");
            assert!(listed(&store).is_empty());
            if need == SeasonNeed::Row { assert!(asked(&mut store, SeasonNeed::Nothing).is_none()); }
        }
        let (_, reply) = asked(&mut store, SeasonNeed::Row).unwrap();
        reply.send(Some(season(&["1", "2"]))).unwrap();
        assert!(asked(&mut store, SeasonNeed::Row).is_none());
        assert_eq!(listed(&store), ["1", "2"]);
        assert!(asked(&mut store, SeasonNeed::Nothing).is_none());
        assert!(asked(&mut store, SeasonNeed::Row).is_none(), "nothing in it has changed since");
    }

    /// The next episode of the season finds the list there, with its button and its row, and the one before as
    /// it was left. The server's word on it is read when the viewer goes to the row, and the cards stay until
    /// then. An episode that is started from elsewhere takes no list over.
    #[test]
    fn the_next_episode_keeps_the_season_and_reads_its_marks_for_the_row() {
        let _g = nj_base::testlock::serial();
        let mut store = MetadataStore::default();
        start(&mut store, "1");
        let (_, reply) = asked(&mut store, SeasonNeed::Button).unwrap();
        reply.send(Some(season(&["1", "2"]))).unwrap();
        assert!(asked(&mut store, SeasonNeed::Button).is_none());

        let of_first = |store: &MetadataStore| store.view().playing_season().first().map(|ep| (ep.resume_ms, ep.watched));
        for (at, first) in [(Some((20_000, false)), (20_000, false)), (None, (20_000, false)), (Some((90_000, true)), (0, true)),
            (Some((30_000, false)), (30_000, true))] {
            store.run(MetadataCmd::LeaveEpisode(at));
            assert_eq!(of_first(&store), Some(first), "left at {at:?}");
        }
        start(&mut store, "2");
        assert_eq!((listed(&store), of_first(&store)), (vec!["1", "2"], Some((30_000, true))));
        assert!(asked(&mut store, SeasonNeed::Button).is_none(), "the button is right without a read");
        let (what, reply) = asked(&mut store, SeasonNeed::Row).unwrap();
        assert_eq!(what, ("2".to_string(), "season".to_string()));
        reply.send(None).unwrap();
        assert!(asked(&mut store, SeasonNeed::Row).is_none());
        assert_eq!(listed(&store), ["1", "2"], "a failed read takes nothing away");
        assert!(asked(&mut store, SeasonNeed::Button).is_none());
        let (_, reply) = asked(&mut store, SeasonNeed::Row).expect("the viewer came back to it");
        let watched = Listed::new(SID, "season".into(), [Episode { watched: true, ..episode("1") }, episode("2")]);
        reply.send(Some(watched)).unwrap();
        assert!(asked(&mut store, SeasonNeed::Row).is_none());
        assert_eq!(of_first(&store), Some((0, true)));

        start(&mut store, "1");
        assert!(listed(&store).is_empty(), "started from elsewhere");
        assert!(asked(&mut store, SeasonNeed::Button).is_some());
    }

    /// A refresh leaves every card on its episode, because the row can be open with the focus on one: it is taken
    /// with an episode more at the end, and not with one more before the others or one that is gone.
    #[test]
    fn a_refresh_puts_no_other_episode_on_a_card() {
        let _g = nj_base::testlock::serial();
        for (now, then) in [(vec!["1", "2", "3"], vec!["1", "2", "3"]), (vec!["0", "1", "2"], vec!["1", "2"]), (vec!["2"], vec!["1", "2"]),
            (vec!["1"], vec!["1", "2"]), (vec![], vec!["1", "2"])] {
            let mut store = MetadataStore::default();
            season_for_test(&mut store, &["1", "2"], "1");
            store.run(MetadataCmd::InstallPlaying(Some(PlayingItem::with_subs(Vec::new()))));
            let (_, reply) = asked(&mut store, SeasonNeed::Row).unwrap();
            reply.send(Some(season(&now))).unwrap();
            assert!(asked(&mut store, SeasonNeed::Row).is_none(), "asked once");
            assert_eq!(listed(&store), then, "the server lists {now:?}");
        }
    }

    /// An answer for a season that no longer plays goes nowhere, and does not stand in for the one that does.
    #[test]
    fn a_late_answer_for_the_season_before_goes_nowhere() {
        let _g = nj_base::testlock::serial();
        let mut store = MetadataStore::default();
        start(&mut store, "1");
        let (_, late) = asked(&mut store, SeasonNeed::Button).unwrap();
        start(&mut store, "11");
        let (what, reply) = asked(&mut store, SeasonNeed::Button).expect("the season that plays now");
        assert_eq!(what.0, "11");
        assert!(late.send(Some(season(&["1", "2"]))).is_err());
        reply.send(Some(season(&["11", "12"]))).unwrap();
        assert!(asked(&mut store, SeasonNeed::Button).is_none());
        assert_eq!(listed(&store), ["11", "12"]);
    }
}
