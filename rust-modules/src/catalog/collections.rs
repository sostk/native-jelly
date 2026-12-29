//! Collection listings, detail and membership reads.
//!
//! PMS has two collection id spaces: collection metadata uses a `ratingKey`, while member tags
//! use the collection's `index`. The helpers here keep those identities explicit and centralize
//! the live-observed joins between collection rows, hubs and member `Collection[]` tags.

use super::client::{Client, JsonStatusOutcome, QueryBuilder};
use super::models::{MediaContainer, Metadata};
use super::ServerId;

/// One collection as a link names it: by `rk` (its ratingKey) when the link carries one, else by
/// `sec` + `tag` (the member-tag id space) for the collection store to resolve against the
/// section's collection listing. `name` is the title shown until the collection's own metadata
/// lands — it is never identity.
///
/// **A folder page is the same page over a different listing.** `folder` names a folder on the
/// server's disk (a Library Folders tile, [`crate::catalog_fetch::KIND_FOLDER`]) rather than a
/// collection: its page lists the folder's direct children, sub-folders first and then videos, by
/// name, and a sub-folder opens a page of its own. A folder is always named by its ratingKey.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CollectionRef {
    pub(crate) sid: ServerId,
    pub(crate) rk: String,
    pub(crate) sec: i64,
    pub(crate) tag: i64,
    pub(crate) name: String,
    pub(crate) folder: bool,
}

impl CollectionRef {
    /// A link that knows the collection's ratingKey (a library tile).
    pub(crate) fn by_rk(sid: ServerId, rk: &str, sec: i64, name: &str) -> Self {
        Self { sid, rk: rk.to_owned(), sec, tag: 0, name: name.to_owned(), folder: false }
    }

    /// A folder on the server's disk, by its ratingKey (a Folders tile, or a sub-folder on a folder
    /// page).
    pub(crate) fn folder(sid: ServerId, rk: &str, sec: i64, name: &str) -> Self {
        Self { sid, rk: rk.to_owned(), sec, tag: 0, name: name.to_owned(), folder: true }
    }

    /// A link that knows only the collection's tag id within a section (a member's
    /// `collection.related` hub, a tag-shaped search hit).
    pub(crate) fn by_tag(sid: ServerId, sec: i64, tag: i64, name: &str) -> Self {
        Self { sid, rk: String::new(), sec, tag, name: name.to_owned(), folder: false }
    }

    /// THE collection identity rule. A folder page is never the same page as a collection, whatever
    /// their keys. Otherwise two ratingKeys compare when both sides carry one; otherwise
    /// the server, section and a non-zero tag id must all agree. A ratingKey is never compared
    /// with a tag id, and a zero tag names nothing.
    pub(crate) fn same_collection(&self, other: &Self) -> bool {
        if self.sid != other.sid || self.folder != other.folder {
            return false;
        }
        if !self.rk.is_empty() && !other.rk.is_empty() {
            self.rk == other.rk
        } else {
            self.sec == other.sec && self.tag != 0 && self.tag == other.tag
        }
    }

    /// Names no collection at all — neither a ratingKey nor a tag to resolve.
    pub(crate) fn is_identityless(&self) -> bool {
        self.rk.is_empty() && self.tag == 0
    }
}

/// A collection read preserves the server answers that collection UI must present distinctly.
/// Every other failure — no response, an unexpected status, a malformed 2xx body — is one
/// retryable `Transport`: the page presents them identically.
pub(crate) enum CollectionOutcome<T = MediaContainer> {
    Ok(T),
    Denied,
    Missing,
    Transport,
}

impl Client {
    /// `GET /library/sections/{section}/collections`, paged with both required parameters.
    pub(crate) fn section_collections(
        &self,
        section: i64,
        start: i64,
        size: i64,
    ) -> CollectionOutcome {
        if let Some(j) = self.jf() { return j.section_collections(section, start, size); }
        let path = QueryBuilder::new(format!("/library/sections/{section}/collections"))
            .int("X-Plex-Container-Start", start)
            .int("X-Plex-Container-Size", size)
            .build();
        self.collection_get(&path)
    }

    /// `GET /library/metadata/{ratingKey}` for one collection's metadata.
    pub(crate) fn collection(&self, rating_key: &str) -> CollectionOutcome {
        if let Some(j) = self.jf() { return j.collection(rating_key); }
        self.collection_get(&format!("/library/metadata/{rating_key}"))
    }

