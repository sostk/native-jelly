//! What a card says of an episode: the mark on its still, the line about its length, and how far it was
//! watched. The strip on the title's page and the player's Episodes strip say the same.
use crate::metadata::Episode;
use crate::ui::widgets::PosterMark;

pub(crate) struct EpisodeState {
    pub(crate) mark: PosterMark,
    /// The time left in an episode that was begun, else its length; empty where neither is known.
    pub(crate) label: String,
    /// The part that was watched, of an episode that was begun.
    pub(crate) progress: Option<f32>,
}

pub(crate) fn of(ep: &Episode) -> EpisodeState {
    at(ep, ep.resume_ms)
}

/// [`of`], with the viewer at `resume_ms` of it.
pub(crate) fn at(ep: &Episode, resume_ms: i64) -> EpisodeState {
    if ep.dur_ms > 0 && resume_ms > 0 && resume_ms < ep.dur_ms {
        return EpisodeState {
            mark: PosterMark::InProgress,
            label: crate::ui::fmt::time_left(ep.dur_ms - resume_ms),
            progress: Some((resume_ms as f32 / ep.dur_ms as f32).clamp(0.0, 1.0)),
        };
    }
    EpisodeState {
        mark: if ep.watched { PosterMark::Watched } else { PosterMark::None },
        label: if ep.dur_ms > 0 { crate::ui::fmt::dur_long(ep.dur_ms) } else { String::new() },
        progress: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An episode that was finished and begun again has both a watched mark and a place: the place is what
    /// the viewer is at. One at its very end is not begun again.
    #[test]
    fn an_episode_is_unwatched_begun_or_watched() {
        for (watched, resume_ms, mark, progress) in [
            (false, 0, PosterMark::None, None),
            (false, 25, PosterMark::InProgress, Some(0.25)),
            (true, 0, PosterMark::Watched, None),
            (true, 25, PosterMark::InProgress, Some(0.25)),
            (true, 100, PosterMark::Watched, None),
        ] {
            let state = of(&Episode { dur_ms: 100, resume_ms, watched, ..Default::default() });
            assert_eq!((state.mark, state.progress), (mark, progress), "watched {watched}, at {resume_ms}");
        }
    }
}
