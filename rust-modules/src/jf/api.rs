//! The Jellyfin operations.
//!
//! `Client::jf()` hands one of these out when the client's origin is a Jellyfin seat
//! ([`super::seat`]). The list stores ask it for Jellyfin results directly — [`JfShelf`]s,
//! [`JfPage`]s, [`JfSearch`] and `BaseItemDto` rows — and build their own screen rows from them.
//! The detail, playback and timeline ops still answer in the catalog record types the player and
//! the route planner read, through `catalog::Client`'s delegation. Requests go through
//! `Client::jf_send` — the one [`crate::http`] door, origin, resolve pin and credential gate —
//! with the `Authorization: MediaBrowser …` header.
use super::listing::{carries, Keep, KeepField};
use super::models::*;
use super::{convert, ids, seat, url};
use crate::http::Method;
use crate::catalog::collections::CollectionOutcome;
use crate::catalog::{
    Client, Hub, LibrarySection, MediaContainer, Meta, MetaType, Metadata, SectionQuery,
    SortOption, Tag,
};
use serde::de::DeserializeOwned;

/// One Home or Library shelf as Jellyfin answered it.
#[derive(Debug, Default, Clone)]
pub struct JfShelf {
    /// The locale-independent shelf id Home and the Library key titles and focus memory by
    /// (`home.movies.recent`, `tv.ondeck.{section}`, …).
    pub identifier: String,
    pub title: String,
    pub key: String,
    /// The library the shelf lists, 0 for none; and that library's name.
    pub section: i64,
    pub library: String,
    /// `None`: the request failed, which says nothing about what is on the shelf, so whoever holds
    /// the last answer keeps the shelf it had ([`keep_unanswered`]).
    pub items: Option<Vec<BaseItemDto>>,
}

/// A shelf whose request failed: what names it, and its place among the answer's shelves, the
/// unanswered ones counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unanswered {
    pub at: usize,
    pub identifier: String,
    pub key: String,
}

/// Put back into `new` each shelf of `unanswered` that `old` had, in its place. `same` tells whether a
/// held shelf is the unanswered one, by what its holder keeps of the names. Answers how many were kept.
pub fn keep_unanswered<T: Clone>(new: &mut Vec<T>, old: &[T], unanswered: &[Unanswered],
    same: impl Fn(&T, &Unanswered) -> bool) -> usize
{
    let mut kept = 0;
    for (n, shelf) in unanswered.iter().enumerate() {
        // the unanswered ones before it that stayed out
        let gone = n - kept;
        if let Some(had) = old.iter().find(|had| same(had, shelf)) {
            new.insert((shelf.at - gone).min(new.len()), had.clone());
            kept += 1;
        }
    }
    kept
}

/// Home's Live TV shelf: the server's channels with what each has on now ([`live_shelf`]).
pub const LIVE_SHELF: &str = "home.livetv.onnow";

/// The On Now shelf for `channels`, or none when the server has no channel for this user (Live TV
/// off, no tuner, or not enabled for them). Its title is English, like the other server-built shelf
/// titles; `catalog::hub_title` keeps a title it has no translation for.
pub fn live_shelf(channels: Vec<BaseItemDto>) -> Option<JfShelf> {
    (!channels.is_empty()).then(|| JfShelf {
        identifier: LIVE_SHELF.into(),
        title: "On Now".into(),
        key: String::new(),
        section: 0,
        library: String::new(),
        items: Some(channels),
    })
}

/// One page of a library listing.
#[derive(Default)]
pub struct JfPage {
    pub items: Vec<BaseItemDto>,
    pub total: i64,
    pub start: i64,
    /// Where the next read starts on the server, while items dropped here leave the listing's
    /// length unknown. `None`: `total` is the length.
    pub next: Option<i64>,
    /// The sort menu, when the query asked for it.
    pub meta: Option<Meta>,
    /// The `IncludeItemTypes` this page named.
    pub item_types: &'static str,
}

/// A search answer: title hits per [`SEARCH_GROUPS`] type, in that order, and person hits.
#[derive(Debug, Default, Clone)]
pub struct JfSearch {
    pub groups: Vec<(&'static str, Vec<BaseItemDto>)>,
    /// `None`: the request for them failed.
    pub people: Option<Vec<BaseItemDto>>,
}

/// `(Jellyfin Type, shelf kind, heading)` for each title group a search returns.
pub const SEARCH_GROUPS: [(&str, &str, &str); 4] = [
    ("Movie", "movie", "Movies"),
    ("Series", "show", "Shows"),
    ("Episode", "episode", "Episodes"),
    ("BoxSet", "collection", "Collections"),
];

/// `Fields=` for list endpoints: what a poster grid and a shelf draw, without the per-item
/// `MediaSources` a detail page needs (those make a 50-row page ~40x larger).
pub(super) const LIST_FIELDS: &str =
    "PrimaryImageAspectRatio,Overview,Genres,DateCreated,ChildCount,RecursiveItemCount,ProviderIds,Taglines";
/// …for the Library grid, whose tiles show no genre: one item's genres are about 4 KB.
const GRID_FIELDS: &str =
    "PrimaryImageAspectRatio,Overview,DateCreated,ChildCount,RecursiveItemCount,ProviderIds,Taglines";
/// …and for rows that may be PLAYED straight from the list (episodes, Up Next, Continue
/// Watching): those need their media sources so the route can pick a part without a detail read.
const PLAYABLE_FIELDS: &str =
    "PrimaryImageAspectRatio,Overview,Genres,DateCreated,ChildCount,RecursiveItemCount,ProviderIds,Taglines,MediaSources,Chapters";

/// Counts asked at once: the server may be a small box, and the app has other requests out.
const COUNT_REQUESTS: usize = 4;
/// Batches of one listing read asked at once, after the first. Two are clearly faster than one
/// after the other; a third gains little.
const READ_AHEAD: usize = 2;
/// The largest batch of a listing read.
const MAX_BATCH: i64 = 960;
/// What a folder listing shows of a folder's children: sub-folders, and the kinds of video this app
/// opens. Asked of the server rather than filtered here, so its count is the grid's — a book or a
/// song in a mixed folder would otherwise leave holes in the pages.
const FOLDER_ITEM_TYPES: &str = "Folder,CollectionFolder,Movie,Series,Season,Episode,Video,MusicVideo";

/// Percent-encoded query assembly — the JF twin of `plex::QueryBuilder`, over the same encoder.
#[derive(Clone)]
pub(crate) struct Q {
    path: String,
    parts: Vec<String>,
}

impl Q {
    pub(crate) fn new(path: impl Into<String>) -> Self {
        Self { path: path.into(), parts: Vec::new() }
    }
    pub(crate) fn s(mut self, k: &str, v: &str) -> Self {
        if !v.is_empty() {
            self.parts.push(format!("{k}={}", crate::catalog::urlenc_str(v)));
        }
        self
    }
    pub(crate) fn i(mut self, k: &str, v: i64) -> Self {
        self.parts.push(format!("{k}={v}"));
        self
    }
    pub(crate) fn b(self, k: &str, v: bool) -> Self {
        self.s(k, if v { "true" } else { "false" })
    }
    pub(crate) fn build(self) -> String {
        if self.parts.is_empty() {
            self.path
        } else {
            let sep = if self.path.contains('?') { '&' } else { '?' };
            format!("{}{sep}{}", self.path, self.parts.join("&"))
        }
    }
}

/// The Plex `sort` expression (`titleSort:asc`, `addedAt:desc`, `a:desc,b`) → `(SortBy, SortOrder)`.
pub(crate) fn sort_by(plex_sort: &str) -> (String, &'static str) {
    let mut fields = Vec::new();
    let mut order = "Ascending";
    for (i, part) in plex_sort.split(',').filter(|p| !p.is_empty()).enumerate() {
        let (key, dir) = part.split_once(':').unwrap_or((part, "asc"));
        if i == 0 && dir == "desc" {
            order = "Descending";
        }
        let mapped: &[&str] = match key {
            "titleSort" | "title" => &["SortName"],
            "addedAt" => &["DateCreated"],
            "originallyAvailableAt" | "year" => &["PremiereDate", "ProductionYear"],
            "audienceRating" => &["CommunityRating"],
            "rating" => &["CriticRating"],
            "lastViewedAt" => &["DatePlayed"],
            "viewCount" => &["PlayCount"],
            "duration" => &["Runtime"],
            "random" => &["Random"],
            "showOrder" => &["SeriesSortName", "ParentIndexNumber", "IndexNumber"],
            "seasonOrder" => &["SeriesSortName", "IndexNumber"],
            _ => &[],
        };
        for m in mapped {
            if !fields.contains(m) {
                fields.push(*m);
            }
        }
    }
    if fields.is_empty() {
        fields.push("SortName");
    }
    if !fields.contains(&"SortName") && !fields.contains(&"Random") {
        fields.push("SortName");
    }
    (fields.join(","), order)
}

fn sort_option(key: &str, title: &str, default_direction: &str) -> SortOption {
    SortOption { key: key.into(), desc_key: String::new(), default_direction: default_direction.into(), title: title.into() }
}

/// The sort menu a section advertises for `jf_type` — the server-driven `Meta` PMS sends with
/// `includeMeta=1`, synthesized from what `/Items` can actually order by.
fn sort_menu(jf_type: &str) -> Meta {
    let mut sort = match jf_type {
        "Episode" => vec![SortOption {
            key: "showOrder".into(),
            desc_key: "showOrder:desc".into(),
            default_direction: "asc".into(),
            title: "Show".into(),
        }],
        "Season" => vec![sort_option("seasonOrder", "Show", "asc")],
        _ => Vec::new(),
    };
    sort.extend([
        sort_option("titleSort", "Title", "asc"),
        sort_option("addedAt", "Date Added", "desc"),
        sort_option("originallyAvailableAt", "Release Date", "desc"),
        sort_option("audienceRating", "Rating", "desc"),
        sort_option("lastViewedAt", "Last Played", "desc"),
        sort_option("duration", "Duration", "desc"),
    ]);
    Meta { types: vec![MetaType { active: 1, sort }] }
}

/// A person's biography, birth and death, and birthplace; each empty when the server has none.
/// `born` and `died` are days, `YYYY-MM-DD` ([`convert::day`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PersonProfile {
    pub bio: String,
    pub born: String,
    pub died: String,
    pub birthplace: String,
}

