//! **How long what plays is**, with the case that is easily forgotten: a broadcast has no length.
//!
//! "Not known yet" and "there is none" used to be the same zero, so every reader had to remember
//! channels by itself, and those that did not left a channel without its reports or a seek waiting
//! for ever. A reader matches the three cases, or takes `Length::Known` alone and says what it does
//! otherwise. The established players keep the two apart as well (Media3's
//! `Timeline.Window.isPlaceholder` beside `isLive`).
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Length {
    /// Not known yet: nothing has been opened far enough to say.
    #[default]
    Unknown,
    /// Nanoseconds, more than 0.
    Known(i64),
    /// There is none, what plays is a broadcast: nothing to seek in, no place to come back to, no end.
    Endless,
}

/// For the event log.
impl std::fmt::Display for Length {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown => f.write_str("unknown"),
            Self::Known(ns) => ns.fmt(f),
            Self::Endless => f.write_str("none"),
        }
    }
}

/// A [`Length`] that threads share, in one word: there is no flag beside it that could disagree.
pub(crate) struct AtomicLength(AtomicI64);

const UNKNOWN: i64 = 0;
const ENDLESS: i64 = -1;

impl AtomicLength {
    pub(crate) const fn new() -> Self {
        Self(AtomicI64::new(UNKNOWN))
    }

    pub(crate) fn load(&self) -> Length {
        match self.0.load(Relaxed) {
            UNKNOWN => Length::Unknown,
            ENDLESS => Length::Endless,
            ns => Length::Known(ns),
        }
    }

    /// For the owner of the playback, on the main thread. What is measured goes through
    /// [`Self::measured`].
    pub(crate) fn store(&self, length: Length) {
        self.0.store(match length {
            Length::Unknown => UNKNOWN,
            Length::Known(ns) => ns.max(UNKNOWN),
            Length::Endless => ENDLESS,
        }, Relaxed);
    }

    /// The demuxer has found `ns` in the stream. That is no length where there is none: the playlist
    /// of a broadcast lists what is there to fetch. The owner writes only while no demuxer runs.
    pub(crate) fn measured(&self, ns: i64) {
        if ns > 0 && self.load() != Length::Endless {
            self.store(Length::Known(ns));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_length_reads_back_as_what_it_is() {
        let length = AtomicLength::new();
        assert_eq!(length.load(), Length::Unknown);
        for each in [Length::Known(1), Length::Endless, Length::Known(i64::MAX), Length::Unknown] {
            length.store(each);
            assert_eq!(length.load(), each);
        }
    }

    /// A channel converted as HLS has a playlist, and its total must not make the channel seekable.
    #[test]
    fn what_is_measured_never_gives_a_broadcast_an_end() {
        let length = AtomicLength::new();
        length.measured(0);
        assert_eq!(length.load(), Length::Unknown);
        length.measured(5);
        length.measured(7);
        assert_eq!(length.load(), Length::Known(7), "a playlist that grows");
        length.store(Length::Endless);
        length.measured(9);
        assert_eq!(length.load(), Length::Endless);
    }
}
