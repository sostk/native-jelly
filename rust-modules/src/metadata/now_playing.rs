//! What plays, for the transport and the Info card: one description for each playback, whichever way it
//! was started. Nothing can be asked for without one ([`PlayItem`]). The store writes it when the player is
//! asked for an item ([`ask_for`]), and when that item lands ([`sync_now_playing`]).
use super::on_air::{Follow, Programme};
use super::{playing_season, retire_playing_item, Detail, Episode, Extra, MetadataState};
use crate::catalog::{QueueRow, ServerId};
use crate::catalog_fetch::{PmsMovie, KIND_CHANNEL};
use std::sync::Arc;

/// What kind of thing plays, with what only that kind has. A reader asks for the kind it means, so an extra
/// can no longer pass for an episode with a made-up season.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum What {
    /// A film, or another video that stands by itself.
    #[default]
    Film,
    /// [`NowPlaying::title`] is its show.
    Episode { name: String, season: i64, index: i64 },
    /// A trailer or another extra. [`NowPlaying::title`] is the film or show it belongs to.
    Extra { name: String, trailer: bool, of_show: bool },
    /// A Live TV channel. [`NowPlaying::title`] is its name.
    Channel {
        /// The programme on air, where the server has a guide. A list names it; the rest of it comes with the
        /// first read of the channel ([`super::on_air`]).
        on_air: Option<Programme>,
    },
}

/// The item that is *playing*, for the in-player Info card and the transport. Unlike `current()` (which stays
/// on the detail page's show/movie), this always describes the playing **leaf**. Written in two places only:
/// when the player is asked for a leaf ([`ask_for`]), and when that leaf lands ([`sync_now_playing`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct NowPlaying {
    pub(crate) what: What,
    /// The big title: the film's, or the show's of an episode.
    pub(crate) title: String,
    pub(crate) summary: String,
    pub(crate) year: i64,
    /// As the library states it. How long it really plays is `player::Length`.
    pub(crate) dur_ms: i64,
    pub(crate) rating: String,
    /// 16:9: the still of an episode, the landscape art of a film.
    pub(crate) thumb: String,
    /// The title page that "Go to Show"/"Go to Movie" opens, where there is one.
    pub(crate) page: Option<String>,
}

/// One item the player can be asked for: whose it is, its file, and what it is. Every way into playback
/// hands one over, so what plays is described from the first frame, and is known to be a channel or not,
/// without a look at a page or at the server's answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PlayItem {
    /// The server the item came from, which every key here belongs to.
    pub(crate) sid: ServerId,
    pub(crate) rk: String,
    pub(crate) part: String,
    pub(crate) vcodec: String,
    pub(crate) acodec: String,
    pub(crate) now: NowPlaying,
}

impl PlayItem {
    pub(crate) fn new(sid: ServerId, rk: &str, part: &str, codecs: (&str, &str), now: NowPlaying) -> Self {
        let part = match now.what {
            What::Film | What::Episode { .. } if part.is_empty() => implied_part(rk).unwrap_or_default(),
            _ => part.to_owned(),
        };
        Self { sid, rk: rk.to_owned(), part, vcodec: codecs.0.to_owned(), acodec: codecs.1.to_owned(), now }
    }

    /// A card on a shelf: a film, an episode or a channel.
    pub(crate) fn card(m: &PmsMovie) -> Self {
        let now = match m.kind {
            3 => NowPlaying {
                what: What::Episode { name: m.title.clone(), season: m.season_index.into(), index: m.ep_index.into() },
                title: m.show_title.clone(),
                thumb: m.still.clone(),
                page: page(&m.show_rk),
                ..NowPlaying::of_card(m)
            },
            KIND_CHANNEL => NowPlaying::channel(&m.title, &m.summary, &m.thumb),
            _ => NowPlaying::of_card(m),
        };
        let item = Self::new(m.sid, &m.rk, &m.part, (&m.vcodec, &m.acodec), now);
        // a show, a season and a collection are opened, and have no file that could be missing
        if matches!(m.kind, 0 | 3 | KIND_CHANNEL) { item } else { Self { part: m.part.clone(), ..item } }
    }