pub struct Jf<'a> {
    c: &'a Client,
    /// The DeviceId basis for a sign-in, before the origin has a seat to hold it.
    device_user: Option<String>,
}

impl<'a> Jf<'a> {
    pub(crate) fn new(c: &'a Client) -> Self {
        Self { c, device_user: None }
    }

    pub(crate) fn for_sign_in(c: &'a Client, device_user: &str) -> Self {
        Self { c, device_user: Some(device_user.to_string()) }
    }

    fn seat(&self) -> seat::Seat {
        seat::get(self.c.origin()).unwrap_or_default()
    }

    pub(crate) fn origin(&self) -> &crate::catalog::Origin {
        self.c.origin()
    }

    pub(crate) fn token(&self) -> String {
        self.c.current_token()
    }

    /// The four device facts plus this user's DeviceId — see [`url::device_id`].
    pub(crate) fn identity(&self) -> url::DeviceIdentity {
        let s = self.seat();
        url::DeviceIdentity {
            client: crate::catalog::identity::PRODUCT.to_string(),
            device: crate::catalog::identity::device_name().to_string(),
            device_id: url::device_id(self.c.client_id(), self.device_user.as_deref().unwrap_or(&s.device_user)),
            version: crate::catalog::identity::VERSION.to_string(),
        }
    }

    pub(crate) fn auth_header(&self) -> String {
        url::authorization(&self.identity(), &self.c.current_token())
    }

    fn send(&self, path: &str, method: Method, body: Option<&[u8]>) -> Option<crate::http::Reply> {
        self.send_as(&self.auth_header(), path, method, body)
    }

    /// A queued edit keeps the credential of the viewer who requested it, even if the TV switches profiles.
    pub(super) fn send_as(&self, auth: &str, path: &str, method: Method, body: Option<&[u8]>) -> Option<crate::http::Reply> {
        let mut headers = vec![crate::http::ACCEPT_JSON, auth];
        if body.is_some() {
            headers.push("Content-Type: application/json");
        }
        self.c.jf_send(path, method, &headers, body)
    }

    /// The whole answer, for a caller that tells refusals and failures apart (`preferences`).
    pub(crate) fn reply(&self, path: &str, method: Method, body: Option<&[u8]>) -> Option<crate::http::Reply> {
        self.send(path, method, body)
    }

    pub(crate) fn status(&self, path: &str, method: Method, body: Option<&[u8]>) -> Option<i32> {
        self.send(path, method, body).map(|r| r.status)
    }

    fn ok(&self, path: &str, method: Method, body: Option<&[u8]>) -> bool {
        self.send(path, method, body).is_some_and(|r| r.ok())
    }

    /// Worker-only bounded preview request. Header authentication also works on private libraries.
    pub(crate) fn preview_bytes(&self, path: &str, max: usize) -> crate::catalog::ArtFetch {
        self.c.jf_preview_get(path, &[&self.auth_header()], max)
    }

    /// [`Self::preview_bytes`] for a whole file, which may take longer than a preview may.
    pub(super) fn file(&self, path: &str, max: usize, timeout_s: i32) -> crate::catalog::ArtFetch {
        self.c.jf_file_get(path, &[&self.auth_header()], max, timeout_s)
    }

    pub(crate) fn get<T: DeserializeOwned>(&self, path: &str) -> Option<T> {
        let r = self.send(path, Method::Get, None)?;
        if !r.ok() {
            return None;
        }
        parse(path, &r.body)
    }

    fn get_status<T: DeserializeOwned>(&self, path: &str) -> (Option<i32>, Option<T>) {
        match self.send(path, Method::Get, None) {
            None => (None, None),
            Some(r) if r.ok() => (Some(r.status), parse(path, &r.body)),
            Some(r) => (Some(r.status), None),
        }
    }

    pub(crate) fn post<T: DeserializeOwned>(&self, path: &str, body: &impl serde::Serialize) -> Option<T> {
        let bytes = serde_json::to_vec(body).ok()?;
        let r = self.send(path, Method::Post, Some(&bytes))?;
        if !r.ok() {
            return None;
        }
        parse(path, &r.body)
    }

    pub(crate) fn post_ok(&self, path: &str, body: Option<&impl serde::Serialize>) -> bool {
        match body {
            Some(b) => match serde_json::to_vec(b) {
                Ok(bytes) => self.ok(path, Method::Post, Some(&bytes)),
                Err(_) => false,
            },
            None => self.ok(path, Method::Post, None),
        }
    }

    /// The signed-in user's id, learned once per seat from `GET /Users/Me`.
    pub(crate) fn user_id(&self) -> Option<String> {
        let s = self.seat();
        if !s.user_id.is_empty() {
            return Some(s.user_id);
        }
        let me: UserDto = self.get("/Users/Me")?;
        if me.id.is_empty() {
            return None;
        }
        let id = me.id.clone();
        seat::update(self.c.origin(), |s| {
            s.user_id = me.id;
            if s.user_name.is_empty() {
                s.user_name = me.name;
            }
            if s.server_id.is_empty() {
                s.server_id = me.server_id;
            }
        });
        Some(id)
    }

    fn items(&self, q: Q) -> Option<QueryResult<BaseItemDto>> {
        let q = match self.user_id() {
            Some(uid) => q.s("userId", &uid),
            None => q,
        };
        self.get(&q.build())
    }

    fn items_container(&self, q: Q, section_id: i64) -> Option<MediaContainer> {
        let r = self.items(q)?;
        let rows = r.items.iter().map(|i| convert::item(i, section_id)).collect();
        Some(convert::container(rows, r.total_record_count, r.start_index))
    }

    /// The GUID behind a key. A key PERSISTED by an earlier run (the cold-open Home cache, a resume
    /// target, a dev `play` trigger) was never minted in this process, and the mapping is one-way;
    /// on such a miss one ids-only sweep of the user's items re-mints every key. Throttled per
    /// origin, so a key that is genuinely gone costs one sweep a minute and not one per lookup.
    pub(crate) fn guid(&self, rk: &str) -> Option<String> {
        if let Some(g) = ids::guid_of_key(rk) {
            return Some(g);
        }
        if rk.is_empty() || !rk.bytes().all(|b| b.is_ascii_digit()) || !self.sweep_due() {
            return None;
        }
        let q = Q::new("/Items")
            .b("Recursive", true)
            .s("IncludeItemTypes", "Movie,Series,Season,Episode,BoxSet,Video,MusicVideo")
            .b("EnableImages", false)
            .b("EnableUserData", false)
            .b("EnableTotalRecordCount", false)
            .s("Fields", "");
        let r = self.items(q)?;
        for i in &r.items {
            ids::intern(&i.id);
        }
        ids::guid_of_key(rk)
    }

    fn sweep_due(&self) -> bool {
        use std::collections::HashMap;
        use std::sync::{Mutex, OnceLock};
        use std::time::{Duration, Instant};
        static LAST: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
        let Ok(mut m) = LAST.get_or_init(Default::default).lock() else { return false };
        let key = self.origin().server_url().to_ascii_lowercase();
        let now = Instant::now();
        if m.get(&key).is_some_and(|t| now.duration_since(*t) < Duration::from_secs(60)) {
            return false;
        }
        m.insert(key, now);
        true
    }

    // ---- server ---------------------------------------------------------------------------

    pub(crate) fn public_info(&self) -> Option<PublicSystemInfo> {
        let info: PublicSystemInfo = self.get("/System/Info/Public")?;
        seat::update(self.c.origin(), |s| {
            s.server_id = info.id.clone();
            s.server_name = info.server_name.clone();
            s.server_version = info.version.clone();
        });
        Some(info)
    }

    pub fn friendly_name(&self) -> Option<String> {
        self.public_info().map(|i| i.server_name).filter(|s| !s.is_empty())
    }

    pub fn machine_identity(&self) -> Option<String> {
        self.public_info().map(|i| ids::normalize(&i.id)).filter(|s| !s.is_empty())
    }

    /// The "server root" read `serverinfo` makes: version only (Jellyfin has no subscription).
    pub fn server_root(&self) -> Option<MediaContainer> {
        let i = self.public_info()?;
        Some(MediaContainer { friendly_name: i.server_name, version: i.version,
            machine_identifier: ids::normalize(&i.id), ..Default::default() })
    }

    // ---- library --------------------------------------------------------------------------

    pub fn sections(&self) -> Option<MediaContainer> {
        let uid = self.user_id()?;
        let views: QueryResult<BaseItemDto> = self.get(&Q::new("/UserViews").s("userId", &uid).build())?;
        let directory: Vec<LibrarySection> = views.items.iter().filter_map(convert::section).collect();
        Some(MediaContainer { size: directory.len() as i64, directory, ..Default::default() })
    }

