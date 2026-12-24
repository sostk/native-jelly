//! The playback facade over Jellyfin (impl Client) and the device gates the route layer shares.
//!
//! The protocol lives in `jf::playback`: one `POST /Items/{id}/PlaybackInfo` per playback, answered
//! as a typed [`Negotiation`] — the `PlayMethod` the server agreed to (DirectPlay for the file's
//! own bytes, Transcode for anything from the `TranscodingUrl`), the URL to open, and per lane the
//! source codec beside the codec that will arrive — or a typed [`Refusal`].
//! A server without a Jellyfin seat has no playback here: every call answers "unreachable".
use super::client::{Client, QueryBuilder, StreamUrl};
use super::params::TranscodeSpec;
pub use crate::jf::playback::{
    Ask as PlaybackAsk, Lane, LanguagePrefs, Negotiated, Negotiation, NoAnswer, PlayMethod, Refusal, SubtitleDelivery,
};
// `DP_AUDIO_CODECS` — the AUDIO codec set the buffer-feed pipeline decodes — is defined in
// `devcaps` (the platform layer intersects it with the device's own codec table) and re-exported
// here for the route layer. The live set is `devcaps::Caps::audio`; normal routing uses
// [`is_dp_audio_track`] for membership and channel bounds, shared with the device profile.
pub use nj_platform::devcaps::DP_AUDIO_CODECS;
pub fn is_dp_audio(codec: &str) -> bool {
    super::capabilities::start_caps().audio_has(codec)
}

/// Codec and channel check for an actual selected track. Codec-only membership is insufficient
/// on devices whose DTS decoder stops at 5.1 or whose AAC decoder stops at stereo.
pub fn is_dp_audio_track(codec: &str, channels: i64) -> bool {
    super::capabilities::start_caps().audio_supports(codec, channels)
}

/// Subtitle codecs the client renders itself (`ff.rs` / the track menu): an embedded track whose
/// codec is here rides a direct play and is drawn locally, so selecting it never asks the server
/// to burn it into a conversion. Defined with the rest of the client's capabilities, beside the
/// subtitle formats the device profile offers, so the two cannot drift.
pub use super::capabilities::{is_rendered_subtitle as is_dp_subtitle, RENDERED_SUBTITLES as DP_SUBTITLE_CODECS};

/// Which of the two flavors that ship the file at its own rate a playback plan may ask for: the
/// user's quality ceiling and direct-play mode answer with one (`route::quality_policy`,
/// `route::direct_play_policy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkPolicy {
    /// May the client stream the source file itself? False forces the transcode branch.
    pub direct_play: bool,
    /// May that transcode be a container-only REMUX — codecs copied, no cap? False forces the
    /// RE-ENCODE flavor, the only one whose query carries a bound the server can come in under.
    pub remux: bool,
}

impl LinkPolicy {
    /// Everything allowed.
    pub const UNRESTRICTED: LinkPolicy = LinkPolicy {
        direct_play: true,
        remux: true,
    };
}

impl Client {
    /// Negotiate one playback with the server (see `jf::playback::Jf::negotiate`).
    pub fn negotiate(&self, ask: &PlaybackAsk) -> Negotiation {
        match self.jf() {
            Some(j) => j.negotiate(ask),
            None => Negotiation::Unreachable(NoAnswer::NoServer),
        }
    }

    /// Re-negotiate the playing item as a conversion built from the route's encode contract — the
    /// seek, track-switch and quality-change path.
    pub fn transcode(&self, spec: &TranscodeSpec) -> Negotiation {
        match self.jf() {
            Some(j) => j.transcode(spec),
            None => Negotiation::Unreachable(NoAnswer::NoServer),
        }
    }

    /// End the server's encoder for `session` (`DELETE /Videos/ActiveEncodings` for its
    /// PlaySessionId) without reporting the playback stopped. Returns whether the server took it; a
    /// direct play has no encoder and answers true without a request.
    pub fn transcode_stop(&self, session: &str) -> bool {
        if session.is_empty() {
            return false;
        }
        self.jf().is_some_and(|j| j.transcode_stop(session))
    }

    /// The throughput-test payload Auto quality times (`/Playback/BitrateTest`).
    pub fn bitrate_test_url(&self, bytes: usize) -> Option<StreamUrl> {
        self.jf().map(|j| j.bitrate_test_url(bytes))
    }

    /// The signed-in user's audio/subtitle language preferences.
    pub fn language_prefs(&self) -> Option<LanguagePrefs> {
        self.jf()?.language_prefs()
    }

