//! In-player Channels strip: the lineup of the Live TV channel that plays as a
//! [card strip](crate::appkit::card_strip) (logo, number and name, the programme on air), opened from
//! the HUD's Channels tab. It opens on the channel that plays; OK tunes, as a typed number does.
//!
//! The lineup is the playing session's own ([`crate::route::channel_lineup`]), the one the channel
//! keys and number entry use, so its order is theirs.
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use crate::appkit::card_strip::{CardStripState, StripCard};
use crate::metadata::{MetadataView, What};
use crate::ui::tile::{TileFacts, TileKind};
use crate::ui::widgets::{Art, PosterMark};

/// Each channel's key and the programme on air on it.
pub(crate) type OnAir = Vec<(String, String)>;

/// How many channels the strip lists.
pub(crate) fn count(ps: &crate::route::PlaybackSession) -> usize {
    crate::route::channel_lineup(ps).len()
}

/// The strip as it opens: on the channel that plays.
pub(crate) fn open(ps: &crate::route::PlaybackSession) -> CardStripState {
    let playing = crate::route::cur_rk(ps);
    CardStripState::at(crate::route::channel_lineup(ps).iter().position(|row| row.rk == playing).unwrap_or(0))
}

/// The channel OK on card `sel` tunes: `None` on the one that plays.
pub(crate) fn pick(ps: &crate::route::PlaybackSession, sel: i32) -> Option<String> {
    crate::route::channel_lineup(ps).get(sel.max(0) as usize).map(|row| row.rk.clone())
        .filter(|rk| *rk != crate::route::cur_rk(ps))
}

pub(crate) fn draw(
    strip: &CardStripState,
    ps: &crate::route::PlaybackSession,
    appear: f32,
    measure: &dyn nj_machine::machine::Measure,
    meta: MetadataView<'_>,
) {
    let lineup = crate::route::channel_lineup(ps);
    let playing = crate::route::cur_rk(ps);
    strip.draw(appear, measure, lineup.len(), |i| {
        let row = &lineup[i];
        let marked = row.rk == playing;
        // The playing channel's programme is followed while it plays; its card says what the
        // transport says.
        let programme = match meta.now_playing().map(|now| &now.what) {
            Some(What::Channel { on_air }) if marked => on_air.as_ref().map_or("", |p| p.name.as_str()),
            _ => row.summary.as_str(),
        };
        StripCard {
            art: Art::Poster(Some(TileFacts {
                owner: row as *const _ as usize,
                src: row.sid.raw(),
                kind: TileKind::Channel,
                title: &row.title,
                thumb: &row.thumb,
                ..Default::default()
            })),
            title: if row.channel_number.is_empty() {
                row.title.clone()
            } else {
                format!("{}  {}", row.channel_number, row.title)
            },
            detail: programme.to_owned(),
            marked,
            seen: PosterMark::None,
            progress: None,
        }
    });
}

/// The one read of the lineup's programmes an opening of the strip may make. Dropped with the strip,
/// so an answer that comes after it has closed goes nowhere.
#[derive(Default)]
pub(crate) struct LineupRead {
    asked: bool,
    receipt: Option<Receiver<Option<OnAir>>>,
}

impl LineupRead {
    /// Asked once, when the strip has opened: where to answer, if what is held was read `age_ms` ago
    /// and that is `max_age_ms` or more.
    pub(crate) fn due(&mut self, age_ms: u32, max_age_ms: u32) -> Option<Sender<Option<OnAir>>> {
        if std::mem::replace(&mut self.asked, true) || age_ms < max_age_ms {
            return None;
        }
        let (reply, receipt) = mpsc::channel();
        self.receipt = Some(receipt);
        Some(reply)
    }

    /// The answer, once it is there; a failed read gives none.
    pub(crate) fn landed(&mut self) -> Option<OnAir> {
        match self.receipt.as_ref()?.try_recv() {
            Err(TryRecvError::Empty) => None,
            answer => {
                self.receipt = None;
                answer.ok().flatten()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strip_opens_on_the_playing_channel_and_ok_there_tunes_nothing() {
        let ps = crate::route::live_session_for_test(&[("10", "1"), ("20", "2"), ("30", "3")], "20");
        assert_eq!(open(&ps).sel(), 1);
        assert_eq!(pick(&ps, 1), None, "the playing one");
        assert_eq!(pick(&ps, 2), Some("30".into()));
        assert_eq!(pick(&ps, 3), None, "past the end");
    }

    #[test]
    fn a_lineup_is_read_once_and_only_when_it_is_old() {
        let mut read = LineupRead::default();
        assert!(read.due(999, 1_000).is_none(), "what was read is young enough");
        assert!(read.due(5_000, 1_000).is_none(), "asked once an opening");

        let mut read = LineupRead::default();
        let reply = read.due(1_000, 1_000).expect("old enough to read again");
        assert!(read.due(5_000, 1_000).is_none(), "one read at a time");
        assert_eq!(read.landed(), None, "not answered yet");
        reply.send(Some(vec![("10".into(), "News".into())])).unwrap();
        assert_eq!(read.landed(), Some(vec![("10".into(), "News".into())]));
        assert_eq!(read.landed(), None);

        let mut read = LineupRead::default();
        read.due(1_000, 1_000).unwrap().send(None).unwrap();
        assert_eq!(read.landed(), None, "a failed read changes nothing");

        let mut read = LineupRead::default();
        let reply = read.due(1_000, 1_000).unwrap();
        drop(read);
        assert!(reply.send(None).is_err(), "an answer after the strip has closed goes nowhere");
    }
}