    /// Which `IncludeItemTypes` a section listing names: the explicit `type=` filter, else the
    /// section's primary type (Movie for a movie library, Series for TV). `None`: that could not be
    /// read, and any guess would list something else than the library holds.
    fn section_type(&self, section_guid: &str, filters: &[(String, String)]) -> Option<&'static str> {
        let filter = filters.iter().find(|(k, _)| k == "type").and_then(|(_, v)| v.parse().ok())
            .and_then(convert::jf_type_of_number);
        if filter.is_some() {
            return filter;
        }
        Some(convert::listing_item_types(None, self.view(section_guid)?.as_ref()))
    }

    /// The library view `section_guid` names, `Some(None)` when `/UserViews` no longer lists it.
    /// `None`: that request failed.
    fn view(&self, section_guid: &str) -> Option<Option<BaseItemDto>> {
        let uid = self.user_id()?;
        let views: QueryResult<BaseItemDto> = self.get(&Q::new("/UserViews").s("userId", &uid).build())?;
        Some(views.items.into_iter().find(|v| ids::normalize(&v.id) == section_guid))
    }

    /// One page of a library grid: `/Items` under the library, typed, sorted, filtered, and then
    /// thinned to the items that carry every value in `keep`.
    ///
    /// A Folders listing ([`SectionQuery::folders`]) leaves before all of this, through
    /// [`Self::folder_page`]: the disk as it is, one request a page, with no type, filter or `keep`.
    ///
    /// One loop serves every typed listing: read a batch, drop what `keep` refuses, and go on only while
    /// dropped items leave the page short. With an empty `keep` nothing is dropped, so that is one
    /// request. Otherwise the batches, doubling from `q.size` to [`MAX_BATCH`], carry only what
    /// `keep` is matched against, and the page's own items are then read in full by id.
    ///
    /// `None` when a request fails, or once `alive` says nobody wants the answer any more.
    pub fn section_page(&self, q: &SectionQuery, keep: &[Keep], alive: &dyn Fn() -> bool) -> Option<JfPage> {
        let section_guid = ids::guid_of(q.section_key)?;
        if q.folders {
            return self.folder_page(&section_guid, q);
        }
        let jf_type = self.section_type(&section_guid, q.filters)?;
        let (sort, order) = sort_by(if q.sort.is_empty() {
            match jf_type { "Episode" => "showOrder", "Season" => "seasonOrder", _ => "titleSort" }
        } else {
            q.sort
        });
        let shown = |q: Q| q
            // `SortName`: the letter strip lights the focused title's initial.
            .s("Fields", &format!("{},SortName", if jf_type == "Episode" { PLAYABLE_FIELDS } else { GRID_FIELDS }))
            .s("ImageTypeLimit", "1")
            .s("EnableImageTypes", "Primary,Backdrop,Logo,Thumb");
        let matched: Vec<&str> = [(KeepField::Genre, "Genres"), (KeepField::Tag, "Tags")].into_iter()
            .filter(|(field, _)| keep.iter().any(|k| k.field == *field)).map(|(_, name)| name).collect();
        let mut b = Q::new("/Items")
            .s("IncludeItemTypes", jf_type)
            .b("Recursive", true)
            .s("SortBy", &sort)
            .s("SortOrder", order);
        b = in_listing(b, &section_guid, jf_type, q.filters);
        b = if keep.is_empty() { shown(b) } else {
            b.s("Fields", &matched.join(",")).b("EnableImages", false).b("EnableUserData", false)
        };
        let batch = |start: i64, limit: i64| self.items(b.clone()
            .b("EnableTotalRecordCount", start == q.start).i("StartIndex", start).i("Limit", limit));
        #[cfg(feature = "devtriggers")]
        let began = std::time::Instant::now();
        let first = batch(q.start, q.size)?;
        let total = first.total_record_count;
        let (mut at, mut limit) = (q.start + q.size, q.size);
        let (mut read, mut batches) = (first.items.len(), 1);
        // The items that match, each with its place in the server's listing.
        let kept = |start: i64, items: Vec<BaseItemDto>| (start..).zip(items).filter(|(_, it)| carries(it, keep));
        let mut hits: Vec<(i64, BaseItemDto)> = kept(q.start, first.items).collect();
        while hits.len() < read && (hits.len() as i64) < q.size && at < total {
            if !alive() {
                return None;
            }
            let mut asks = Vec::with_capacity(READ_AHEAD);
            while asks.len() < READ_AHEAD && at < total {
                limit = (limit * 2).min(MAX_BATCH);
                asks.push((at, limit));
                at += limit;
            }
            let answers = self.together(&asks, |&(start, limit)| batch(start, limit));
            for (&(start, _), answer) in asks.iter().zip(answers) {
                let answer = answer?.items;
                read += answer.len();
                batches += 1;
                hits.extend(kept(start, answer));
            }
        }
        // The next page starts at the first match this one has no room for.
        let next = match hits.get(q.size as usize) {
            Some(&(place, _)) => Some(place),
            None => (!keep.is_empty() && at < total).then_some(at),
        };
        let mut items: Vec<BaseItemDto> = hits.into_iter().take(q.size as usize).map(|(_, it)| it).collect();
        if !keep.is_empty() && !items.is_empty() {
            let order: Vec<String> = items.into_iter().map(|it| it.id).collect();
            items = self.items(shown(Q::new("/Items").s("Ids", &order.join(","))))?.items;
            items.sort_by_key(|it| order.iter().position(|id| *id == it.id));
        }
        // Dev builds log a listing's first page and what it answered, so a device test can replay
        // the very request (`userId` is added by `items`) and compare. Ids only: the tags' names
        // are logged as digests, and the request without its terms that carry a name. A read that
        // drops items says how much it took.
        #[cfg(feature = "devtriggers")]
        {
            if q.start == 0 {
                let tags: Vec<String> = q.filters.iter().filter(|(term, _)| term == "tag")
                    .map(|(_, name)| nj_base::devtrig::digest(name)).collect();
                let tag = if tags.is_empty() { "-".to_string() } else { tags.join(",") };
                let asked = b.clone().i("StartIndex", q.start).i("Limit", q.size).build();
                let (path, query) = asked.split_once('?').unwrap_or((asked.as_str(), ""));
                let query: Vec<&str> = query.split('&')
                    .filter(|part| !part.starts_with("Tags=") && !part.starts_with("Genres=")).collect();
                let first: Vec<&str> = items.iter().take(3).map(|item| item.id.as_str()).collect();
                nj_base::eventlog::log(&format!("libquery: {path}?{} tag={tag} total={total} first={}",
                    query.join("&"), first.join(",")));
            }
            if !keep.is_empty() {
                nj_base::eventlog::log(&format!(
                    "libread: from={} batches={batches} read={read} kept={} of={total} next={} ms={}",
                    q.start, items.len(), next.unwrap_or(-1), began.elapsed().as_millis()));
            }
        }
        #[cfg(not(feature = "devtriggers"))]
        let _ = batches;
        Some(JfPage { items, total, start: q.start, next, meta: q.include_meta.then(|| sort_menu(jf_type)), item_types: jf_type })
    }

    /// One page of the library's top folder as it is on disk ([`SectionQuery::folders`]): its
    /// direct children, sub-folders first and then by name, under the one sort a folder listing
    /// offers. Filters and `keep` do not apply to it.
    fn folder_page(&self, section_guid: &str, q: &SectionQuery) -> Option<JfPage> {
        let desc = q.sort.split(',').next().is_some_and(|first| first.ends_with(":desc"));
        let r = self.items(folder_query(section_guid, desc)
            .s("Fields", &format!("{GRID_FIELDS},SortName"))
            .s("ImageTypeLimit", "1")
            .s("EnableImageTypes", "Primary,Backdrop,Logo,Thumb")
            .b("EnableTotalRecordCount", true).i("StartIndex", q.start).i("Limit", q.size))?;
        let meta = q.include_meta.then(|| Meta { types: vec![MetaType { active: 1, sort: vec![sort_option("titleSort", "Title", "asc")] }] });
        Some(JfPage { total: r.total_record_count, items: r.items, start: q.start, next: None, meta, item_types: FOLDER_ITEM_TYPES })
    }

    /// Ask for every one of `asks` at once and return the answers in their order.
    fn together<A: Sync, T: Send>(&self, asks: &[A], ask: impl Fn(&A) -> T + Sync) -> Vec<T> {
        let Some((first, others)) = asks.split_first() else { return Vec::new() };
        std::thread::scope(|s| {
            let ask = &ask;
            let others: Vec<_> = others.iter()
                .map(|other| nj_base::task::beside(s, "items", move || ask(other))).collect();
            let first = ask(first);
            std::iter::once(first).chain(others.into_iter().map(nj_base::task::Beside::finish)).collect()
        })
    }

    /// How many titles of the library each filter term alone lists, a few requests at a time.
    /// `None` when one fails, or once `alive` says nobody wants the answer any more.
    pub fn filter_sizes(&self, section_key: i64, terms: &[(String, String)], alive: &dyn Fn() -> bool) -> Option<Vec<i64>> {
        let section_guid = ids::guid_of(section_key)?;
        let jf_type = self.section_type(&section_guid, &[])?;
        let mut sizes = Vec::with_capacity(terms.len());
        for wave in terms.chunks(COUNT_REQUESTS) {
            if !alive() {
                return None;
            }
            for answer in self.together(wave, |term| self.items(in_listing(Q::new("/Items")
                .s("IncludeItemTypes", jf_type).b("Recursive", true).i("Limit", 0),
                &section_guid, jf_type, std::slice::from_ref(term)))) {
                sizes.push(answer?.total_record_count);
            }
        }
        Some(sizes)
    }

    /// How many titles of a listing sort before `letter`: where the letter starts in title order.
    /// `jf_type` and `filters` are the listing's own, or this would be a place in another list.
    ///
    /// Jellyfin 10.11.0–10.11.2 also compare `NameLessThan` with the name's first character, so
    /// the jump lands short or long there; before 10.11.3 the value is not lowercased for us.
    pub fn count_before(&self, section_key: i64, jf_type: &str, filters: &[(String, String)], letter: char) -> Option<i64> {
        let b = Q::new("/Items")
            .s("IncludeItemTypes", jf_type)
            .b("Recursive", true)
            .s("NameLessThan", &letter.to_ascii_lowercase().to_string())
            .b("EnableImages", false)
            .b("EnableUserData", false)
            .i("Limit", 0);
        let b = in_listing(b, &ids::guid_of(section_key)?, jf_type, filters);
        self.items(b).map(|r| r.total_record_count)
    }

    pub fn section_directory(&self, section_key: i64, directory: &str, metadata_type: Option<i64>) -> Option<MediaContainer> {
        let section_guid = ids::guid_of(section_key)?;
        let jf_type = match metadata_type.and_then(convert::jf_type_of_number) {
            Some(jf_type) => jf_type,
            None => self.section_type(&section_guid, &[])?,
        };
        let rows: Vec<LibrarySection> = match directory {
            "genre" => {
                let f: QueryFilters = self.get(&Q::new("/Items/Filters2")
                    .s("userId", &self.user_id()?)
                    .s("ParentId", &section_guid)
                    .s("IncludeItemTypes", jf_type)
                    .build())?;
                genre_values(&f)
            }
            "tag" => {
                // Not `Filters2`: 10.10, 10.11 and 12.0 leave its `Tags` empty.
                let f: QueryFiltersLegacy = self.get(&Q::new("/Items/Filters")
                    .s("userId", &self.user_id()?)
                    .s("ParentId", &section_guid)
                    .s("IncludeItemTypes", jf_type)
                    .build())?;
                tag_values(&f)
            }
            _ => Vec::new(),
        };
        #[cfg(feature = "devtriggers")]
        if matches!(directory, "genre" | "tag") {
            nj_base::eventlog::log(&format!("libvalues: {directory} n={}", rows.len()));
        }
        Some(MediaContainer { size: rows.len() as i64, directory: rows, ..Default::default() })
    }

    /// The full item, with its markers (MediaSegments) and — for a show — the next episode.
    pub fn metadata(&self, rk: &str) -> Option<Metadata> {
        let guid = self.guid(rk)?;
        let uid = self.user_id()?;
        let it: BaseItemDto = self.get(&Q::new(format!("/Items/{guid}")).s("userId", &uid).build())?;
        let mut m = convert::item(&it, 0);
        if matches!(it.kind.as_str(), "Movie" | "Episode" | "Video") {
            if let Some(segs) = self.get::<QueryResult<MediaSegmentDto>>(&format!("/MediaSegments/{guid}")) {
                m.marker = convert::markers(&segs.items, m.duration);
            }
        }
        if it.kind == "Series" {
            if let Some(next) = self.items(Q::new("/Shows/NextUp").s("SeriesId", &guid).i("Limit", 1)
                .s("Fields", PLAYABLE_FIELDS).b("EnableResumable", true))
                .and_then(|r| r.items.into_iter().next())
            {
                m.on_deck = Some(crate::catalog::OnDeckHub { metadata: Some(Box::new(convert::item(&next, 0))) });
            }
        }
        Some(m)
    }

    pub fn extras(&self, rk: &str) -> Option<MediaContainer> {
        let guid = self.guid(rk)?;
        let uid = self.user_id()?;
        let rows: Vec<BaseItemDto> = self.get(&Q::new(format!("/Items/{guid}/SpecialFeatures")).s("userId", &uid).build())?;
        let mut items: Vec<Metadata> = rows.iter().map(|i| convert::item(i, 0)).collect();
        // A local trailer is listed separately from special features on Jellyfin.
        if let Some(trailers) = self.get::<Vec<BaseItemDto>>(&Q::new(format!("/Items/{guid}/LocalTrailers")).s("userId", &uid).build()) {
            for t in &trailers {
                let mut m = convert::item(t, 0);
                m.kind = "clip".into();
                m.subtype = "trailer".into();
                m.extra_type = 1;
                items.insert(0, m);
            }
        }
        let n = items.len() as i64;
        Some(convert::container(items, n, 0))
    }

    pub fn metadata_many(&self, rks: &[&str]) -> Option<MediaContainer> {
        let guids: Vec<String> = rks.iter().filter_map(|rk| self.guid(rk)).collect();
        if guids.is_empty() {
            return Some(MediaContainer::default());
        }
        let r = self.items(Q::new("/Items").s("Ids", &guids.join(",")).s("Fields", "People"))?;
        // request order, as PMS answers
        let mut rows: Vec<Metadata> = Vec::with_capacity(r.items.len());
        for g in &guids {
            if let Some(it) = r.items.iter().find(|i| ids::normalize(&i.id) == *g) {
                rows.push(convert::item(it, 0));
            }
        }
        let n = rows.len() as i64;
        Some(convert::container(rows, n, 0))
    }

    pub fn children(&self, rk: &str) -> Option<MediaContainer> {
        let guid = self.guid(rk)?;
        let uid = self.user_id()?;
        let it: BaseItemDto = self.get(&Q::new(format!("/Items/{guid}")).s("userId", &uid).s("Fields", "ChildCount").build())?;
        let q = match it.kind.as_str() {
            "Series" => Q::new(format!("/Shows/{guid}/Seasons")).s("Fields", LIST_FIELDS),
            "Season" => Q::new(format!("/Shows/{}/Episodes", ids::normalize(it.series_id.as_deref().unwrap_or(""))))
                .s("SeasonId", &guid).s("Fields", PLAYABLE_FIELDS),
            _ => Q::new("/Items").s("ParentId", &guid).s("Fields", LIST_FIELDS).s("SortBy", "SortName"),
        };
        self.items_container(q.s("ImageTypeLimit", "1").s("EnableImageTypes", "Primary,Backdrop,Logo,Thumb"), 0)
    }

    pub fn all_leaves(&self, rk: &str) -> Option<MediaContainer> {
        let guid = self.guid(rk)?;
        self.items_container(Q::new(format!("/Shows/{guid}/Episodes")).s("Fields", PLAYABLE_FIELDS), 0)
    }

    /// "More Like This": `/Items/{id}/Similar`.
    pub fn similar_items(&self, rk: &str) -> Option<Vec<BaseItemDto>> {
        let guid = self.guid(rk)?;
        Some(self.items(Q::new(format!("/Items/{guid}/Similar")).i("Limit", 20).s("Fields", LIST_FIELDS))?.items)
    }

    /// A person's filmography: every movie and series they are credited in, newest first.
    pub fn person_items(&self, person_id: &str) -> Option<Vec<BaseItemDto>> {
        let guid = if person_id.bytes().all(|b| b.is_ascii_digit()) {
            self.guid(person_id)?
        } else {
            ids::normalize(person_id)
        };
        Some(self.items(Q::new("/Items").s("PersonIds", &guid).b("Recursive", true)
            .s("IncludeItemTypes", "Movie,Series").s("SortBy", "PremiereDate,SortName")
            .s("SortOrder", "Descending").s("Fields", LIST_FIELDS))?.items)
    }

    /// What the server knows about the person item `guid`: `GET /Items/{id}`, on which the server
    /// also fetches metadata it is missing. `None` = the request failed; a person the server knows
    /// nothing about, or refuses (401, 403, 404), is an all-empty [`PersonProfile`].
    pub fn person_profile(&self, guid: &str) -> Option<PersonProfile> {
        let path = Q::new(format!("/Items/{}", ids::normalize(guid))).s("userId", &self.user_id()?).build();
        let (status, item) = self.get_status::<BaseItemDto>(&path);
        if matches!(status, Some(401 | 403 | 404)) {
            return Some(PersonProfile::default());
        }
        let item = item?;
        Some(PersonProfile {
            bio: item.overview.unwrap_or_default(),
            born: item.premiere_date.as_deref().map(convert::day).unwrap_or_default(),
            died: item.end_date.as_deref().map(convert::day).unwrap_or_default(),
            birthplace: item.production_locations.into_iter().next().unwrap_or_default(),
        })
    }

    /// `find_by_guid`: does this server hold the item a portable guid names (`imdb://tt…`)?
    pub fn find_by_guid(&self, guid: &str) -> Option<MediaContainer> {
        let (scheme, id) = guid.split_once("://")?;
        if scheme == "jellyfin" {
            let q = Q::new("/Items").s("Ids", id).s("Fields", PLAYABLE_FIELDS);
            return self.items_container(q, 0);
        }
        let flag = match scheme { "imdb" => "HasImdbId", "tmdb" => "HasTmdbId", "tvdb" => "HasTvdbId", _ => return None };
        // `AnyProviderIdEquals` is the provider-id filter; servers that ignore it answer the
        // provider-id-bearing set, so the result is filtered here too.
        let r = self.items(Q::new("/Items").b("Recursive", true).b(flag, true)
            .s("AnyProviderIdEquals", &format!("{}.{id}", provider_key(scheme)))
            .s("IncludeItemTypes", "Movie,Series,Episode").s("Fields", PLAYABLE_FIELDS).i("Limit", 10))?;
        let key = provider_key(scheme);
        let rows: Vec<Metadata> = r.items.iter()
            .filter(|i| i.provider_ids.get(key).is_some_and(|v| v == id))
            .map(|i| convert::item(i, 0)).collect();
        let n = rows.len() as i64;
        Some(convert::container(rows, n, 0))
    }

    // ---- user data ------------------------------------------------------------------------

    pub fn scrobble(&self, rk: &str) -> bool {
        let (Some(guid), Some(uid)) = (self.guid(rk), self.user_id()) else { return false };
        self.ok(&Q::new(format!("/UserPlayedItems/{guid}")).s("userId", &uid).build(), Method::Post, None)
    }

    pub fn unscrobble(&self, rk: &str) -> bool {
        let (Some(guid), Some(uid)) = (self.guid(rk), self.user_id()) else { return false };
        self.ok(&Q::new(format!("/UserPlayedItems/{guid}")).s("userId", &uid).build(), Method::Delete, None)
    }

    /// **Remove from Continue Watching.** Jellyfin has no hide flag, and clearing the resume point
    /// does not do it either: the episode moves to Next Up, which lists the next unwatched episode
    /// of any series with recent activity. So the card is hidden on this television only
    /// ([`super::store::DeckHide`]): the series for an episode, the item otherwise. Nothing is
    /// written to the server, so every resume point and the viewing history stay as they were, and
    /// the card comes back once the item or series is played again
    /// ([`Self::continue_watching_items`]). A removal is not seen by other devices.
    pub fn remove_from_continue_watching(&self, rk: &str) -> bool {
        let (Some(guid), Some(uid)) = (self.guid(rk), self.user_id()) else { return false };
        let Some(item) = self.items(Q::new("/Items").s("Ids", &guid).s("Fields", "")).and_then(|r| r.items.into_iter().next()) else {
            return false;
        };
        let series_last = item.series_id.as_deref().and_then(|s| self.series_last_played(&ids::normalize(s)));
        let server = self.origin().server_url();
        if !super::store::hide_on_deck(&server, &uid, deck_hide(&item, series_last)) {
            return false;
        }
        persist_roster();
        true
    }

    /// The newest `LastPlayedDate` among the episodes of `series` (never-played ones sort last).
    fn series_last_played(&self, series: &str) -> Option<String> {
        let r = self.items(Q::new("/Items").s("ParentId", series).b("Recursive", true).s("IncludeItemTypes", "Episode")
            .s("SortBy", "DatePlayed").s("SortOrder", "Descending").i("Limit", 1).s("Fields", "").b("EnableImages", false))?;
        r.items.into_iter().next()?.user_data?.last_played_date
    }

    /// Drop the cards this user removed on this television, unless the item or its series was
    /// played since; a removal that activity outdated is forgotten.
    fn without_hidden(&self, rows: Vec<BaseItemDto>) -> Vec<BaseItemDto> {
        let Some(uid) = self.user_id() else { return rows };
        let server = self.origin().server_url();
        let hidden = super::store::deck_hidden(&server, &uid);
        if hidden.is_empty() {
            return rows;
        }
        let mut forgot = false;
        let rows = rows.into_iter().filter(|it| {
            let series = it.series_id.as_deref().map(ids::normalize);
            let key = series.clone().unwrap_or_else(|| ids::normalize(&it.id));
            let Some(h) = hidden.iter().find(|h| h.key == key) else { return true };
            let last = match &series {
                Some(s) => self.series_last_played(s),
                None => it.user_data.as_ref().and_then(|u| u.last_played_date.clone()),
            };
            if last.is_some_and(|l| played_after(&l, &h.seen)) {
                forgot |= super::store::unhide_on_deck(&server, &uid, &key);
                return true;
            }
            false
        }).collect();
        if forgot {
            persist_roster();
        }
        rows
    }

    // ---- shelves ---------------------------------------------------------------------------

    /// Home's library shelves: one "Recently Added" per library (`/Items/Latest`, grouped), in
    /// the user's view order. An empty shelf is dropped, one whose request failed is not.
    pub fn home_shelves(&self, count: i64) -> Option<Vec<JfShelf>> {
        let uid = self.user_id()?;
        let views: QueryResult<BaseItemDto> = self.get(&Q::new("/UserViews").s("userId", &uid).build())?;
        // One `/Items/Latest` per library, asked together; the shelves keep the libraries' order.
        let (latest, channels) = std::thread::scope(|s| {
            // The Live TV channels, asked beside the libraries: with what is on now, in the
            // server's channel order. A server without Live TV answers with none (or an error),
            // and Home simply has no On Now shelf.
            let channels = nj_base::task::beside(s, "home-livetv", || -> Option<QueryResult<BaseItemDto>> {
                self.get(&Q::new("/LiveTv/Channels").s("userId", &uid).b("AddCurrentProgram", true)
                    .i("Limit", count).b("EnableUserData", false).s("ImageTypeLimit", "1")
                    .s("EnableImageTypes", "Primary").build())
            });
            let asks: Vec<_> = views.items.iter().filter_map(|v| {
                let sec = convert::section(v)?;
                let parent = ids::normalize(&v.id);
                let uid = uid.as_str();
                Some((sec, nj_base::task::beside(s, "home-latest", move || -> Option<Vec<BaseItemDto>> {
                    self.get(&Q::new("/Items/Latest").s("userId", uid)
                        .s("ParentId", &parent).i("Limit", count).b("GroupItems", true)
                        .s("Fields", LIST_FIELDS).s("ImageTypeLimit", "1")
                        .s("EnableImageTypes", "Primary,Backdrop,Logo,Thumb").build())
                })))
            }).collect();
            (asks.into_iter().map(|(sec, ask)| (sec, ask.finish())).collect::<Vec<_>>(), channels.finish())
        });
        // On Now leads the shelves: it is what is on now, and the libraries' newest are still there
        // below it.
        let mut out: Vec<JfShelf> = match channels {
            Some(channels) => live_shelf(channels.items).into_iter().collect(),
            None => vec![JfShelf { identifier: LIVE_SHELF.into(), ..Default::default() }],
        };
        for (sec, latest) in latest {
            let section: i64 = sec.key.parse().unwrap_or(0);
            let (identifier, type_num) = match sec.kind.as_str() {
                "show" => ("home.television.recent", 2),
                _ => ("home.movies.recent", 1),
            };
            if latest.as_ref().is_none_or(|items| !items.is_empty()) {
                out.push(JfShelf {
                    identifier: identifier.into(),
                    title: format!("Recently Added in {}", sec.title),
                    key: format!("/hubs/home/recentlyAdded?type={type_num}&sectionID={section}"),
                    section,
                    library: sec.title,
                    items: latest,
                });
            }
        }
        Some(out)
    }

    /// What the viewer's whole library looks like right now: its size and its newest item, the two
    /// facts a change moves (`stores::library_poll`). No images, no user data: this runs on a timer.
    pub fn library_signature(&self) -> Option<(i64, String)> {
        let r = self.items(Q::new("/Items").b("Recursive", true).s("IncludeItemTypes", "Movie,Series,Episode")
            .s("SortBy", "DateCreated").s("SortOrder", "Descending").i("Limit", 1)
            .b("EnableTotalRecordCount", true).b("EnableImages", false).b("EnableUserData", false))?;
        Some((r.total_record_count, r.items.first().map(|i| ids::normalize(&i.id)).unwrap_or_default()))
    }

    /// One library's shelves: Continue Watching (`/UserItems/Resume`), Next Up for TV
    /// (`/Shows/NextUp`) and Recently Added (`/Items/Latest`). An empty shelf is dropped, one whose
    /// request failed is not; `None` when all of them failed, or the library's type could not be read.
    pub fn library_shelves(&self, section_key: i64, count: i64) -> Option<Vec<JfShelf>> {
        let guid = ids::guid_of(section_key)?;
        let uid = self.user_id()?;
        let tv = self.view(&guid)?.is_some_and(|v| v.collection_type.as_deref() == Some("tvshows"));
        let family = if tv { "tv" } else { "movie" };
        let shelf = |identifier: String, title: &str, key: String, items: Option<Vec<BaseItemDto>>| JfShelf {
            identifier, title: title.into(), key, section: section_key, library: String::new(), items,
        };
        let mut out = Vec::new();
        let resume = self.items(Q::new("/UserItems/Resume").s("ParentId", &guid).i("Limit", count)
            .s("Fields", PLAYABLE_FIELDS).s("MediaTypes", "Video"));
        out.push(shelf(format!("{family}.inprogress.{section_key}"), "Continue Watching",
            format!("/hubs/sections/{section_key}/continueWatching/items"), resume.map(|r| r.items)));
        if tv {
            let next = self.items(Q::new("/Shows/NextUp").s("ParentId", &guid).i("Limit", count).s("Fields", PLAYABLE_FIELDS));
            out.push(shelf(format!("tv.ondeck.{section_key}"), "Next Up", String::new(), next.map(|r| r.items)));
        }
        let latest: Option<Vec<BaseItemDto>> = self.get(&Q::new("/Items/Latest").s("userId", &uid)
            .s("ParentId", &guid).i("Limit", count).b("GroupItems", true).s("Fields", LIST_FIELDS).build());
        out.push(shelf(format!("{family}.recentlyadded.{section_key}"), "Recently Added", String::new(), latest));
        if out.iter().all(|s| s.items.is_none()) {
            return None;
        }
        out.retain(|s| s.items.as_ref().is_none_or(|items| !items.is_empty()));
        Some(out)
    }

    /// Continue Watching: in-progress items (newest first) followed by the Next Up episode of each
    /// series that has none in progress. The flag is false when Next Up did not answer, so its
    /// episodes are missing from the rows.
    pub fn continue_watching_items(&self, count: i64) -> Option<(Vec<BaseItemDto>, bool)> {
        let resume = self.items(Q::new("/UserItems/Resume").i("Limit", count).s("Fields", PLAYABLE_FIELDS)
            .s("MediaTypes", "Video").s("ImageTypeLimit", "1").s("EnableImageTypes", "Primary,Backdrop,Logo,Thumb"))?;
        let next = self.items(Q::new("/Shows/NextUp").i("Limit", count).s("Fields", PLAYABLE_FIELDS)
            .b("EnableResumable", false).b("EnableRewatching", false));
        let whole = next.is_some();
        let in_progress_series: std::collections::HashSet<String> = resume.items.iter()
            .filter_map(|i| i.series_id.as_deref().map(ids::normalize)).collect();
        let mut rows = self.without_hidden(resume.items);
        for it in self.without_hidden(next.unwrap_or_default().items) {
            if rows.len() as i64 >= count {
                break;
            }
            if it.series_id.as_deref().map(ids::normalize).is_some_and(|s| in_progress_series.contains(&s)) {
                continue;
            }
            rows.push(it);
        }
        Some((rows, whole))
    }

    // ---- search ---------------------------------------------------------------------------

    /// Titles matching `query`, grouped Movies / Shows / Episodes / Collections, and the people
    /// whose name matches it.
    pub fn search_results(&self, query: &str, limit: i64) -> Option<JfSearch> {
        let limit = if limit > 0 { limit } else { 10 };
        let r = self.items(Q::new("/Items").s("searchTerm", query).b("Recursive", true)
            .s("IncludeItemTypes", "Movie,Series,Episode,BoxSet").i("Limit", limit * 4)
            .s("Fields", LIST_FIELDS))?;
        let mut groups: Vec<(&'static str, Vec<BaseItemDto>)> =
            SEARCH_GROUPS.iter().map(|(t, _, _)| (*t, Vec::new())).collect();
        for it in r.items {
            if let Some((_, rows)) = groups.iter_mut().find(|(t, rows)| *t == it.kind && (rows.len() as i64) < limit) {
                rows.push(it);
            }
        }
        let people: Option<QueryResult<BaseItemDto>> = self.get(&Q::new("/Persons").s("searchTerm", query)
            .i("Limit", limit).s("userId", &self.user_id().unwrap_or_default()).build());
        Some(JfSearch { groups, people: people.map(|p| p.items) })
    }

    /// [`Self::search_results`] in the hub shape the person page's identity resolution reads: no answer
    /// without the people, whom it is after.
    pub fn search(&self, query: &str, limit: i64, _section_id: i64) -> Option<MediaContainer> {
        let found = self.search_results(query, limit)?;
        let people = found.people?;
        let mut hubs: Vec<Hub> = found.groups.iter().zip(SEARCH_GROUPS).map(|((_, rows), (_, kind, title))| {
            convert::hub(kind, title, kind, "", rows.iter().map(|i| convert::item(i, 0)).collect())
        }).collect();
        let tags: Vec<Tag> = people.iter().map(person_hit).collect();
        hubs.push(Hub {
            kind: "actor".into(),
            hub_identifier: "actor".into(),
            title: "Cast & Crew".into(),
            size: tags.len() as i64,
            total_size: tags.len() as i64,
            directory: tags,
            ..Default::default()
        });
        Some(MediaContainer { size: hubs.len() as i64, hub: hubs, ..Default::default() })
    }

    // ---- collections ----------------------------------------------------------------------

    /// BoxSets are server-wide on Jellyfin, not per library; the section argument is kept so the
    /// rows can be stamped with the library that asked.
    pub(crate) fn section_collections(&self, section: i64, start: i64, size: i64) -> CollectionOutcome {
        let q = Q::new("/Items").s("IncludeItemTypes", "BoxSet").b("Recursive", true).s("SortBy", "SortName")
            .s("Fields", LIST_FIELDS).b("EnableTotalRecordCount", true).i("StartIndex", start).i("Limit", size);
        self.collection_page(q, section)
    }

    pub(crate) fn collection(&self, rk: &str) -> CollectionOutcome {
        let Some(guid) = self.guid(rk) else { return CollectionOutcome::Missing };
        let Some(uid) = self.user_id() else { return CollectionOutcome::Transport };
        let (st, it) = self.get_status::<BaseItemDto>(&Q::new(format!("/Items/{guid}")).s("userId", &uid).build());
        collection_outcome(st, it.map(|i| convert::container(vec![convert::item(&i, 0)], 1, 0)))
    }

    /// One page of a BoxSet's members.
    pub(crate) fn collection_members(&self, rk: &str, start: i64, size: i64) -> CollectionOutcome<QueryResult<BaseItemDto>> {
        let Some(guid) = self.guid(rk) else { return CollectionOutcome::Missing };
        let mut q = Q::new("/Items").s("ParentId", &guid).s("Fields", LIST_FIELDS)
            .s("SortBy", "PremiereDate,SortName").b("EnableTotalRecordCount", true).i("StartIndex", start);
        if size > 0 {
            q = q.i("Limit", size);
        }
        self.collection_query(q)
    }

    /// One page of a folder's direct children as they are on disk — the folder page's listing, the
    /// same question [`Self::section_page`] asks of a library's top folder.
    pub(crate) fn folder_children(&self, rk: &str, start: i64, size: i64) -> CollectionOutcome<QueryResult<BaseItemDto>> {
        let Some(guid) = self.guid(rk) else { return CollectionOutcome::Missing };
        self.collection_query(folder_query(&guid, false).s("Fields", LIST_FIELDS)
            .b("EnableTotalRecordCount", true).i("StartIndex", start).i("Limit", size))
    }

    /// The BoxSets the item itself was added to, by name (`/Items/{id}/Collections`). The server
    /// leaves out those the user may not see, and an episode is not in its series' ones. Jellyfin
    /// 12 added the route; an older server answers `Missing`.
    pub(crate) fn collections_of(&self, rk: &str) -> CollectionOutcome<QueryResult<BaseItemDto>> {
        let Some(guid) = self.guid(rk) else { return CollectionOutcome::Missing };
        self.collection_query(Q::new(format!("/Items/{guid}/Collections")).s("Fields", "SortName"))
    }

    fn collection_query(&self, q: Q) -> CollectionOutcome<QueryResult<BaseItemDto>> {
        let q = match self.user_id() {
            Some(uid) => q.s("userId", &uid),
            None => return CollectionOutcome::Transport,
        };
        let (st, r) = self.get_status::<QueryResult<BaseItemDto>>(&q.build());
        collection_outcome(st, r)
    }

    fn collection_page(&self, q: Q, section: i64) -> CollectionOutcome {
        match self.collection_query(q) {
            CollectionOutcome::Ok(r) => {
                let rows = r.items.iter().map(|i| convert::item(i, section)).collect();
                CollectionOutcome::Ok(convert::container(rows, r.total_record_count, r.start_index))
            }
            CollectionOutcome::Denied => CollectionOutcome::Denied,
            CollectionOutcome::Missing => CollectionOutcome::Missing,
            CollectionOutcome::Transport => CollectionOutcome::Transport,
        }
    }

    // ---- subtitles ------------------------------------------------------------------------

    /// An external subtitle stream (the key [`convert::stream`] built) as UTF-8 text; ASS/SSA keep
    /// their own format, everything else is asked for as SubRip.
    pub fn sidecar_subtitle(&self, key: &str, codec: &str) -> Option<Vec<u8>> {
        if !key.starts_with("/Videos/") || !key.contains("/Subtitles/") {
            return None;
        }
        let path = if codec.eq_ignore_ascii_case("ass") || codec.eq_ignore_ascii_case("ssa") {
            key.to_string()
        } else {
            match key.rsplit_once("/Stream.") {
                Some((head, _)) => format!("{head}/Stream.srt"),
                None => key.to_string(),
            }
        };
        let r = self.c.jf_get_file(&path, &[crate::http::ACCEPT_JSON, &self.auth_header()])?;
        (r.ok() && !r.body.is_empty() && r.body.len() <= crate::catalog::SIDECAR_MAX_BYTES).then_some(r.body)
    }
}