    /// The item whose own page `d` is.
    pub(crate) fn page(d: &Detail) -> Self {
        Self::new(d.sid, &d.rk, &d.part, (&d.vcodec, &d.acodec), as_playing(d).unwrap_or_else(|| film(d)))
    }

    /// An episode, from the page of its show.
    pub(crate) fn episode(d: &Detail, ep: &Episode) -> Self {
        Self::new(d.sid, &ep.rk, &ep.part, (&ep.vcodec, &ep.acodec), NowPlaying::episode_of(d, ep))
    }

    /// An extra, from the page of its title.
    pub(crate) fn extra(d: &Detail, extra: &Extra) -> Self {
        Self::new(d.sid, &extra.rk, &extra.part, (&extra.vcodec, &extra.acodec), extra_of(d, extra))
    }

    /// A channel, from the queue of the one that plays.
    pub(crate) fn queued_channel(row: &QueueRow) -> Self {
        Self::new(row.sid, &row.rk, &row.part, (&row.vcodec, &row.acodec),
            NowPlaying::channel(&row.title, &row.summary, &row.thumb))
    }

    pub(crate) fn is_live(&self) -> bool {
        matches!(self.now.what, What::Channel { .. })
    }
}

/// **The part of a film or episode that was listed without one**: the item's own id as its media
/// source, the shape of every Jellyfin direct-play path ([`crate::jf::convert::part_key`]).
///
/// A server that resolves its streams at play time (AIOStreams) lists items without a media
/// source wherever it does not offer a version list — its Continue Watching episodes among them. The
/// negotiation picks the real source from the item itself; AIOStreams' placeholder sources carry
/// exactly this id. Only for a key that resolves to an item this process listed.
fn implied_part(rk: &str) -> Option<String> {
    let guid = crate::jf::ids::guid_of_key(rk)?;
    let own = crate::jf::models::MediaSourceInfo { id: guid.clone(), ..Default::default() };
    Some(crate::jf::convert::part_key(&guid, &own))
}

#[cfg(test)]
pub(super) fn set_now_playing(state: &mut MetadataState, np: Option<NowPlaying>) {
    state.now = np;
}
/// The player was asked for `item`. Every play request comes through here
/// ([`crate::route::request_play`]), so whatever was playing before is described no longer, whichever
/// way the new one was started. An open title that has the item describes it best; without one its request
/// does. A retry is the same request once more, so what has been learnt since the first stays.
///
/// Answers whether there is more to say than that once the item has been read ([`sync_now_playing`]). A
/// film without a page of its own, a clip before the feature, has nothing more.
pub(super) fn ask_for(state: &mut MetadataState, item: &Arc<PlayItem>) -> bool {
    let (sid, rk) = (item.sid, item.rk.as_str());
    let retried = state.asked.as_ref().is_some_and(|asked| Arc::ptr_eq(asked, item));
    let known = state.now.take().filter(|_| retried);
    let open = describe(state, sid, rk);
    let unread = open.is_none() && match item.now.what {
        What::Film => item.now.page.is_some(),
        What::Episode { .. } => true,
        What::Extra { .. } | What::Channel { .. } => false,
    };
    state.now = Some(open.or(known).unwrap_or_else(|| item.now.clone()));
    state.asked = Some(item.clone());
    state.follow = Follow::from_now_on(state.now.as_ref().expect("just described"));
    if !retried { playing_season::ask_for(state, sid, rk); }
    // one at a time: what the player read for the item before this one is over
    state.pages.retain(|page| page.playing.is_none()
        || same_leaf((page.sid, &page.rk), (sid, rk))
        || page.detail.as_ref().is_some_and(|d| d.describes(sid, rk)));
    retire_playing_item(state);
    unread
}

/// Describe the leaf `(sid, rk)` from the titles that are open: its own page, the show it is an episode
/// of, or the title it is an extra of.
fn describe(state: &MetadataState, sid: ServerId, rk: &str) -> Option<NowPlaying> {
    let open = state.pages.iter().rev().filter_map(|page| page.detail.as_ref());
    open.filter(|d| d.describes(sid, rk)).find_map(|d| {
        if d.rk == rk {
            return as_playing(d);
        }
        let episode = d.listed_episodes().find(|ep| ep.rk == rk).map(|ep| NowPlaying::episode_of(d, ep));
        episode.or_else(|| d.extras.iter().find(|extra| extra.rk == rk).map(|extra| extra_of(d, extra)))
    })
}

