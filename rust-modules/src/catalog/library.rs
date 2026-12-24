//! Library operations (impl Client): sections, metadata, children/leaves, watched state — plus
//! the part-level playback ops (sidecar subtitle, direct-play target).
use super::client::{Client, StreamUrl};
use super::models::{MediaContainer, Metadata};

impl Client {
    /// The signed-in user's libraries, as `.directory[]` rows of {kind, key}.
    pub fn sections(&self) -> Option<MediaContainer> {
        self.jf()?.sections()
    }

    /// What this server calls itself, or `None` when it did not answer or answered with no name.
    /// The Sources list heads each server's group with it.
    pub fn friendly_name(&self) -> Option<String> {
        self.jf()?.friendly_name()
    }

    /// **Does THIS server hold this title, and under which key?** `None` is a failed request;
    /// `Some` with an empty `metadata` is the server answering that it does not have it, and the
    /// two must not be collapsed.
    pub fn find_by_guid(&self, guid: &str) -> Option<MediaContainer> {
        if guid.is_empty() {
            return None;
        }
        self.jf()?.find_by_guid(guid)
    }

    /// A library's filter value list (`genre`/`year`/…), as `.directory[]` rows.
    /// `metadata_type` scopes genre values to the same flat listing as the browse grid's.
    pub fn section_directory(
        &self,
        section_key: i64,
        directory: &str,
        metadata_type: Option<i64>,
    ) -> Option<MediaContainer> {
        self.jf()?.section_directory(section_key, directory, metadata_type)
    }

    /// The single item, with its chapters, markers and (for a show) the episode to watch next.
    pub fn metadata(&self, rating_key: &str) -> Option<Metadata> {
        self.jf()?.metadata(rating_key)
    }

    /// An item's clips (trailers and the like). A refused request is `None`; no clips is `Some` with
    /// `metadata` empty.
    pub fn extras(&self, rating_key: &str) -> Option<MediaContainer> {
        self.jf()?.extras(rating_key)
    }

    /// The records of MANY items in one request, for what a listing response leaves out (role
    /// captions): one `.metadata[]` row per key.
    pub fn metadata_many(&self, rating_keys: &[&str]) -> Option<MediaContainer> {
        self.jf()?.metadata_many(rating_keys)
    }

    /// An item's children → `.metadata[]`.
    pub fn children(&self, rating_key: &str) -> Option<MediaContainer> {
        self.jf()?.children(rating_key)
    }

    /// All of a show's episodes in one call. Group client-side by `parent_index`.
    pub fn all_leaves(&self, rating_key: &str) -> Option<MediaContainer> {
        self.jf()?.all_leaves(rating_key)
    }

    /// Mark watched without a playback time; on a show or season, every episode. Returns whether
    /// the server took it: the write runs on a worker (`crate::viewstate`) whose only report to
    /// the main thread is this bool.
    pub fn scrobble(&self, rating_key: &str) -> bool {
        self.jf().is_some_and(|j| j.scrobble(rating_key))
    }

    /// Mark unwatched (clears the play count and the resume point). Reports like [`Client::scrobble`].
    pub fn unscrobble(&self, rating_key: &str) -> bool {
        self.jf().is_some_and(|j| j.unscrobble(rating_key))
    }

    /// Fetch a SIDECAR subtitle (`Stream.key`) for the client renderer, in the form
    /// `jf::Jf::sidecar_subtitle` asks for by codec.
    pub fn sidecar_subtitle(&self, key: &str, codec: &str) -> Option<Vec<u8>> {
        self.jf()?.sidecar_subtitle(key, codec)
    }

    /// The direct-play stream target of a part key, carrying this playback's PlaySessionId (see
    /// `jf::playback::Jf::direct_play_url`). A server without a Jellyfin seat gets the bare path.
    pub fn direct_play_url(&self, part_key: &str, session: &str) -> StreamUrl {
        match self.jf() {
            Some(j) => j.direct_play_url(part_key, session),
            None => StreamUrl { origin: self.origin.clone(), path: part_key.to_string() },
        }
    }
}