/// A person search hit as the search shelf's tag row.
fn person_hit(p: &BaseItemDto) -> Tag {
    Tag {
        tag: p.name.clone(),
        id: ids::intern(&p.id),
        tag_key: ids::normalize(&p.id),
        thumb: super::images::person_thumb(p),
        ..Default::default()
    }
}

fn collection_outcome<T>(status: Option<i32>, page: Option<T>) -> CollectionOutcome<T> {
    match (status, page) {
        (Some(401 | 403), _) => CollectionOutcome::Denied,
        (Some(404), _) => CollectionOutcome::Missing,
        (Some(200..=299), Some(p)) => CollectionOutcome::Ok(p),
        _ => CollectionOutcome::Transport,
    }
}

/// One value-filter menu row of `kind`.
fn value_row(kind: &str, key: String, title: &str) -> LibrarySection {
    LibrarySection { key, kind: kind.into(), title: title.into(), size: 0, ..Default::default() }
}

/// The genre menu's rows, keyed by each genre's interned item id (`GenreIds=`).
fn genre_values(f: &QueryFilters) -> Vec<LibrarySection> {
    f.genres.iter().map(|g| value_row("genre", ids::intern(&g.id).to_string(), &g.name)).collect()
}

/// The tag menu's rows, keyed by name: the listing filters by `Tags=<name>`.
fn tag_values(f: &QueryFiltersLegacy) -> Vec<LibrarySection> {
    f.tags.iter().map(|t| value_row("tag", t.clone(), t)).collect()
}