/// [`same_item`](crate::catalog::same_item) for what the player was asked for: a row that was read
/// before a server was registered names none, and its request goes to the server in use.
fn same_leaf(a: (ServerId, &str), b: (ServerId, &str)) -> bool {
    a.1 == b.1 && (a.0 == b.0 || !a.0.is_set() || !b.0.is_set())
}

impl Detail {
    /// The episodes this title can start: the open season's, and its Next Up, which can be in another.
    fn listed_episodes(&self) -> impl Iterator<Item = &Episode> {
        self.episodes.iter().chain(&self.on_deck)
    }

    /// Is `(sid, rk)` this item, or an episode or an extra of it?
    pub(super) fn describes(&self, sid: ServerId, rk: &str) -> bool {
        std::iter::once(&self.rk)
            .chain(self.listed_episodes().map(|ep| &ep.rk))
            .chain(self.extras.iter().map(|extra| &extra.rk))
            .any(|own| same_leaf((self.sid, own), (sid, rk)))
    }
}

/// An item as what plays; `None` for a show, a season, and an extra, which its title describes.
fn as_playing(d: &Detail) -> Option<NowPlaying> {
    match d.kind.as_str() {
        "episode" => Some(NowPlaying {
            what: What::Episode { name: d.title.clone(), season: d.season, index: d.index },
            title: d.show_title.clone(),
            summary: d.summary.clone(),
            year: d.year,
            dur_ms: d.dur_ms,
            rating: d.rating.clone(),
            thumb: d.thumb.clone(),
            page: page(&d.show_rk),
        }),
        "movie" => Some(film(d)),
        _ => None, // show / season → not a playing leaf
    }
}

fn film(d: &Detail) -> NowPlaying {
    NowPlaying {
        what: What::Film,
        title: d.title.clone(),
        summary: d.summary.clone(),
        year: d.year,
        dur_ms: d.dur_ms,
        rating: d.rating.clone(),
        thumb: if !d.art.is_empty() {
            d.art.clone()
        } else {
            d.thumb.clone()
        },
        page: page(&d.rk),
    }
}

/// `(sid, rk)` has landed: describe it, if it is what the player was asked for and there is more to say
/// now.
pub(super) fn sync_now_playing(state: &mut MetadataState, sid: ServerId, rk: &str) {
    if state.asked.as_ref().is_some_and(|item| same_leaf((item.sid, &item.rk), (sid, rk))) {
        if let Some(now) = describe(state, sid, rk) {
            state.now = Some(now);
        }
    }
}

/// The key of a title page, or `None` where the item names none.
fn page(rk: &str) -> Option<String> {
    (!rk.is_empty()).then(|| rk.to_owned())
}

impl NowPlaying {
    /// What a card says of its item, as of a film.
    fn of_card(m: &PmsMovie) -> Self {
        Self {
            what: What::Film,
            title: m.title.clone(),
            summary: m.summary.clone(),
            year: m.year.into(),
            dur_ms: m.dur_ns / 1_000_000,
            rating: m.rating.clone(),
            thumb: if m.art.is_empty() { m.thumb.clone() } else { m.art.clone() },
            page: page(&m.rk),
        }
    }

    /// A channel, whose card and whose place in a queue both name the programme on air.
    fn channel(name: &str, on_air: &str, logo: &str) -> Self {
        let on_air = (!on_air.is_empty()).then(|| Programme { name: on_air.to_owned(), ..Default::default() });
        Self {
            what: What::Channel { on_air },
            title: name.to_owned(),
            thumb: logo.to_owned(),
            ..Default::default()
        }
    }

    /// An episode, from the page of its show.
    fn episode_of(d: &Detail, ep: &Episode) -> Self {
        Self {
            what: What::Episode { name: ep.title.clone(), season: ep.season, index: ep.index },
            title: d.title.clone(),
            summary: ep.summary.clone(),
            year: ep.aired.get(..4).and_then(|year| year.parse().ok()).unwrap_or(0),
            dur_ms: ep.dur_ms,
            rating: ep.rating.clone(),
            thumb: ep.thumb.clone(),
            page: page(&d.rk),
        }
    }
}