    /// `GET /library/collections/{ratingKey}/children`, paged with both required parameters.
    /// A Jellyfin server's members are read through `Jf::collection_members` instead.
    pub(crate) fn collection_children(
        &self,
        rating_key: &str,
        start: i64,
        size: i64,
    ) -> CollectionOutcome {
        let path = QueryBuilder::new(format!("/library/collections/{rating_key}/children"))
            .int("X-Plex-Container-Start", start)
            .int("X-Plex-Container-Size", size)
            .build();
        self.collection_get(&path)
    }

    fn collection_get(&self, path: &str) -> CollectionOutcome {
        match self.get_json_status(path) {
            JsonStatusOutcome::Transport => CollectionOutcome::Transport,
            JsonStatusOutcome::Response {
                status: 401 | 403, ..
            } => CollectionOutcome::Denied,
            JsonStatusOutcome::Response { status: 404, .. } => CollectionOutcome::Missing,
            JsonStatusOutcome::Response {
                status: 200..=299,
                parsed: Some(page),
            } => CollectionOutcome::Ok(page),
            JsonStatusOutcome::Response { .. } => CollectionOutcome::Transport,
        }
    }
}

/// Resolve a member tag to a full collection row: the tag id (a collection row's `index`) first,
/// then the exact title.
pub(crate) fn resolve_tag<'a>(rows: &'a [Metadata], tag_id: i64, title: &str) -> Option<&'a Metadata> {
    (tag_id != 0)
        .then(|| rows.iter().find(|row| row.index == tag_id))
        .flatten()
        .or_else(|| {
            (!title.is_empty())
                .then(|| rows.iter().find(|row| row.title == title))
                .flatten()
        })
}