/// A folder's direct children, of the kinds a folder listing shows, sub-folders first and each
/// group by name — Z to A when `desc`, folders still first. `Recursive=false` is said, not left
/// out: Jellyfin 12 takes a library asked for `IncludeItemTypes` as recursive when it is missing.
fn folder_query(parent_guid: &str, desc: bool) -> Q {
    Q::new("/Items").s("ParentId", parent_guid).s("IncludeItemTypes", FOLDER_ITEM_TYPES)
        .b("Recursive", false).s("SortBy", "IsFolder,SortName").s("SortOrder", if desc { "Ascending,Descending" } else { "Ascending,Ascending" })
}

/// The library and filters a listing is under. The grid's page and a letter's count both pass
/// through here, so they cannot count different things.
fn in_listing(b: Q, section_guid: &str, jf_type: &str, filters: &[(String, String)]) -> Q {
    // Collections are server-wide, not under a library.
    let b = if jf_type == "BoxSet" { b } else { b.s("ParentId", section_guid) };
    with_listing_filters(b, filters)
}

/// A listing's filter terms (`SecState::query_filters`), as Jellyfin says them.
///
/// Several values under one term are alternatives; `genre` and `genreName` are two terms, so a title
/// must match both.
fn with_listing_filters(mut b: Q, filters: &[(String, String)]) -> Q {
    let (mut genre_ids, mut genre_names, mut tags) = (Vec::new(), Vec::new(), Vec::new());
    for (k, v) in filters {
        match k.as_str() {
            "unwatched" | "unwatchedLeaves" if v == "1" => b = b.s("Filters", "IsUnplayed"),
            "genre" => match v.parse::<i64>().ok().and_then(ids::guid_of) {
                Some(g) => genre_ids.push(g),
                None => genre_names.push(v.as_str()),
            },
            "genreName" => genre_names.push(v),
            // A tag has no id: Jellyfin filters by the name itself.
            "tag" => tags.push(v.as_str()),
            "firstCharacter" => b = b.s("NameStartsWith", v),
            _ => {}
        }
    }
    b.s("GenreIds", &genre_ids.join(",")).s("Genres", &genre_names.join("|")).s("Tags", &tags.join("|"))
}