/// An extra of `d`: its title's identity (Go to Movie/Show, art, summary) with the extra's own duration
/// and name, which is the title's where the server sent none.
fn extra_of(d: &Detail, extra: &Extra) -> NowPlaying {
    let name = if extra.title.is_empty() { &d.title } else { &extra.title };
    NowPlaying {
        what: What::Extra { name: name.clone(), trailer: extra.is_trailer(), of_show: d.is_show },
        dur_ms: extra.dur_ms,
        ..film(d)
    }
}

#[cfg(test)]
impl PlayItem {
    /// An item of server `sid` by its key and its part, of which nothing else is known.
    pub(crate) fn for_test(sid: ServerId, rk: &str, part: &str) -> Self {
        Self { sid, rk: rk.into(), part: part.into(), ..Default::default() }
    }

    pub(crate) fn channel_for_test(sid: ServerId, rk: &str) -> Self {
        let now = NowPlaying::channel("Channel", "", "");
        Self { now, ..Self::for_test(sid, rk, &crate::jf::convert::live_part(&format!("{rk:0>32}"))) }
    }
}

#[cfg(test)]
mod tests {
    use super::super::set_current_for_test;
    use super::*;

    /// A title's page whose read was still out when something else was started, and the item that was
    /// started: only the second one's landing says what plays.
    #[test]
    fn a_landing_describes_the_playback_only_when_it_is_what_plays() {
        let _g = nj_base::testlock::serial();
        let sid = ServerId::UNSET;
        let film = |rk: &str| Detail { rk: rk.into(), kind: "movie".into(), title: rk.into(), ..Default::default() };
        let mut state = MetadataState::default();
        ask_for(&mut state, &PlayItem::for_test(sid, "asked", "/p").into());
        for (landed, described) in [("another", ""), ("asked", "asked")] {
            set_current_for_test(&mut state, Some(film(landed)));
            sync_now_playing(&mut state, sid, landed);
            assert_eq!(state.now.as_ref().map(|n| n.title.as_str()), Some(described));
        }
        // An extra that is read for itself has less to say than the page of its title.
        let extra = Extra { rk: "extra".into(), title: "Trailer".into(), dur_ms: 1, part: "/p".into(), ..Default::default() };
        let item = PlayItem::extra(&film("asked"), &extra).into();
        set_current_for_test(&mut state, Some(Detail { extras: vec![extra], ..film("asked") }));
        state.bring_forward(sid, "extra").detail = Some(Detail { kind: "clip".into(), ..film("extra") });
        ask_for(&mut state, &item);
        sync_now_playing(&mut state, sid, "extra");
        let now = state.now.as_ref().unwrap();
        assert_eq!((now.title.as_str(), &now.what),
            ("asked", &What::Extra { name: "Trailer".into(), trailer: false, of_show: false }));
        set_current_for_test(&mut state, None);
    }

    /// Try again and a change of quality send the request that plays once more: what has been read about its
    /// item since stays. A new request, for the same item too, starts from what it says itself.
    #[test]
    fn a_retry_keeps_what_is_known_of_what_plays() {
        let _g = nj_base::testlock::serial();
        let mut state = MetadataState::default();
        let card = |rk: &str| Arc::new(PlayItem::card(&PmsMovie { rk: rk.into(), title: rk.into(), part: "/p".into(), ..Default::default() }));
        let film = card("film");
        assert!(ask_for(&mut state, &film), "a card knows less than the item");
        state.now.as_mut().unwrap().summary = "Read since".into();
        ask_for(&mut state, &film);
        assert_eq!(state.now.as_ref().unwrap().summary, "Read since");
        for again in [card("film"), card("another")] {
            ask_for(&mut state, &again);
            assert_eq!(state.now.as_ref(), Some(&again.now));
        }
    }