    /// GET /photo/:/transcode?width&height&minSize=1&url=…[&format=png]&X-Plex-Token — returns
    /// the built PATH (the sole path-returning method): posters uses it as the LRU key AND the
    /// http_get path. `src_path` is the raw thumb/art path; encoding is centralized in enc().
    pub fn image_transcode_path(&self, src_path: &str, w: i64, h: i64, png: bool) -> String {
        if self.jf().is_some() {
            return crate::jf::images::jf_image_path(src_path, w, h, png).unwrap_or_else(|| src_path.to_string());
        }
        let mut q = QueryBuilder::new("/photo/:/transcode")
            .int("width", w)
            .int("height", h)
            .int("minSize", 1)
            .str("url", src_path);
        if png {
            q = q.str("format", "png");
        }
        self.with_token(&q.build())
    }

    /// **The box a built artwork request asked for**, in pixels — the inverse of
    /// [`Self::image_transcode_path`], read back by the poster worker so a picture a host sent
    /// larger than that is kept at the size it is drawn (`nj_gfx::img::shrink_to_box`). `None`
    /// when the request names no complete box.
    pub(crate) fn artwork_box(&self, request: &str) -> Option<(u32, u32)> {
        if self.jf().is_some() {
            return crate::jf::images::artwork_box(request);
        }
        let (path, query) = request.split_once('?')?;
        (path == "/photo/:/transcode").then_some(())?;
        super::client::query_box(query, "width", "height")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_client_rendered_subtitle_set_keeps_its_aliases() {
        assert!(super::is_dp_subtitle("MOV_TEXT"));
        assert!(super::is_dp_subtitle("dvd_subtitle"));
        assert!(super::is_dp_subtitle("hdmv_pgs_subtitle"));
        assert!(!super::is_dp_subtitle("vplayer"), "obscure aliases stay off the advertised set");
    }

    fn client_at(url: &str, jellyfin: bool) -> super::Client {
        let origin = crate::catalog::Origin::parse_server(url).expect("a server url");
        if jellyfin {
            crate::jf::seat::register_with(&origin, Default::default());
        }
        super::Client::new(crate::catalog::ServerId::from_raw(7), "", origin, "tok", "cid-42")
    }

    /// A Jellyfin artwork request names the box it was asked for; the worker reads it back so a
    /// picture a host sent larger than that can be kept at the size it is drawn.
    #[test]
    fn a_jellyfin_artwork_request_names_its_box() {
        let c = client_at("https://jf-box.test/jellyfin", true);
        let poster = "/Items/abc/Images/Primary?maxWidth=250&maxHeight=375&quality=90&tag=t";
        assert_eq!(c.artwork_box(poster), Some((250, 375)));
        let avatar = "/UserImage?userId=u1&maxWidth=96&maxHeight=96&quality=90";
        assert_eq!(c.artwork_box(avatar), Some((96, 96)));
    }

    /// A Plex transcode request reads back the box it was built with, token and all.
    #[test]
    fn a_plex_transcode_request_reads_back_the_box_it_was_built_with() {
        let c = client_at("http://10.0.0.9:32400", false);
        let built = c.image_transcode_path("/library/metadata/42/thumb/1", 1280, 720, false);
        assert_eq!(c.artwork_box(&built), Some((1280, 720)));
        let png = c.image_transcode_path("/library/metadata/42/clearLogo", 600, 240, true);
        assert_eq!(c.artwork_box(&png), Some((600, 240)));
    }

    /// No box, half a box or a zero box means "keep it as it came", and so does a request that is
    /// not artwork at all.
    #[test]
    fn a_request_without_a_complete_box_names_none() {
        let jf = client_at("https://jf-nobox.test", true);
        for request in [
            "/Items/abc/Images/Primary?quality=90&tag=t",
            "/Items/abc/Images/Primary?maxWidth=250&quality=90",
            "/Items/abc/Images/Primary?maxWidth=0&maxHeight=375",
            "/Items/abc/Images/Primary?maxWidth=wide&maxHeight=375",
            "/Items/abc/Images/Primary",
            "/Items/abc/PlaybackInfo?maxWidth=250&maxHeight=375",
            "/photo/:/transcode?width=250&height=375",
        ] {
            assert_eq!(jf.artwork_box(request), None, "{request}");
        }
        let plex = client_at("http://10.0.0.10:32400", false);
        assert_eq!(plex.artwork_box("/photo/:/transcode?width=250&minSize=1"), None);
        assert_eq!(plex.artwork_box("/Items/abc/Images/Primary?maxWidth=250&maxHeight=375"), None);
    }
}