fn provider_key(scheme: &str) -> &'static str {
    match scheme {
        "imdb" => "Imdb",
        "tmdb" => "Tmdb",
        _ => "Tvdb",
    }
}

pub(super) fn parse<T: DeserializeOwned>(path: &str, body: &[u8]) -> Option<T> {
    match crate::http::compression::parse::<T>(body) {
        Ok(v) => Some(v),
        Err(e) => {
            nj_base::eventlog::log(&format!(
                "jf: GET {} answered {} bytes that will not parse — {}",
                path.split('?').next().unwrap_or(path),
                body.len(),
                crate::http::json_fault(&e)
            ));
            None
        }
    }
}

/// What a Remove from Continue Watching keeps for `item`: its series for an episode, the item
/// otherwise, with the newest `LastPlayedDate` the server had. For an episode that is the series'
/// (`series_last`) or, when that could not be read, the episode's own, so a failed lookup never
/// keeps an empty date that the next refresh would take as "played since".
fn deck_hide(item: &BaseItemDto, series_last: Option<String>) -> super::store::DeckHide {
    let own = item.user_data.as_ref().and_then(|u| u.last_played_date.clone());
    match item.series_id.as_deref() {
        Some(series) => super::store::DeckHide {
            key: ids::normalize(series),
            seen: series_last.into_iter().chain(own).max_by(|a, b| a.get(..19).cmp(&b.get(..19))).unwrap_or_default(),
        },
        None => super::store::DeckHide { key: ids::normalize(&item.id), seen: own.unwrap_or_default() },
    }
}