/// A member's own-collection hub from `/library/metadata/{rk}/related`:
/// `collection.related.{section}.{n}`, whose `key` filters its section by the collection's TAG id
/// (`/library/sections/{s}/all?type=1&tagId={tag}&sort=…`). Answers `(section, tag)` — the section
/// from the key's path, else the identifier's first segment, else 0; the tag from `tagId`, else 0
/// (the collection store then resolves by title alone). Any other hub answers `None`.
pub(crate) fn related_collection_hub(hub_identifier: &str, key: &str) -> Option<(i64, i64)> {
    let tail = hub_identifier.strip_prefix("collection.related")?;
    if !(tail.is_empty() || tail.starts_with('.')) {
        return None;
    }
    let (path, query) = key.split_once('?').unwrap_or((key, ""));
    let section = path
        .strip_prefix("/library/sections/")
        .and_then(|rest| rest.split('/').next())
        .and_then(|s| s.parse().ok())
        .or_else(|| tail.strip_prefix('.')?.split('.').next()?.parse().ok())
        .unwrap_or(0);
    let tag = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("tagId="))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    Some((section, tag))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "devtriggers")]
    use crate::catalog::{Origin, ServerId};
    #[cfg(feature = "devtriggers")]
    use std::io::{Read, Write};

    fn page(json: &[u8]) -> MediaContainer {
        serde_json::from_slice::<super::super::models::Envelope>(json)
            .expect("collection fixture")
            .media_container
    }

    #[test]
    fn redacted_collection_shapes_parse_with_lenient_numbers_and_tag_guids() {
        let section = page(br#"{"MediaContainer":{"size":1,"totalSize":"3","offset":0,"Metadata":[
            {"ratingKey":"420","key":"/library/collections/420/children","guid":"collection://fixture-a",
             "type":"collection","title":"Placeholder Collection","subtype":"movie","index":77,
             "thumb":"/library/collections/420/composite/1700000000?width=400","updatedAt":"1700000000",
             "childCount":"3"}]}}"#);
        let row = &section.metadata[0];
        assert_eq!((section.size, section.total_size, row.index), (1, 3, 77));
        assert_eq!((row.child_count, row.updated_at), (3, 1_700_000_000));
        assert_eq!(row.subtype, "movie");

        let odd_guids = page(
            br#"{"MediaContainer":{"Metadata":[{"Genre":[
            {"tag":"Null guid","guid":null},{"tag":"Numeric guid","guid":42}
            ]}]}}"#,
        );
        let tags = &odd_guids.metadata[0].genre;
        assert_eq!(tags[0].guid, "");
        assert_eq!(tags[1].guid, "42");

        let children = page(
            br#"{"MediaContainer":{"size":"2","totalSize":"3","offset":"1",
            "Metadata":[{"ratingKey":"901","type":"movie","title":"Placeholder One"},
            {"ratingKey":"902","type":"movie","title":"Placeholder Two"}]}}"#,
        );
        assert_eq!(
            (children.size, children.total_size, children.offset),
            (2, 3, 1)
        );
    }

    #[test]
    fn tag_resolution_prefers_index_then_exact_title() {
        let rows = page(
            br#"{"MediaContainer":{"Metadata":[
            {"title":"Title Match","guid":"collection://wrong","index":5},
            {"title":"Other","guid":"collection://right","index":6},
            {"title":"Index Match","guid":"collection://third","index":77}]}}"#,
        )
        .metadata;
        assert_eq!(
            resolve_tag(&rows, 77, "Title Match").unwrap().title,
            "Index Match"
        );
        assert_eq!(
            resolve_tag(&rows, 99, "Title Match").unwrap().title,
            "Title Match"
        );
        assert!(resolve_tag(&rows, 99, "Missing").is_none());
    }

    #[test]
    fn collection_identity_never_compares_a_tag_with_a_rating_key() {
        let sid = ServerId::from_raw(2);
        let at = |rk: &str, tag| CollectionRef { sid, rk: rk.into(), sec: 4, tag, name: "A".into(), folder: false };
        assert!(at("50077", 77).same_collection(&at("50077", 99)),
            "two resolved identities compare their ratingKey");
        assert!(!at("50077", 77).same_collection(&at("50078", 77)),
            "different non-empty ratingKeys do not fall through to tag identity");
        assert!(at("", 77).same_collection(&at("", 77)),
            "tag-only identities compare server, section and non-zero tag");
        assert!(at("50077", 77).same_collection(&at("", 77)),
            "a resolved identity still matches the tag route it was resolved from");
        assert!(!at("", 0).same_collection(&at("", 0)), "zero is not a tag identity");
        assert!(!at("50077", 0).same_collection(&at("", 50077)),
            "a ratingKey is never compared to a numeric tag id");
        assert!(!at("50077", 0).same_collection(&CollectionRef { sid: ServerId::from_raw(5), ..at("50077", 0) }),
            "another server's collection is another collection");
        assert!(at("", 0).is_identityless() && !at("", 7).is_identityless() && !at("1", 0).is_identityless());
    }

    #[test]
    fn a_related_collection_hub_names_its_section_and_tag() {
        assert_eq!(
            related_collection_hub(
                "collection.related.2.1",
                "/library/sections/3/all?type=1&tagId=812&sort=originallyAvailableAt,year:nullsLast"
            ),
            Some((3, 812)),
            "the key's own section and tag win"
        );
        assert_eq!(
            related_collection_hub("collection.related.2.1", ""),
            Some((2, 0)),
            "a keyless hub still names its section; the store resolves the title"
        );
        assert_eq!(related_collection_hub("collection.relatedness", "/x"), None);
        assert_eq!(related_collection_hub("movie.similar.1", "/x"), None);
    }

    // Dev-only: this fixture drives a plaintext loopback PMS with a real client that carries a
    // token, which a store build's `CredentialPolicy::HttpsOnly` refuses before the request ever
    // reaches the wire (see `http::credential_transport_allowed`) — the connection this test
    // waits on then never arrives. See `client.rs`'s
    // `malformed_2xx_remains_a_response_after_its_deadline_passes` for the same gating.
    #[cfg(feature = "devtriggers")]
    fn outcome_for(status: &str) -> Option<CollectionOutcome> {
        // The agent sandbox denies loopback binds; the coordinator and ordinary host suite run
        // this branch. This is the same skip convention used by the transport's own tests.
        let Ok(listener) = std::net::TcpListener::bind("127.0.0.1:0") else {
            return None;
        };
        let port = listener.local_addr().unwrap().port();
        let status = status.to_string();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("accept collection request");
            let mut request = [0u8; 4096];
            let n = socket.read(&mut request).expect("read collection request");
            let request = String::from_utf8_lossy(&request[..n]);
            assert!(request.starts_with("GET /library/metadata/420"));
            assert!(request.contains("Accept: application/json"));
            let body = r#"{"MediaContainer":{}}"#;
            write!(
                socket,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .expect("write collection response");
        });
        let client = Client::new(
            ServerId::UNSET,
            "fixture",
            Origin::http("127.0.0.1", port as i32),
            "",
            "cid",
        );
        let outcome = client.collection("420");
        server.join().unwrap();
        Some(outcome)
    }

    #[cfg(feature = "devtriggers")]
    #[test]
    fn authorization_and_absence_keep_their_http_meanings() {
        let Some(denied) = outcome_for("403 Forbidden") else {
            return;
        };
        assert!(matches!(denied, CollectionOutcome::Denied));
        assert!(matches!(
            outcome_for("404 Not Found"),
            Some(CollectionOutcome::Missing)
        ));
    }
}