    /// What each way into playback knows of its item by itself.
    #[test]
    fn an_item_is_described_by_whatever_starts_it() {
        let _g = nj_base::testlock::serial();
        let sid = ServerId::from_raw(0);
        let trailer = Extra { rk: "9".into(), title: "Official Trailer".into(), dur_ms: 120_000, subtype: "trailer".into(),
            part: "/p".into(), ..Default::default() };
        let movie = Detail { sid, rk: "movie".into(), kind: "movie".into(), title: "Movie".into(), summary: "Blurb".into(),
            year: 2024, dur_ms: 5_400_000, art: "/art".into(), part: "/m".into(), extras: vec![trailer.clone()], ..Default::default() };
        let film = NowPlaying { what: What::Film, title: "Movie".into(), summary: "Blurb".into(), year: 2024,
            dur_ms: 5_400_000, rating: String::new(), thumb: "/art".into(), page: Some("movie".into()) };
        let from_its_page = PlayItem::page(&movie);
        assert_eq!((from_its_page.part.as_str(), &from_its_page.now), ("/m", &film));
        let card = PmsMovie { sid, rk: "movie".into(), title: "Movie".into(), summary: "Blurb".into(), year: 2024,
            dur_ns: 5_400_000_000_000, art: "/art".into(), part: "/m".into(), ..Default::default() };
        assert_eq!(PlayItem::card(&card), from_its_page, "a card and a page say the same of a film");

        assert_eq!(PlayItem::extra(&movie, &trailer).now, NowPlaying {
            what: What::Extra { name: "Official Trailer".into(), trailer: true, of_show: false }, dur_ms: 120_000, ..film
        });
        let show = Detail { rk: "show".into(), kind: "show".into(), is_show: true, title: "Show".into(), ..Default::default() };
        assert_eq!(PlayItem::extra(&show, &Extra { title: String::new(), subtype: String::new(), dur_ms: 90_000, ..trailer }).now, NowPlaying {
            what: What::Extra { name: "Show".into(), trailer: false, of_show: true },
            title: "Show".into(), dur_ms: 90_000, page: Some("show".into()), ..Default::default()
        });

        let channel = |on_air: Option<&str>| NowPlaying { what: What::Channel { on_air: on_air.map(|name| Programme { name: name.into(), ..Default::default() }) },
            title: "Channel 1".into(), thumb: "/logo".into(), ..Default::default() };
        let row = |on_air: &str| QueueRow { sid, rk: "1".into(), title: "Channel 1".into(), summary: on_air.into(),
            thumb: "/logo".into(), part: "/live".into(), ..Default::default() };
        let tile = PmsMovie { sid, kind: KIND_CHANNEL, rk: "1".into(), title: "Channel 1".into(), summary: "News".into(),
            thumb: "/logo".into(), part: "/live".into(), ..Default::default() };
        assert_eq!(PlayItem::queued_channel(&row("News")), PlayItem::card(&tile), "tuned and pressed are the same");
        assert_eq!(PlayItem::queued_channel(&row("News")).now, channel(Some("News")));
        assert_eq!(PlayItem::queued_channel(&row("")).now, channel(None));
    }

    /// A Continue Watching episode AIOStreams listed without a media source still has a part to
    /// play from — the item's own id as its source — so pressing the card starts a negotiation
    /// instead of being refused before anything is asked. An item that names its own part keeps it,
    /// and an extra and an unknown key imply none.
    #[test]
    fn a_film_or_episode_listed_without_a_source_plays_from_its_own_id() {
        let guid = "a14102000000bc0e0e00010001000000";
        let rk = crate::jf::ids::rating_key(guid);
        let own = format!("/Videos/{guid}/stream.mkv?static=true&MediaSourceId={guid}");
        let card = |kind, rk: &str, part: &str| PlayItem::card(&PmsMovie { kind, rk: rk.into(), part: part.into(), ..Default::default() }).part;
        assert_eq!([card(3, &rk, ""), card(0, &rk, ""), card(0, &rk, "/p")], [own.clone(), own, "/p".to_owned()]);
        assert_eq!([1, 2, 4].map(|kind| card(kind, &rk, "")), [""; 3], "a show, a season or a collection is no file");
        assert_eq!(card(3, "999", ""), "", "a key this process never listed implies nothing");
        assert_eq!(PlayItem::extra(&Detail::default(), &Extra { rk, ..Default::default() }).part, "");
    }
}
