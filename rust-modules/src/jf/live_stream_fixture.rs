//! What Jellyfin keeps of a channel's live stream, for the loopback servers of the tests. All who watch a channel share one
//! stream under one id, and the server counts them: an open adds one, a close takes one away, and the last one ends the
//! stream (`MediaSourceManager.OpenLiveStreamInternal`, `CloseLiveStream`; the same from 10.10 to 12.4).
//!
//! Beside `POST /LiveStreams/Close` a stop report that names it closes it, and the server does by itself: when the session
//! that plays it ends, and when a conversion of it has had no reader for a while (`SessionManager.OnPlaybackStopped`,
//! `CloseIfNeededAsync`, `TranscodeManager.OnTranscodeKillTimerStopped`).
use serde_json::Value;

#[derive(Default)]
pub(crate) struct LiveStream {
    /// How many the server thinks are watching, this app and [`Self::others`].
    pub(crate) users: i32,
    /// How many televisions beside this one watch the channel.
    others: i32,
    /// 10.10 closes for every stop report that names the stream. Later servers remember who reported playing
    /// it, and close for nobody else as long as they know of anyone (`CloseLiveStreamIfNeededAsync`).
    before_10_11: bool,
    /// This app's session reported playing it, and has not stopped or ended since.
    playing: bool,
}

impl LiveStream {
    /// `others` televisions watch the channel already.
    pub(crate) fn watched_by(others: i32, before_10_11: bool) -> Self {
        Self { users: others, others, before_10_11, playing: false }
    }

    /// Take one request, before it is answered. `opens`: the answer describes a channel. The error is the status
    /// for an ask that names a stream which the server no longer has: 10.10 does not find it, and later servers
    /// read from it without looking (`MediaSourceManager.GetLiveStreamWithDirectStreamProvider`,
    /// `MediaInfoHelper.GetPlaybackInfo`).
    pub(crate) fn take(&mut self, line: &str, body: &str, opens: bool) -> Result<(), &'static str> {
        let sent: Value = serde_json::from_str(body).unwrap_or_default();
        let names_it = sent["LiveStreamId"].is_string();
        if line.contains("/PlaybackInfo") {
            if names_it {
                let gone = if self.before_10_11 { "404 Not Found" } else { "500 Internal Server Error" };
                return if self.users > 0 { Ok(()) } else { Err(gone) };
            }
            self.users += i32::from(opens && sent["AutoOpenLiveStream"] == true);
        } else if line.starts_with("POST /LiveStreams/Close") {
            self.close();
        } else if line.starts_with("POST /Sessions/Playing/Stopped") {
            if names_it {
                self.close_for_this_session();
            }
            self.playing = false;
        } else if line.starts_with("POST /Sessions/Playing") {
            self.playing = names_it;
        }
        Ok(())
    }

    /// The server closes the stream for this app by itself.
    pub(crate) fn closed_by_the_server(&mut self) {
        if std::mem::take(&mut self.playing) {
            self.close();
        }
    }

    /// How many the server counts beside the televisions that do watch: 0 when everything opened was closed.
    pub(crate) fn left_open(&self) -> i32 {
        self.users - self.others
    }

    fn close_for_this_session(&mut self) {
        if self.before_10_11 || self.playing || self.others == 0 {
            self.close();
        }
    }

    fn close(&mut self) {
        self.users = (self.users - 1).max(0);
    }
}