/// Save the Jellyfin roster on the storage worker, reading it when the write runs so that writes
/// queued close together cannot land an older snapshot last.
fn persist_roster() {
    let _ = nj_base::storage_worker::submit_retained(|| super::store::persist(&super::store::roster()));
}

/// Whether `last` is newer than `seen`; both are the server's ISO-8601 UTC dates, compared to the
/// second because Jellyfin writes a varying number of fraction digits.
fn played_after(last: &str, seen: &str) -> bool {
    let sec = |d: &str| d.get(..19).unwrap_or(d).to_owned();
    sec(last) > sec(seen)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server with Live TV channels gets an On Now shelf of them; one with none (Live TV off,
    /// no tuner, or a user it is not enabled for) gets no shelf at all.
    #[test]
    fn channels_make_an_on_now_shelf_and_none_make_nothing() {
        assert!(live_shelf(Vec::new()).is_none());
        let ch: BaseItemDto = serde_json::from_str(
            r#"{"Id":"0123456789abcdef0123456789abcdef","Name":"NJ Test One","Type":"TvChannel"}"#,
        ).expect("fixture parses");
        let shelf = live_shelf(vec![ch]).expect("a shelf");
        assert_eq!(shelf.identifier, LIVE_SHELF);
        assert_eq!(shelf.title, "On Now");
        assert_eq!((shelf.items.as_ref().map(Vec::len), shelf.section), (Some(1), 0));
    }

    fn deck_item(id: &str, series: Option<&str>, last: Option<&str>) -> BaseItemDto {
        BaseItemDto {
            id: id.into(),
            series_id: series.map(Into::into),
            user_data: Some(super::super::models::UserItemData { last_played_date: last.map(Into::into), ..Default::default() }),
            ..Default::default()
        }
    }

    #[test]
    fn removing_an_episode_hides_its_series_at_the_newest_date_the_server_had() {
        let ep = deck_item("e1", Some("S1"), Some("2026-11-20T10:00:00.1Z"));
        let h = deck_hide(&ep, Some("2026-11-22T08:00:00.5Z".into()));
        assert_eq!(h.key, ids::normalize("S1"), "an episode is hidden by its series, so Next Up cannot bring it back");
        assert_eq!(h.seen, "2026-11-22T08:00:00.5Z");
    }

    #[test]
    fn a_failed_series_lookup_keeps_the_episodes_own_date_rather_than_none() {
        // An empty `seen` reads as "played since" on the next refresh and brings the card straight
        // back, so the episode's own date is the floor.
        let ep = deck_item("e1", Some("S1"), Some("2026-11-20T10:00:00.1Z"));
        assert_eq!(deck_hide(&ep, None).seen, "2026-11-20T10:00:00.1Z");
        assert!(!played_after("2026-11-20T10:00:00.9Z", &deck_hide(&ep, None).seen));
    }

    #[test]
    fn removing_a_movie_hides_the_movie_at_its_own_date() {
        let h = deck_hide(&deck_item("M1", None, Some("2026-11-23T10:00:00Z")), None);
        assert_eq!((h.key.as_str(), h.seen.as_str()), (ids::normalize("M1").as_str(), "2026-11-23T10:00:00Z"));
    }

    #[test]
    fn played_after_compares_server_dates_to_the_second() {
        assert!(played_after("2026-11-24T12:52:47.1Z", "2026-11-24T12:52:46.9433933Z"));
        assert!(!played_after("2026-11-24T12:52:46.9Z", "2026-11-24T12:52:46.1234567Z"), "same second is not newer");
        assert!(!played_after("2026-11-23T21:22:11Z", "2026-11-24T07:42:56Z"));
        assert!(played_after("2026-11-23T21:22:11Z", ""), "a removal that saw no date yields to any play");
    }

    #[test]
    fn plex_sort_expressions_translate_to_items_sorts() {
        assert_eq!(sort_by("titleSort:asc"), ("SortName".to_string(), "Ascending"));
        assert_eq!(sort_by("addedAt:desc"), ("DateCreated,SortName".to_string(), "Descending"));
        assert_eq!(sort_by("showOrder:desc").0, "SeriesSortName,ParentIndexNumber,IndexNumber,SortName");
        assert_eq!(sort_by("random").0, "Random");
        assert_eq!(sort_by("").0, "SortName");
        assert_eq!(sort_by("nonsense:desc"), ("SortName".to_string(), "Descending"));
    }

    #[test]
    fn the_query_builder_encodes_values_and_skips_empty_ones() {
        assert_eq!(Q::new("/Items").s("searchTerm", "tom & jerry").s("ParentId", "").i("Limit", 5).build(),
            "/Items?searchTerm=tom%20%26%20jerry&Limit=5");
        assert_eq!(Q::new("/x?a=1").b("Recursive", true).build(), "/x?a=1&Recursive=true");
    }

    #[test]
    fn every_advertised_sort_is_one_the_translator_knows() {
        for t in ["Movie", "Series", "Episode", "Season"] {
            for s in &sort_menu(t).types[0].sort {
                let (fields, _) = sort_by(&format!("{}:asc", s.key));
                assert!(fields != "SortName" || s.key == "titleSort", "{} unmapped", s.key);
            }
        }
    }

    /// The grid and a letter's count filter by a tag NAME (`Tags=`) beside the genre id, and the
    /// value filters intersect with Unwatched in one request.
    #[test]
    fn listing_filters_send_a_tag_by_name_beside_the_genre() {
        let genre = ids::intern("0123456789abcdef0123456789abcdef");
        let filters = [
            ("unwatched".to_string(), "1".to_string()),
            ("genre".to_string(), genre.to_string()),
            ("tag".to_string(), "Sci Fi & 4K".to_string()),
        ];
        let url = with_listing_filters(Q::new("/Items"), &filters).build();
        assert!(url.contains("Filters=IsUnplayed"), "{url}");
        assert!(url.contains(&format!("GenreIds={}", ids::guid_of(genre).unwrap())), "{url}");
        assert!(url.contains(&format!("Tags={}", crate::catalog::urlenc_str("Sci Fi & 4K"))), "{url}");
        let several = [("genre".to_string(), genre.to_string()), ("genreName".to_string(), "Drama".to_string()),
            ("tag".to_string(), "4K".to_string()), ("tag".to_string(), "HDR".to_string())];
        let url = with_listing_filters(Q::new("/Items"), &several).build();
        assert!(url.contains(&format!("GenreIds={}&Genres=Drama&Tags=4K%7CHDR", ids::guid_of(genre).unwrap())), "{url}");
        let only_tag = with_listing_filters(Q::new("/Items"), &[("tag".into(), "4K".into())]).build();
        assert_eq!(only_tag, "/Items?Tags=4K");
    }

    /// Genres come from `/Items/Filters2`, keyed by interned id; tags from `/Items/Filters`, keyed
    /// by name.
    #[test]
    fn filter_values_key_a_genre_by_id_and_a_tag_by_name() {
        let f: QueryFilters = serde_json::from_str(
            r#"{"Genres":[{"Name":"Drama","Id":"0123456789abcdef0123456789abcdef"}],"Tags":[]}"#,
        ).expect("fixture parses");
        let genres = genre_values(&f);
        assert_eq!(genres.len(), 1);
        assert_eq!(genres[0].key, ids::intern("0123456789abcdef0123456789abcdef").to_string());
        assert_eq!((genres[0].title.as_str(), genres[0].kind.as_str()), ("Drama", "genre"));
        let legacy: QueryFiltersLegacy = serde_json::from_str(
            r#"{"Genres":["Drama"],"Tags":["4K","Marvel"],"OfficialRatings":[],"Years":[2020]}"#,
        ).expect("fixture parses");
        let rows: Vec<_> = tag_values(&legacy).into_iter().map(|t| (t.key, t.title, t.kind)).collect();
        assert_eq!(rows, [("4K".into(), "4K".into(), "tag".into()), ("Marvel".into(), "Marvel".into(), "tag".into())]
            as [(String, String, String); 2]);
    }

    /// One failed side request marks its own part of the answer as unanswered, never as empty; an
    /// empty answer drops its shelf, and only a library whose every request failed has no answer.
    #[test]
    #[cfg(feature = "devtriggers")]
    fn a_failed_side_request_is_told_apart_from_an_empty_shelf() {
        use std::sync::Mutex;
        const VIEW: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        static FAILING: Mutex<Vec<&str>> = Mutex::new(Vec::new());
        fn answer(path: &str) -> String {
            if FAILING.lock().unwrap().iter().any(|part| path.starts_with(part)) {
                return "not json".into();
            }
            let film = r#"{"Id":"cccccccccccccccccccccccccccccccc","Name":"Alpha","Type":"Movie"}"#;
            match path {
                p if p.starts_with("/UserViews") =>
                    format!(r#"{{"Items":[{{"Id":"{VIEW}","Name":"Shows","Type":"CollectionFolder","CollectionType":"tvshows"}}],"TotalRecordCount":1}}"#),
                p if p.starts_with("/Items/Latest") => format!("[{film}]"),
                p if p.starts_with("/Shows/NextUp") => r#"{"Items":[],"TotalRecordCount":0}"#.into(),
                _ => format!(r#"{{"Items":[{film}],"TotalRecordCount":1}}"#),
            }
        }
        let _guard = nj_base::testlock::serial();
        assert!(nj_net::net::global_init());
        let server = crate::catalog::rendezvous_test_support::Rendezvous::start(&[], answer);
        let client = crate::catalog::client_for(server.sid).unwrap();
        let jf = client.jf().expect("a Jellyfin seat");
        // The guide is read by the kept sign-in, and only for the current server.
        let url = client.origin().server_url();
        let _signed_in = crate::jf::preferences::LiveSignInForTest::new(&url, "user-rendezvous");
        let kept = crate::jf::store::current().unwrap();
        crate::jf::store::set_live(Some(crate::jf::store::Stored { token: client.current_token(), ..kept }));
        let before = crate::catalog::current_server();
        assert!(crate::catalog::set_current(server.sid));
        let section = ids::intern(VIEW);
        let fail = |parts: &[&'static str]| *FAILING.lock().unwrap() = parts.to_vec();
        let states = |shelves: Vec<JfShelf>| shelves.into_iter()
            .map(|s| (s.identifier.split('.').nth(1).unwrap().to_owned(), s.items.map(|items| items.len()))).collect::<Vec<_>>();
        let row = |name: &str, items| (name.to_owned(), items);

        fail(&[]);
        assert_eq!(states(jf.home_shelves(12).unwrap()), [row("livetv", Some(1)), row("television", Some(1))]);
        assert_eq!(states(jf.library_shelves(section, 12).unwrap()), [row("inprogress", Some(1)), row("recentlyadded", Some(1))]);
        assert!(jf.continue_watching_items(12).unwrap().1);
        assert!(!crate::jf::livetv::guide(server.sid).unwrap().schedule_missing);

        fail(&["/Items/Latest", "/LiveTv", "/Shows/NextUp"]);
        assert_eq!(states(jf.home_shelves(12).unwrap()), [row("livetv", None), row("television", None)]);
        assert_eq!(states(jf.library_shelves(section, 12).unwrap()),
            [row("inprogress", Some(1)), row("ondeck", None), row("recentlyadded", None)]);
        let (deck, whole) = jf.continue_watching_items(12).unwrap();
        assert_eq!((deck.len(), whole), (1, false));

        fail(&["/LiveTv/Programs"]);
        let guide = crate::jf::livetv::guide(server.sid).unwrap();
        assert_eq!((guide.channels.len(), guide.schedule_missing), (1, true));

        fail(&["/Items/Latest", "/UserItems/Resume", "/Shows/NextUp"]);
        assert!(jf.library_shelves(section, 12).is_none());

        // Without the library's type the shelves would be a film library's, and the grid an empty one.
        let grid = || jf.section_page(&SectionQuery { section_key: section, sort: "", filters: &[], start: 0, size: 60,
            include_meta: false, folders: false }, &[], &|| true).map(|page| page.item_types);
        fail(&[]);
        assert_eq!(grid(), Some("Series"));
        fail(&["/UserViews"]);
        assert!(jf.library_shelves(section, 12).is_none());
        assert_eq!(grid(), None);
        fail(&[]);
        crate::catalog::set_current(before);
    }

    /// **The Folders listing is the library's top folder as it is on disk**: its direct children
    /// (`ParentId` with `Recursive=false`), only the kinds this app can show, sub-folders first and
    /// then by name; a folder is a folder row with its count and its own image, a film a film row;
    /// the only sort it offers is by name. A folder's own page reads its children the same way.
    #[test]
    #[cfg(feature = "devtriggers")]
    fn a_folders_listing_reads_one_level_of_the_disk_folders_first() {
        const VIEW: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        const WESTERN: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        fn answer(path: &str) -> String {
            match path {
                p if p.starts_with("/UserViews") =>
                    format!(r#"{{"Items":[{{"Id":"{VIEW}","Name":"Film","Type":"CollectionFolder","CollectionType":"movies"}}],"TotalRecordCount":1}}"#),
                p if p.starts_with("/Items?") => format!(r#"{{"Items":[
                    {{"Id":"{WESTERN}","Name":"Western","SortName":"western","Type":"Folder","IsFolder":true,"ChildCount":3,"ImageTags":{{"Primary":"wt"}}}},
                    {{"Id":"cccccccccccccccccccccccccccccccc","Name":"Alpha","SortName":"alpha","Type":"Movie","IsFolder":false}}],
                    "TotalRecordCount":2,"StartIndex":0}}"#),
                _ => "{}".into(),
            }
        }
        let _guard = nj_base::testlock::serial();
        assert!(nj_net::net::global_init());
        let server = crate::catalog::rendezvous_test_support::Rendezvous::start(&[], answer);
        let client = crate::catalog::client_for(server.sid).unwrap();
        let jf = client.jf().expect("a Jellyfin seat");
        let section = ids::intern(VIEW);
        let page = jf.section_page(&SectionQuery { section_key: section, sort: "", filters: &[], start: 0, size: 60,
            include_meta: true, folders: true }, &[], &|| true).expect("the folders page");
        let asked = server.seen().into_iter().filter(|p| p.starts_with("/Items?")).collect::<Vec<_>>();
        assert_eq!(asked.len(), 1, "{asked:?}");
        let asked = &asked[0];
        assert!(asked.contains(&format!("ParentId={VIEW}")), "{asked}");
        // Said, not left out: Jellyfin 12 takes a library asked for types as recursive by default.
        assert!(asked.contains("Recursive=false"), "one level, never the whole tree: {asked}");
        assert!(asked.contains("SortBy=IsFolder%2CSortName"), "{asked}");
        assert!(asked.contains("IncludeItemTypes=Folder%2CCollectionFolder%2CMovie%2CSeries%2CSeason%2CEpisode%2CVideo%2CMusicVideo"),
            "only what the app can show, so the server's count is the grid's: {asked}");
        assert_eq!((page.total, page.items.len()), (2, 2));
        let sorts: Vec<&str> = page.meta.as_ref().unwrap().types[0].sort.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(sorts, ["titleSort"], "a folder listing is ordered by name alone");
        // What the tile needs arrives with the page (the row mapping is `jf_row`'s own test).
        let (folder, film) = (&page.items[0], &page.items[1]);
        assert_eq!((folder.kind.as_str(), folder.name.as_str(), folder.is_folder, folder.child_count),
            ("Folder", "Western", true, Some(3)));
        assert!(folder.image_tags.contains_key("Primary"), "a folder with an image of its own wears it");
        assert_eq!((film.kind.as_str(), film.is_folder), ("Movie", false), "a film in the folder is an ordinary film");

        // A sub-folder's page asks the same question of the folder.
        let western = ids::rating_key(WESTERN);
        let children = match jf.folder_children(&western, 0, 60) {
            crate::catalog::collections::CollectionOutcome::Ok(children) => children,
            _ => panic!("the folder's children"),
        };
        assert_eq!(children.items.len(), 2);
        let asked = server.seen().into_iter().filter(|p| p.starts_with("/Items?")).last().unwrap();
        assert!(asked.contains(&format!("ParentId={WESTERN}")) && asked.contains("Recursive=false")
            && asked.contains("SortBy=IsFolder%2CSortName"), "{asked}");
    }
}
