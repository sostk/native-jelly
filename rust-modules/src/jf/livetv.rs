//! The Live TV guide: every channel in the server's order, each with its programmes from the one on
//! now to [`HORIZON_S`] ahead. Programme times are kept RELATIVE to the moment the answer was read
//! ([`Programme::start_ms`]), so a reader ages them by how long ago it received the guide; the
//! guide also carries that moment ([`Guide::read_unix_ms`]) for a reader that labels a time axis.
use super::api::Q;
use super::models::BaseItemDto;
use super::signed_in::{RequestError, SignedIn};
use super::convert::iso_to_unix;
use crate::catalog::ServerId;
use crate::http::Method;
use serde::Deserialize;

/// How far ahead the guide reads: the programmes starting within it.
pub(crate) const HORIZON_S: i64 = 12 * 3600;
/// At most this many programmes a channel within [`HORIZON_S`] (one every quarter hour), so a
/// server with hundreds of channels answers a bounded page; sorted by start, a cut shortens the far
/// end of the guide for every channel alike.
const PER_CHANNEL: i64 = 48;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Programme {
    /// A library item to play on demand. Tuner programmes always play their channel.
    pub movie_id: Option<String>,
    pub name: String,
    pub overview: String,
    /// When it starts and ends, in milliseconds from the moment the guide was read; a programme
    /// on air now starts at or before 0.
    pub start_ms: i64,
    pub end_ms: i64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Channel {
    /// The channel item itself, as the server sent it: the catalog row a tile draws and a play
    /// starts from is built from it (`catalog_fetch::jf_row::row`).
    pub item: BaseItemDto,
    /// As the tuner numbers it (`"7"`, `"7.1"`), else as [`super::convert::lineup_numbers`] does.
    pub number: String,
    /// Marked a favourite by the signed-in user ([`super::favourites::set`]).
    pub favourite: bool,
    /// In start order and never overlapping, from the one on air when the guide was read (if
    /// any); none has ended by then.
    pub programmes: Vec<Programme>,
}

impl Channel {
    pub(crate) fn is_movie_channel(&self) -> bool {
        self.item.kind == "MovieGuide"
    }

    /// The programme on air `at_ms` after the guide was read.
    pub(crate) fn on_at(&self, at_ms: i64) -> Option<&Programme> {
        self.programmes.iter().find(|p| p.start_ms <= at_ms && at_ms < p.end_ms)
    }

    /// The first programme to start after `at_ms`.
    pub(crate) fn after(&self, at_ms: i64) -> Option<&Programme> {
        self.programmes.iter().find(|p| p.start_ms > at_ms)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Guide {
    pub channels: Vec<Channel>,
    /// The moment the guide was read, in Unix milliseconds: programme time 0.
    pub read_unix_ms: i64,
    /// The schedule request failed: the channels carry at most the programme on now.
    pub schedule_missing: bool,
}

impl Guide {
    /// Fill a missing schedule from the guide read before, at `read_unix_ms`: what it listed for each
    /// channel, has not ended yet and does not clash with what this one did read.
    pub(crate) fn keep_schedule<'a>(&mut self, before: impl Iterator<Item = &'a Channel>, read_unix_ms: i64) {
        let shift = read_unix_ms - self.read_unix_ms;
        let before: std::collections::HashMap<&str, &Channel> =
            before.filter(|c| !c.is_movie_channel()).map(|channel| (channel.item.id.as_str(), channel)).collect();
        for channel in &mut self.channels {
            // Only tuner listings failed. Plugin rows have their own schedule
            // and share an empty tuner ID, so they cannot be joined by it.
            if channel.is_movie_channel() { continue; }
            let Some(had) = before.get(channel.item.id.as_str()) else { continue };
            let fresh = std::mem::take(&mut channel.programmes);
            let kept: Vec<Programme> = had.programmes.iter().cloned()
                .map(|p| Programme { start_ms: p.start_ms + shift, end_ms: p.end_ms + shift, ..p })
                .filter(|p| fresh.iter().all(|f| p.end_ms <= f.start_ms || f.end_ms <= p.start_ms))
                .collect();
            channel.programmes = in_order(fresh.into_iter().chain(kept));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    /// The sign-in changed or was refused.
    Forbidden,
    Failed,
}

impl From<RequestError> for Error {
    fn from(error: RequestError) -> Self {
        match error {
            RequestError::Changed | RequestError::Refused => Self::Forbidden,
            RequestError::Unavailable => Self::Failed,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Page {
    #[serde(default)]
    items: Vec<BaseItemDto>,
}

pub(crate) enum GuideUpdate {
    Tuner(Guide),
    Complete(Result<Guide, Error>),
}

/// The two sources fail independently. A viewer with movie channels needs no tuner permission.
pub(crate) fn guide(sid: ServerId, publish_tuner: impl FnOnce(Guide)) -> Result<Guide, Error> {
    let session = SignedIn::capture(sid)?;
    let tuner = tuner_guide(&session);
    if !crate::catalog::client_for(sid).is_some_and(|c| c.has_movie_guide()) {
        return tuner;
    }
    // A slow or absent plugin must never hold an existing tuner guide
    // hostage. The same receipt delivers a merged answer later.
    if !session.is_current() { return Err(Error::Forbidden); }
    if let Ok(tv) = &tuner {
        if !tv.channels.is_empty() { publish_tuner(tv.clone()); }
    }
    let movies = session.send(Method::Get, "/MovieGuide/Schedule", None)
        .map_err(Error::from)
        .and_then(|body| movie_guide(&body));
    if !session.is_current() { return Err(Error::Forbidden); }
    match (tuner, movies) {
        (Ok(mut tv), Ok(mut guide)) => {
            if tv.channels.is_empty() { return Ok(guide); }
            // Rebase the tuner timestamps to the same clock the plugin used.
            let delta = tv.read_unix_ms - guide.read_unix_ms;
            for slot in tv.channels.iter_mut().flat_map(|c| &mut c.programmes) {
                slot.start_ms += delta;
                slot.end_ms += delta;
            }
            tv.read_unix_ms = guide.read_unix_ms;
            tv.channels.append(&mut guide.channels);
            Ok(tv)
        }
        (Ok(tv), Err(_)) if !tv.channels.is_empty() => Ok(tv),
        (_, result) => result,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Schedule {
    now_ms: i64,
    channels: Vec<MovieChannel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MovieChannel {
    number: u32,
    name: String,
    programs: Vec<Slot>,
    #[serde(default)]
    previous: Vec<Slot>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Slot {
    id: String,
    name: String,
    #[serde(default)]
    overview: String,
    start_ms: i64,
    end_ms: i64,
}

/// Only the selected channel, anchored to the last queued film. This also
/// works when the viewer has paused long enough to outlive the guide window.
pub(crate) fn channel_next(sid: ServerId, number: u32, name: &str, after: &str) -> Option<Vec<Programme>> {
    let session = SignedIn::capture(sid).ok()?;
    let path = format!("/MovieGuide/Next?number={number}&after={after}");
    let body = session.send(Method::Get, &path, None).ok()?;
    if !session.is_current() { return None; }
    let mut rows = movie_guide(&body).ok()?.channels;
    let row = rows.pop()?;
    if !rows.is_empty() || row.item.name != name || row.number != number.to_string()
        || row.programmes.len() > 8 || row.programmes[0].start_ms != 0
        || row.programmes.windows(2).any(|w| w[0].end_ms != w[1].start_ms) {
        return None;
    }
    Some(row.programmes)
}

fn movie_guide(body: &[u8]) -> Result<Guide, Error> {
    let Schedule { now_ms, channels } = crate::http::compression::parse(body).map_err(|_| Error::Failed)?;
    if !(0..=253_402_300_799_999).contains(&now_ms) { return Err(Error::Failed); }
    let mut guide = Guide { channels: Vec::new(), read_unix_ms: now_ms, schedule_missing: false };
    for source in channels.into_iter().take(48) {
        let mut programmes = Vec::new();
        let mut previous_end = None;
        for slot in source.programs.into_iter().take(PER_CHANNEL as usize) {
            let start = slot.start_ms.saturating_sub(now_ms);
            let end = slot.end_ms.saturating_sub(now_ms);
            if slot.id.len() != 32 || !slot.id.bytes().all(|b| b.is_ascii_hexdigit())
                || start < -604_800_000 || end > 604_800_000 || end <= 0
                || end.saturating_sub(start) < 60_000 || previous_end.is_some_and(|at| at > start) {
                continue;
            }
            programmes.push(Programme { movie_id: Some(slot.id), name: slot.name,
                overview: slot.overview, start_ms: start, end_ms: end });
            previous_end = Some(end);
        }
        if programmes.is_empty() { continue; }
        // History is separate on the wire so it never displaces a queued film
        // or changes the current slot for earlier clients.
        let mut boundary = programmes[0].start_ms;
        let mut history = Vec::new();
        for slot in source.previous.into_iter().rev().take(30) {
            let start = slot.start_ms.saturating_sub(now_ms);
            let end = slot.end_ms.saturating_sub(now_ms);
            if end != boundary || end > 0 || end <= -1_800_000 || start < -604_800_000
                || end.saturating_sub(start) < 60_000 { break; }
            history.push(Programme { movie_id: None, name: slot.name, overview: String::new(),
                start_ms: start, end_ms: end });
            boundary = start;
        }
        history.reverse();
        history.append(&mut programmes);
        let programmes = history;
        guide.channels.push(Channel {
            item: BaseItemDto { kind: "MovieGuide".into(), name: source.name, ..Default::default() },
            number: source.number.to_string(), favourite: false, programmes,
        });
    }
    Ok(guide)
}

fn tuner_guide(session: &SignedIn) -> Result<Guide, Error> {
    let read = |path: String| -> Result<Vec<BaseItemDto>, Error> {
        let body = session.send(Method::Get, &path, None)?;
        Ok(crate::http::compression::parse::<Page>(&body).map_err(|_| Error::Failed)?.items)
    };
    let channels = read(Q::new("/LiveTv/Channels").s("userId", &session.user).b("AddCurrentProgram", true)
        .s("Fields", "Overview").b("EnableUserData", true).i("ImageTypeLimit", 1)
        .s("EnableImageTypes", "Primary").build())?;
    let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    // The schedule is a nicety: a guide that will not say leaves the programmes out, not the
    // channels, and each keeps the one on now that the channel list carried. A page that already
    // had a schedule keeps that ([`Guide::keep_schedule`]).
    let upcoming = if channels.is_empty() { Ok(Vec::new()) } else {
        read(Q::new("/LiveTv/Programs").s("UserId", &session.user)
            .s("MinEndDate", &iso(now_s)).s("MaxStartDate", &iso(now_s + HORIZON_S))
            .s("SortBy", "StartDate").s("Fields", "Overview").b("EnableImages", false)
            .b("EnableUserData", false).i("Limit", PER_CHANNEL * channels.len() as i64).build())
    };
    let schedule_missing = upcoming.is_err();
    Ok(Guide { channels: assemble(channels, &upcoming.unwrap_or_default(), now_s), read_unix_ms: now_s * 1000, schedule_missing })
}

/// One channel's programmes in start order: none that has ended by the read, and none overlapping
/// one that starts before it (a guide that lists two at once keeps the earlier).
fn in_order(programmes: impl Iterator<Item = Programme>) -> Vec<Programme> {
    let mut all: Vec<Programme> = programmes.filter(|p| p.end_ms > 0).collect();
    all.sort_by_key(|p| (p.start_ms, p.end_ms));
    let mut kept: Vec<Programme> = Vec::with_capacity(all.len());
    for p in all {
        if kept.last().is_none_or(|last| p.start_ms >= last.end_ms) { kept.push(p); }
    }
    kept
}

/// The channels, each with its programmes of `upcoming` and its `CurrentProgram` ([`in_order`]).
fn assemble(channels: Vec<BaseItemDto>, upcoming: &[BaseItemDto], now_s: i64) -> Vec<Channel> {
    let programme = |p: &BaseItemDto| -> Option<Programme> {
        let start = iso_to_unix(p.start_date.as_deref()?);
        let end = iso_to_unix(p.end_date.as_deref()?);
        (start > 0 && end > start).then(|| Programme {
            movie_id: None,
            name: p.name.clone(),
            overview: p.overview.clone().unwrap_or_default(),
            start_ms: (start - now_s) * 1000,
            end_ms: (end - now_s) * 1000,
        })
    };
    let numbers = super::convert::lineup_numbers(&channels);
    channels.into_iter().zip(numbers).map(|(mut item, number)| {
        let programmes = in_order(item.current_program.take().and_then(|p| programme(&p)).into_iter()
            .chain(upcoming.iter().filter(|p| p.channel_id.as_deref() == Some(item.id.as_str()))
                .filter_map(programme)));
        let favourite = item.user_data.as_ref().is_some_and(|data| data.is_favorite);
        Channel { number, favourite, item, programmes }
    }).collect()
}

/// Unix seconds as the UTC timestamp the server's date filters read.
fn iso(unix_s: i64) -> String {
    let days = unix_s.div_euclid(86_400);
    let secs = unix_s.rem_euclid(86_400);
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, secs % 3600 / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn programme(channel: &str, name: &str, start: &str, end: &str) -> BaseItemDto {
        BaseItemDto { name: name.into(), channel_id: Some(channel.into()),
            start_date: Some(start.into()), end_date: Some(end.into()), ..Default::default() }
    }

    #[test]
    fn movie_history_fills_the_left_edge_without_becoming_playable() {
        let guide = movie_guide(br#"{"NowMs":900000,"Channels":[{"Number":901,"Name":"Drama",
            "Previous":[{"Id":"","Name":"Past","StartMs":0,"EndMs":840000}],
            "Programs":[{"Id":"00000000000000000000000000000001","Name":"Current","StartMs":840000,"EndMs":2000000}]}]}"#).unwrap();
        let row = &guide.channels[0];
        assert_eq!(row.programmes[0].name, "Past");
        assert!(row.programmes[0].movie_id.is_none());
        assert_eq!(row.on_at(0).unwrap().name, "Current");
    }

    #[test]
    fn movie_guide_preserves_both_live_and_wall_clock_offsets() {
        let guide = movie_guide(br#"{"NowMs":900500,"Channels":[{"Number":901,"Name":"Drama",
            "Programs":[{"Id":"00000000000000000000000000000001","Name":"Current","StartMs":840000,"EndMs":960000},
                        {"Id":"00000000000000000000000000000002","Name":"Next","StartMs":960000,"EndMs":1080000}]}]}"#).unwrap();
        let row = &guide.channels[0];
        assert_eq!(row.on_at(0).unwrap().start_ms, -60_500);
        let next = row.after(0).unwrap();
        assert_eq!(next.start_ms, 59_500);
        assert_eq!(guide.read_unix_ms + next.start_ms, 960_000);
    }

    #[test]
    fn a_timestamp_reads_back_as_the_same_instant() {
        for s in ["2026-12-07T04:30:00Z", "2024-02-29T23:59:59Z", "1999-12-31T00:00:00Z"] {
            assert_eq!(iso(iso_to_unix(s)), s);
        }
    }

    #[test]
    fn each_channel_carries_its_programmes_in_order_from_the_one_on_now() {
        let now = iso_to_unix("2026-12-07T04:40:00Z");
        let mut one = BaseItemDto { id: "c1".into(), name: "One".into(), number: Some("1".into()), ..Default::default() };
        one.current_program = Some(Box::new(programme("c1", "Test Card Hour", "2026-12-07T04:00:00Z", "2026-12-07T05:00:00Z")));
        let two = BaseItemDto { id: "c2".into(), name: "Two".into(), ..Default::default() };
        let upcoming = [
            programme("c2", "Later on two", "2026-12-07T06:00:00Z", "2026-12-07T07:00:00Z"),
            programme("c1", "The Tone Show", "2026-12-07T05:00:00Z", "2026-12-07T05:30:00Z"),
            programme("c1", "Bars After Dark", "2026-12-07T05:30:00Z", "2026-12-07T06:00:00Z"),
            programme("c2", "Sooner on two", "2026-12-07T05:00:00Z", "2026-12-07T06:00:00Z"),
        ];
        let guide = assemble(vec![one, two], &upcoming, now);
        let names = |c: &Channel| c.programmes.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        assert_eq!(guide.iter().map(|c| c.item.name.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
        assert_eq!(guide[0].number, "1");
        assert_eq!(names(&guide[0]), ["Test Card Hour", "The Tone Show", "Bars After Dark"]);
        assert_eq!(guide[0].on_at(0), Some(&Programme { movie_id: None, name: "Test Card Hour".into(), overview: String::new(),
            start_ms: -40 * 60_000, end_ms: 20 * 60_000 }));
        assert_eq!(guide[0].after(0).map(|p| (p.name.as_str(), p.start_ms)), Some(("The Tone Show", 20 * 60_000)));
        // Nothing on air: the next is the soonest to start.
        assert_eq!(guide[1].on_at(0), None);
        assert_eq!(names(&guide[1]), ["Sooner on two", "Later on two"]);
    }

    /// The schedule repeats the programme on now, and a guide may list two at once: each shows once.
    #[test]
    fn a_programme_listed_twice_or_overlapping_shows_once() {
        let now = iso_to_unix("2026-12-07T04:40:00Z");
        let mut one = BaseItemDto { id: "c1".into(), ..Default::default() };
        one.current_program = Some(Box::new(programme("c1", "On now", "2026-12-07T04:00:00Z", "2026-12-07T05:00:00Z")));
        let upcoming = [
            programme("c1", "On now", "2026-12-07T04:00:00Z", "2026-12-07T05:00:00Z"),
            programme("c1", "Clash", "2026-12-07T04:30:00Z", "2026-12-07T05:30:00Z"),
            programme("c1", "After", "2026-12-07T05:00:00Z", "2026-12-07T06:00:00Z"),
        ];
        let guide = assemble(vec![one], &upcoming, now);
        assert_eq!(guide[0].programmes.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["On now", "After"]);
    }

    #[test]
    fn a_programme_that_has_already_ended_is_not_on_now() {
        let now = iso_to_unix("2026-12-07T05:10:00Z");
        let mut one = BaseItemDto { id: "c1".into(), ..Default::default() };
        one.current_program = Some(Box::new(programme("c1", "Over", "2026-12-07T04:00:00Z", "2026-12-07T05:00:00Z")));
        assert!(assemble(vec![one], &[], now)[0].programmes.is_empty());
    }

    /// A refresh whose schedule failed keeps what the guide read before listed, on the new clock: what
    /// has ended is gone, the programme on now is the fresh one, and a new channel has no more than that.
    #[test]
    fn a_missing_schedule_is_filled_from_the_guide_read_before() {
        let then = iso_to_unix("2026-12-07T04:40:00Z");
        let now = then + 30 * 60;
        let channel = |id: &str| BaseItemDto { id: id.into(), ..Default::default() };
        let listed = [
            programme("c1", "Over", "2026-12-07T04:00:00Z", "2026-12-07T05:00:00Z"),
            programme("c1", "Moved aside", "2026-12-07T05:00:00Z", "2026-12-07T05:30:00Z"),
            programme("c1", "Next", "2026-12-07T05:30:00Z", "2026-12-07T06:00:00Z"),
        ];
        let before = assemble(vec![channel("c1"), channel("gone")], &listed, then);
        let mut on = channel("c1");
        on.current_program = Some(Box::new(programme("c1", "On now", "2026-12-07T05:05:00Z", "2026-12-07T05:30:00Z")));
        let mut guide = Guide { channels: assemble(vec![on, channel("new")], &[], now), read_unix_ms: now * 1000, schedule_missing: true };
        guide.keep_schedule(before.iter(), then * 1000);
        let shown: Vec<_> = guide.channels[0].programmes.iter().map(|p| (p.name.as_str(), p.start_ms / 60_000)).collect();
        assert_eq!(shown, [("On now", -5), ("Next", 20)]);
        assert!(guide.channels[1].programmes.is_empty());
    }
}
