//! **The Jellyfin sign-in this install keeps**: which server, and the access token it minted for
//! this television. Kept inside the session record (`session::set_jellyfin_sign_in`), so on a
//! television it reaches the DB8 helper with the Plex credentials; read once at boot and replaced
//! on every sign-in. Its own file (`paths::jellyfin_candidates`, 0600, the session file's atomic
//! door) is the fallback for a record that cannot take it, and the one earlier builds wrote.
//!
//! The process also holds the live copy ([`current`]), because the account chip and the sign-out
//! path ask "who is signed in" every frame and must not read storage to answer it. Only [`load`]
//! and the memory writers ([`set_live`], [`remember`], [`activate`], [`forget_user`]) change it,
//! so a test that never calls them sees nobody signed in. The storage half ([`persist`],
//! [`erase`]) is IO and belongs on the storage worker.
//!
//! **More than one user**, of one server or of several, can be kept ([`Roster`]): every sign-in this
//! television has made, each with its own token and DeviceId basis, and which of them is
//! active. The record is written so that an OLDER build reading it still finds a sign-in: the
//! active user's own fields stay at the top level, exactly where a version-1 record kept them,
//! and the whole list rides beside them under `users` — a field an older build ignores. A
//! version-1 record reads back as a roster of one.
//!
//! **The server survives a sign-out** ([`RecentServer`]): its address, name and id — never a
//! token or a user — stay behind when the last user signs out, so the sign-in screen can offer
//! it as *Recent*. Only Delete all local data ([`forget_everything`] + [`erase`]) removes it. A
//! record holding nothing else carries no top-level sign-in fields, so no build reads it as one.
use super::auth::SignedIn;
use super::seat::Seat;
use crate::catalog::session::Session;
use crate::catalog::Origin;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

/// The record shape this build writes: version 2 is version 1's fields for the ACTIVE user plus
/// `users`, the whole roster.
const VERSION: u32 = 2;

/// At most this many users are kept. A sign-in past it replaces the user signed in longest ago.
pub const MAX_USERS: usize = 12;

/// At most this many Continue Watching removals are kept per user; past it the oldest goes.
const MAX_DECK_HIDDEN: usize = 32;

/// **One card taken off Continue Watching on this television** — Jellyfin has no hide flag, so the
/// removal is kept here. `key` is the series (for an episode) or the item, normalized; `seen` is
/// the newest `LastPlayedDate` the server had for it when it was removed. Activity newer than that
/// brings the card back, so both sides of the comparison are the server's clock.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckHide {
    pub key: String,
    #[serde(default)]
    pub seen: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stored {
    #[serde(default)]
    pub version: u32,
    /// `Origin::server_url()` of the server — scheme, host and port, and the path its API is
    /// mounted at when it is not the root (`https://host/jellyfin`, issue #52).
    pub server: String,
    pub token: String,
    pub user_id: String,
    #[serde(default)]
    pub user_name: String,
    #[serde(default)]
    pub server_id: String,
    #[serde(default)]
    pub server_name: String,
    #[serde(default)]
    pub server_version: String,
    /// The DeviceId basis the token was minted under ([`Seat::device_user`]). Restored verbatim:
    /// a different basis would present the token from a device the server never issued it to.
    #[serde(default)]
    pub device_user: String,
    /// The user's picture as the server tagged it (`PrimaryImageTag`); `""` when they have none
    /// or a build that did not record it kept them. Not written while empty, so a record with no
    /// picture is byte-for-byte what an earlier build wrote.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image_tag: String,
    /// Cards this user removed from Continue Watching ([`DeckHide`]). Not written while empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deck_hidden: Vec<DeckHide>,
}

impl Stored {
    /// The profile key this user's pins, searches and offsets are filed under.
    pub fn profile_key(&self) -> String {
        crate::catalog::session::jellyfin_profile_key(&super::ids::normalize(&self.user_id))
    }

    pub fn new(origin: &Origin, s: &SignedIn) -> Self {
        Self {
            version: VERSION,
            server: origin.server_url(),
            token: s.token.clone(),
            user_id: s.user_id.clone(),
            user_name: s.user_name.clone(),
            server_id: s.server_id.clone(),
            server_name: s.server_name.clone(),
            server_version: s.server_version.clone(),
            device_user: s.device_user.clone(),
            image_tag: s.image_tag.clone(),
            deck_hidden: Vec::new(),
        }
    }

    /// The user's picture as an artwork path ([`super::images::user_image`]), `""` without one.
    pub fn image(&self) -> String {
        super::images::user_image(&self.user_id, &self.image_tag)
    }

    /// [`Stored::image`] when this user is on the active user's server, else `""`: every picture is
    /// asked of that server, and another one has nobody by this id. Read off the roster rather than
    /// the registry, so it holds before the server is installed at boot.
    pub fn image_here(&self) -> String {
        if current().is_some_and(|active| active.same_server(self)) { self.image() } else { String::new() }
    }

    pub fn origin(&self) -> Option<Origin> {
        Origin::parse_server(&self.server)
    }

    pub fn seat(&self) -> Seat {
        Seat {
            user_id: self.user_id.clone(),
            server_id: super::ids::normalize(&self.server_id),
            server_name: self.server_name.clone(),
            server_version: self.server_version.clone(),
            user_name: self.user_name.clone(),
            device_user: self.device_user.clone(),
        }
    }

    fn usable(&self) -> bool {
        !self.token.is_empty() && self.origin().is_some()
    }

    /// Whether `self` and `other` are the same person on the same server — the roster's identity.
    pub fn same_user(&self, other: &Stored) -> bool {
        self.same_server(other)
            && !self.user_id.is_empty()
            && super::ids::normalize(&self.user_id) == super::ids::normalize(&other.user_id)
    }

    /// Whether both are signed in to one server. It is compared by origin AND by its own id when
    /// both know it, so one server reached at two addresses is still one server.
    pub fn same_server(&self, other: &Stored) -> bool {
        self.server == other.server
            || (!self.server_id.is_empty()
                && !other.server_id.is_empty()
                && super::ids::normalize(&self.server_id) == super::ids::normalize(&other.server_id))
    }
}

/// **The server this television last signed in to**: what names it and reaches it, nothing that
/// signs anyone in. Kept after a sign-out for the sign-in screen's *Recent* row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentServer {
    /// `Origin::server_url()` of the server.
    pub server: String,
    #[serde(default)]
    pub server_id: String,
    #[serde(default)]
    pub server_name: String,
}

impl RecentServer {
    fn of(s: &Stored) -> Self {
        Self { server: s.server.clone(), server_id: s.server_id.clone(), server_name: s.server_name.clone() }
    }

    pub fn origin(&self) -> Option<Origin> {
        Origin::parse_server(&self.server)
    }
}

/// **The person's answer about connecting to one Jellyfin server without encryption** — by the
/// server's own id (normalized) AND the exact plaintext origin they were asked about, so the same
/// server at another address, or another server at this one, is asked again. No user, no token:
/// it outlives every sign-out, and only Delete all local data (or Settings) removes it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaintextAllow {
    pub server_id: String,
    /// `Origin::server_url()` of the plaintext origin.
    pub server: String,
    #[serde(default)]
    pub server_name: String,
    pub allowed: bool,
}

/// **Every Jellyfin user this television keeps a sign-in for**, which one is active, and the
/// server signed in to last.
///
/// Ordered most recently signed in first; `active` indexes `users` and is `None` while nobody is
/// signed in (a roster of users kept for the who's-watching picker, with none of them chosen yet).
/// `recent` outlives the users: signing everyone out leaves it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Roster {
    pub users: Vec<Stored>,
    pub active: Option<usize>,
    pub recent: Option<RecentServer>,
    /// The person's answers about unencrypted connections, one per (server, origin).
    pub plaintext: Vec<PlaintextAllow>,
}

impl Roster {
    /// The active user, if any.
    pub fn current(&self) -> Option<&Stored> {
        self.active.and_then(|i| self.users.get(i))
    }

    /// Keep `s` and make it the active user: it replaces the same user's older sign-in (a fresh
    /// token) and moves to the front. Past [`MAX_USERS`] the user at the back is dropped.
    pub fn remember(&mut self, mut s: Stored) {
        if let Some(old) = self.users.iter().find(|u| u.same_user(&s)) {
            if s.deck_hidden.is_empty() {
                s.deck_hidden = old.deck_hidden.clone();
            }
        }
        self.users.retain(|u| !u.same_user(&s));
        self.recent = Some(RecentServer::of(&s));
        self.users.insert(0, s);
        self.users.truncate(MAX_USERS);
        self.active = Some(0);
    }

    /// Make the kept user `user_id` (on `server`) the active one. `false` when no such user is kept.
    pub fn activate(&mut self, server: &str, user_id: &str) -> bool {
        let probe = Stored { server: server.to_owned(), user_id: user_id.to_owned(), ..Stored::default() };
        match self.users.iter().position(|u| u.same_user(&probe)) {
            Some(i) => {
                self.active = Some(i);
                true
            }
            None => false,
        }
    }

    /// What identifies the people and servers kept here: names, ids as the server spells them and
    /// as this app does, and the host name of every server (the scrubber knows a numeric one).
    /// Not the product's own name, which many servers go by: it points at nobody.
    fn identities(&self) -> Vec<String> {
        let ids = |id: &str| [id.to_owned(), super::ids::normalize(id)];
        let host = |server: &str| {
            Origin::parse_server(server).map(|o| o.host().to_owned()).filter(|h| h.parse::<std::net::IpAddr>().is_err())
        };
        let mut out = Vec::new();
        for u in &self.users {
            out.extend([u.user_name.clone(), u.server_name.clone()]);
            out.extend(ids(&u.user_id));
            out.extend(ids(&u.server_id));
            out.extend(host(&u.server));
        }
        if let Some(r) = &self.recent {
            out.push(r.server_name.clone());
            out.extend(ids(&r.server_id));
            out.extend(host(&r.server));
        }
        for p in &self.plaintext {
            out.push(p.server_name.clone());
            out.extend(ids(&p.server_id));
            out.extend(host(&p.server));
        }
        out.retain(|name| !name.eq_ignore_ascii_case("jellyfin"));
        out
    }

    /// Stop keeping the user `user_id` (on `server`). The active one leaves nobody active.
    pub fn forget(&mut self, server: &str, user_id: &str) -> bool {
        let probe = Stored { server: server.to_owned(), user_id: user_id.to_owned(), ..Stored::default() };
        let Some(i) = self.users.iter().position(|u| u.same_user(&probe)) else { return false };
        self.users.remove(i);
        self.active = match self.active {
            Some(a) if a == i => None,
            Some(a) if a > i => Some(a - 1),
            a => a,
        };
        true
    }

    /// Record the kept user `user_id`'s (on `server`) picture tag as the server has it now.
    /// `false` when no such user is kept or the tag is unchanged — nothing to write.
    pub fn set_image_tag(&mut self, server: &str, user_id: &str, tag: &str) -> bool {
        let probe = Stored { server: server.to_owned(), user_id: user_id.to_owned(), ..Stored::default() };
        match self.users.iter_mut().find(|u| u.same_user(&probe)) {
            Some(u) if u.image_tag != tag => {
                u.image_tag = tag.to_owned();
                true
            }
            _ => false,
        }
    }

    /// The kept user `user_id` (on `server`), for a change to it.
    fn user_mut(&mut self, server: &str, user_id: &str) -> Option<&mut Stored> {
        let probe = Stored { server: server.to_owned(), user_id: user_id.to_owned(), ..Stored::default() };
        self.users.iter_mut().find(|u| u.same_user(&probe))
    }

    /// Keep `hide` for the user, replacing an earlier one for the same key. `false` when no such
    /// user is kept.
    pub fn hide_on_deck(&mut self, server: &str, user_id: &str, hide: DeckHide) -> bool {
        let Some(u) = self.user_mut(server, user_id) else { return false };
        u.deck_hidden.retain(|h| h.key != hide.key);
        u.deck_hidden.push(hide);
        let over = u.deck_hidden.len().saturating_sub(MAX_DECK_HIDDEN);
        u.deck_hidden.drain(..over);
        true
    }

    /// Drop the user's removal of `key`. `false` when there was none.
    pub fn unhide_on_deck(&mut self, server: &str, user_id: &str, key: &str) -> bool {
        let Some(u) = self.user_mut(server, user_id) else { return false };
        let before = u.deck_hidden.len();
        u.deck_hidden.retain(|h| h.key != key);
        u.deck_hidden.len() != before
    }

    /// Sign every user out and keep only the server signed in to last.
    pub fn sign_out_all(&mut self) {
        self.users.clear();
        self.active = None;
    }

    /// The record this roster is kept as: the active user's fields at the top (where a version-1
    /// reader looks), the whole list under `users`, the last server under `recent_server`. With no
    /// users it is `version` and `recent_server` alone — no field an older build reads as a
    /// sign-in. `None` when there is nothing at all to keep.
    fn to_value(&self) -> Option<serde_json::Value> {
        let recent = self.recent.as_ref().map(serde_json::to_value).transpose().ok()?;
        let plaintext = (!self.plaintext.is_empty()).then(|| serde_json::to_value(&self.plaintext).ok()).flatten();
        if self.users.is_empty() {
            if recent.is_none() && plaintext.is_none() {
                return None;
            }
            let mut value = serde_json::json!({ "version": VERSION });
            let object = value.as_object_mut()?;
            if let Some(recent) = recent {
                object.insert("recent_server".into(), recent);
            }
            if let Some(plaintext) = plaintext {
                object.insert("plaintext".into(), plaintext);
            }
            return Some(value);
        }
        let top = self.current().cloned().unwrap_or_default();
        let mut value = serde_json::to_value(Stored { version: VERSION, ..top }).ok()?;
        let users: Vec<Stored> = self.users.iter().map(|u| Stored { version: VERSION, ..u.clone() }).collect();
        let object = value.as_object_mut()?;
        object.insert("users".into(), serde_json::to_value(users).ok()?);
        if let Some(recent) = recent {
            object.insert("recent_server".into(), recent);
        }
        if let Some(plaintext) = plaintext {
            object.insert("plaintext".into(), plaintext);
        }
        Some(value)
    }

    /// Read a kept record of either version. A version-1 record is a roster of one, active; in a
    /// version-2 record the active user is the one whose fields sit at the top. Entries without a
    /// token or a server are not anyone and are dropped. A record without `recent_server` (one
    /// written before it existed) takes the active user's server, else the newest user's.
    fn from_value(value: &serde_json::Value) -> Option<Roster> {
        let top = serde_json::from_value::<Stored>(value.clone()).ok();
        let listed = value
            .get("users")
            .and_then(|u| serde_json::from_value::<Vec<Stored>>(u.clone()).ok())
            .unwrap_or_default();
        let mut users: Vec<Stored> = if listed.is_empty() { top.iter().cloned().collect() } else { listed };
        users.retain(Stored::usable);
        users.truncate(MAX_USERS);
        let active = top.filter(Stored::usable).and_then(|t| users.iter().position(|u| u.same_user(&t)));
        let recent = value
            .get("recent_server")
            .and_then(|r| serde_json::from_value::<RecentServer>(r.clone()).ok())
            .filter(|r| r.origin().is_some())
            .or_else(|| active.or(if users.is_empty() { None } else { Some(0) }).map(|i| RecentServer::of(&users[i])));
        let plaintext: Vec<PlaintextAllow> = value
            .get("plaintext")
            .and_then(|p| serde_json::from_value::<Vec<PlaintextAllow>>(p.clone()).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|p| !p.server_id.is_empty() && Origin::parse_server(&p.server).is_some())
            .collect();
        if users.is_empty() && recent.is_none() && plaintext.is_empty() {
            return None;
        }
        Some(Roster { users, active, recent, plaintext })
    }
}

static ROSTER: Mutex<Roster> = Mutex::new(Roster { users: Vec::new(), active: None, recent: None, plaintext: Vec::new() });

/// Every change to the live roster goes through here, so the profile key the rest of the app
/// files history under (`session::current_profile_key`) always names the active user.
fn with_roster<T>(f: impl FnOnce(&mut Roster) -> T) -> T {
    let mut roster = ROSTER.lock().unwrap_or_else(|e| e.into_inner());
    let out = f(&mut roster);
    let active = roster.current().map(|u| super::ids::normalize(&u.user_id));
    crate::catalog::session::set_jellyfin_profile(active.as_deref());
    out
}

/// [`with_roster`] for a change to WHO or WHICH SERVER is kept: the event log's scrubber hears of it
/// too, so no line carries their names, ids or addresses. Told under the roster's lock, so that two
/// changes at once cannot leave it with the older list.
fn change_roster<T>(f: impl FnOnce(&mut Roster) -> T) -> T {
    with_roster(|r| {
        let out = f(r);
        nj_base::eventlog::scrub::set_identities(nj_base::eventlog::scrub::IdentityOwner::Jellyfin, r.identities());
        out
    })
}

/// Make `s` the sign-in this process runs on, keeping it in the roster (`None`: nobody is signed
/// in and no user is kept; the server signed in to last stays, for *Recent*). Memory only.
pub fn set_live(s: Option<Stored>) {
    change_roster(|r| match s {
        Some(s) => r.remember(s),
        None => r.sign_out_all(),
    });
}

/// Forget every user AND the server signed in to last — Delete all local data. Memory only; the
/// caller removes the stored copies ([`erase`]).
pub fn forget_everything() {
    change_roster(|r| *r = Roster::default());
}

/// The server signed in to last, kept through a sign-out for the sign-in screen's *Recent* row.
pub fn recent_server() -> Option<RecentServer> {
    with_roster(|r| r.recent.clone())
}

/// The person's answer about the server `server_id` (normalized) at `origin`, if they gave one.
pub fn plaintext_choice(server_id: &str, origin: &Origin) -> Option<bool> {
    let base = origin.server_url();
    with_roster(|r| r.plaintext.iter().find(|p| p.server_id == server_id && p.server == base).map(|p| p.allowed))
}

/// Record the person's answer about `server_id` at `origin`. Memory only; [`persist`] writes it.
pub fn set_plaintext(server_id: &str, server_name: &str, origin: &Origin, allowed: bool) {
    let base = origin.server_url();
    change_roster(|r| {
        r.plaintext.retain(|p| !(p.server_id == server_id && p.server == base));
        r.plaintext.push(PlaintextAllow { server_id: server_id.to_owned(), server: base, server_name: server_name.to_owned(), allowed });
    });
}

/// Every answer given, for Settings' *Unencrypted connections*.
pub fn plaintext_answers() -> Vec<PlaintextAllow> {
    with_roster(|r| r.plaintext.clone())
}

/// Keep `s` beside the users already kept and make it the active one. Memory only.
pub fn remember(s: Stored) {
    change_roster(|r| r.remember(s));
}

/// Make the kept user `user_id` on `server` the active one. Memory only.
pub fn activate(server: &str, user_id: &str) -> bool {
    with_roster(|r| r.activate(server, user_id))
}

/// Record the kept user's picture tag ([`Roster::set_image_tag`]). Memory only; `true` means it
/// changed and [`persist`] should write it.
pub fn set_image_tag(server: &str, user_id: &str, tag: &str) -> bool {
    with_roster(|r| r.set_image_tag(server, user_id, tag))
}

/// Keep a Continue Watching removal ([`Roster::hide_on_deck`]). Memory only.
pub fn hide_on_deck(server: &str, user_id: &str, hide: DeckHide) -> bool {
    with_roster(|r| r.hide_on_deck(server, user_id, hide))
}

/// Drop a Continue Watching removal ([`Roster::unhide_on_deck`]). Memory only.
pub fn unhide_on_deck(server: &str, user_id: &str, key: &str) -> bool {
    with_roster(|r| r.unhide_on_deck(server, user_id, key))
}

/// The user's Continue Watching removals.
pub fn deck_hidden(server: &str, user_id: &str) -> Vec<DeckHide> {
    with_roster(|r| r.user_mut(server, user_id).map(|u| u.deck_hidden.clone()).unwrap_or_default())
}

/// Stop keeping the user `user_id` on `server`. Memory only; [`persist`] writes the result.
pub fn forget_user(server: &str, user_id: &str) -> bool {
    change_roster(|r| r.forget(server, user_id))
}

/// Every user kept, most recently signed in first, and which one is active.
pub fn roster() -> Roster {
    with_roster(|r| r.clone())
}

/// The sign-in this process is running on, if it is a Jellyfin one.
pub fn current() -> Option<Stored> {
    with_roster(|r| r.current().cloned())
}

/// The name the account chip shows while a Jellyfin sign-in is live.
pub fn signed_in_name() -> Option<String> {
    current().map(|s| if s.user_name.is_empty() { s.server_name } else { s.user_name })
}

fn candidates() -> Vec<PathBuf> {
    nj_base::paths::jellyfin_candidates()
}

/// Read the kept roster — the one `session` (the record boot just loaded) carries, else the first
/// file candidate holding a usable one — and make it the live one. Answers the active user.
pub fn load(session: &Session) -> Option<Stored> {
    let roster = from_session(session).or_else(|| load_from(&candidates())).unwrap_or_default();
    let active = roster.current().cloned();
    change_roster(|r| *r = roster);
    active
}

/// Keep `roster` in the session record, else in the first file candidate that takes it; a roster
/// with nothing to keep, not even a recent server, removes every copy ([`erase`]). `false` when neither held it: the sign-ins still hold
/// for this run, they just will not survive a restart.
pub fn persist(roster: &Roster) -> bool {
    let Some(value) = roster.to_value() else {
        erase();
        return true;
    };
    let in_record = crate::catalog::session::set_jellyfin_sign_in(Some(value.clone()));
    let ok = if in_record {
        // A file copy left behind would be one more token at rest, and stale at the next sign-in.
        forget_at(&candidates());
        true
    } else {
        nj_base::eventlog::log("jf: the session record did not take the sign-in — trying its own file");
        save_to(&candidates(), &value)
    };
    if !ok {
        nj_base::eventlog::log("jf: the sign-in could not be saved — it lasts until the app closes");
    }
    ok
}

/// Remove every stored copy.
pub fn erase() {
    let _ = crate::catalog::session::set_jellyfin_sign_in(None);
    forget_at(&candidates());
}

fn from_session(session: &Session) -> Option<Roster> {
    Roster::from_value(crate::catalog::session::jellyfin_sign_in(session)?)
}

fn load_from(paths: &[PathBuf]) -> Option<Roster> {
    paths.iter().find_map(|p| {
        let bytes = std::fs::read(p).ok()?;
        Roster::from_value(&serde_json::from_slice::<serde_json::Value>(&bytes).ok()?)
    })
}

fn save_to(paths: &[PathBuf], value: &serde_json::Value) -> bool {
    let Ok(json) = serde_json::to_vec_pretty(value) else { return false };
    for (i, p) in paths.iter().enumerate() {
        if crate::catalog::session::write_atomic(p, &json).is_ok() {
            // A copy left at a better candidate would win the next `load` over this one.
            forget_at(&paths[..i]);
            return true;
        }
    }
    false
}

fn forget_at(paths: &[PathBuf]) {
    for p in paths {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed_in() -> SignedIn {
        SignedIn {
            token: "tok".into(),
            user_id: "u1".into(),
            user_name: "Cursor".into(),
            server_id: "AB-CD".into(),
            server_name: "Home".into(),
            server_version: "12.0.0".into(),
            device_user: "cursor".into(),
            image_tag: String::new(),
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nj-store-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The event log is what people attach to issues: who is kept here and where their servers are
    /// must not be readable in it, from the first sign-in to the last user forgotten.
    #[test]
    fn the_event_log_names_nobody_who_is_kept() {
        let _g = nj_base::testlock::serial();
        let scrubbed = |line: &str| nj_base::eventlog::scrub::scrub_local(line);
        let origin = Origin::parse_server("http://jelly.example.com:8096").unwrap();
        let mut person = Stored::new(&origin, &signed_in());
        person.user_id = "0F1E2D3C-0000-4000-8000-00000000000A".into();
        person.server_name = "Attic Server".into();
        set_live(Some(person.clone()));
        for secret in ["Cursor", "Attic Server", "jelly.example.com", "0F1E2D3C-0000-4000-8000-00000000000A", "0f1e2d3c00004000800000000000000a"] {
            assert_eq!(scrubbed(&format!("a line with {secret} in it")), "a line with <name> in it");
        }
        // The server outlives its last user in *Recent*, and so does its redaction.
        forget_user(&person.server, &person.user_id);
        assert_eq!(scrubbed("Attic Server at jelly.example.com"), "<name> at <name>");
        assert_eq!(scrubbed("Cursor"), "Cursor", "nobody of that name is kept any more");
        forget_everything();
        assert_eq!(scrubbed("Attic Server"), "Attic Server");
    }

    /// Issue #52: a server mounted under a path is stored with it and comes back with it, and
    /// its *Recent* row names it the same way.
    #[test]
    fn a_saved_sign_in_keeps_the_servers_mount() {
        let origin = Origin::parse_server("https://aio.example.com:443/jellyfin").unwrap();
        let s = Stored::new(&origin, &signed_in());
        assert_eq!(s.server, "https://aio.example.com:443/jellyfin");
        let back: Stored = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(back.origin(), Some(origin.clone()));
        assert_eq!(RecentServer::of(&back).origin(), Some(origin));
    }

    #[test]
    fn a_saved_sign_in_reads_back_whole_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = temp_dir("roundtrip");
        let origin = Origin::parse("http://10.0.0.2:8096").unwrap();
        let s = Stored::new(&origin, &signed_in());
        let paths = [d.join("jellyfin.json")];
        let mut roster = Roster::default();
        roster.remember(s.clone());
        assert!(save_to(&paths, &roster.to_value().unwrap()));
        let back = load_from(&paths).unwrap();
        assert_eq!(back, roster);
        let back = back.current().unwrap().clone();
        assert_eq!(back, s);
        assert_eq!(back.origin().unwrap().base(), "http://10.0.0.2:8096");
        assert_eq!(back.seat().server_id, "abcd");
        let mode = std::fs::metadata(&paths[0]).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "a token at rest is private");
        forget_at(&paths);
        assert!(load_from(&paths).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_save_skips_a_candidate_it_cannot_write_and_replaces_the_stale_copy() {
        let d = temp_dir("fallback");
        let origin = Origin::parse("https://jf.example:443").unwrap();
        let stale = Stored { token: "old".into(), ..Stored::new(&origin, &signed_in()) };
        let first = d.join("first.json");
        std::fs::write(&first, serde_json::to_vec(&stale).unwrap()).unwrap();
        let paths = [d.join("missing-dir").join("x.json"), first.clone(), d.join("second.json")];
        let mut fresh = Roster::default();
        fresh.remember(Stored::new(&origin, &signed_in()));
        assert!(save_to(&paths, &fresh.to_value().unwrap()));
        assert_eq!(load_from(&paths).unwrap().current().unwrap().token, "tok");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_sign_in_kept_in_the_session_record_survives_a_reload_and_goes_with_erase() {
        use crate::catalog::session;
        let _g = nj_base::testlock::serial();
        let t = session::TempSession::new("jf-store");
        let s = Stored::new(&Origin::parse("http://10.0.0.2:8096").unwrap(), &signed_in());
        assert!(session::set_jellyfin_sign_in(Some(serde_json::to_value(&s).unwrap())));
        let on_disk: serde_json::Value = serde_json::from_slice(&std::fs::read(t.path()).unwrap()).unwrap();
        assert_eq!(on_disk["client_id"], "cid-test", "the rest of the record is kept");
        assert_eq!(on_disk["jellyfin"]["token"], "tok");
        assert_eq!(from_session(&session::load()).and_then(|r| r.current().cloned()), Some(s.clone()));
        assert!(session::set_jellyfin_sign_in(Some(serde_json::to_value(&s).unwrap())),
            "the same sign-in again is already held");
        assert!(session::set_jellyfin_sign_in(None));
        assert!(from_session(&session::load()).is_none());
        let on_disk: serde_json::Value = serde_json::from_slice(&std::fs::read(t.path()).unwrap()).unwrap();
        assert!(on_disk.get("jellyfin").is_none());
    }

    /// Deleting leaves a mark beside the record that makes every later start skip the copy it falls back
    /// to when the television's storage service does not answer. A Jellyfin sign-in takes the mark away,
    /// or it would be lost at such a start; a record that only names the last server does not.
    #[test]
    fn a_sign_in_ends_the_mark_a_deletion_left() {
        use crate::catalog::session;
        let _g = nj_base::testlock::serial();
        let t = session::TempSession::new("jf-store-revoked");
        let mark = t.path().with_extension("session-revoked");
        std::fs::write(&mark, b"revoked\n").unwrap();
        assert!(session::set_jellyfin_sign_in(Some(serde_json::json!({"version": 2, "recent_server": {}}))));
        assert!(mark.exists(), "nobody has signed in");
        let s = Stored::new(&Origin::parse("http://10.0.0.2:8096").unwrap(), &signed_in());
        assert!(session::set_jellyfin_sign_in(Some(serde_json::to_value(&s).unwrap())));
        assert!(!mark.exists());
    }

    #[test]
    fn a_record_with_nothing_readable_does_not_take_a_sign_in() {
        use crate::catalog::session;
        let _g = nj_base::testlock::serial();
        let _t = session::TempSession::new("jf-store-empty");
        session::save(&session::Session::default());
        let s = Stored::new(&Origin::parse("http://10.0.0.2:8096").unwrap(), &signed_in());
        assert!(!session::set_jellyfin_sign_in(Some(serde_json::to_value(&s).unwrap())),
            "without a client_id the record may be a session that failed to read");
    }

    #[test]
    fn a_picture_is_asked_only_of_the_active_users_server() {
        let _g = nj_base::testlock::serial();
        forget_everything();
        let on = |server: &str, id: &str| Stored { server: server.into(), token: "t".into(), user_id: id.repeat(32),
            image_tag: "p1".into(), ..Default::default() };
        let (a, b) = (on("http://192.168.1.20:8096", "a"), on("https://media.example.test:443", "b"));
        assert_eq!(a.image_here(), "", "nobody is signed in");
        set_live(Some(a.clone()));
        assert_eq!(a.image_here(), a.image());
        assert_eq!(b.image_here(), "", "the active user's server has nobody by that id");
        let a_elsewhere = Stored { server: "https://home.example.test:443".into(), server_id: "AB-CD".into(), ..on("", "c") };
        set_live(Some(Stored { server_id: "abcd".into(), ..a.clone() }));
        assert_eq!(a_elsewhere.image_here(), a_elsewhere.image(), "one server at two addresses");
        set_live(Some(b.clone()));
        assert_eq!((a.image_here(), b.image_here()), (String::new(), b.image()), "it follows a switch");
        forget_everything();
    }

    /// A user's picture tag is kept with them and updated in place, and a user without one writes
    /// no `image_tag` at all — the record an earlier build wrote, unchanged.
    #[test]
    fn a_users_picture_tag_is_kept_and_updated_in_place() {
        // Jellyfin user ids are GUIDs; the artwork path is keyed by one.
        let (a, b) = ("aaaaaaaaaaaaa000000000000000000a", "bbbbbbbbbbbbb000000000000000000b");
        let mut r = Roster::default();
        r.remember(user(a, "ta"));
        r.remember(user(b, "tb"));
        let server = r.users[0].server.clone();
        let written = r.to_value().unwrap();
        assert!(written.get("image_tag").is_none());
        assert!(written["users"].as_array().unwrap().iter().all(|u| u.get("image_tag").is_none()));

        assert!(r.set_image_tag(&server, a, "p1"));
        assert!(!r.set_image_tag(&server, a, "p1"), "the same tag again changes nothing");
        assert!(!r.set_image_tag(&server, "nobody", "p1"), "only a kept user has a picture to record");
        assert_eq!(r.active, Some(0), "recording a picture does not switch anyone");

        let back = Roster::from_value(&r.to_value().unwrap()).unwrap();
        let kept_a = back.users.iter().find(|u| u.user_id == a).unwrap();
        assert_eq!(kept_a.image_tag, "p1");
        assert_eq!(kept_a.image(), super::super::images::user_image(a, "p1"));
        assert!(!kept_a.image().is_empty());
        assert_eq!(back.users.iter().find(|u| u.user_id == b).unwrap().image(), "", "no tag, no picture");
    }

    fn user(id: &str, token: &str) -> Stored {
        Stored {
            token: token.into(),
            user_id: id.into(),
            user_name: id.to_uppercase(),
            device_user: id.into(),
            ..Stored::new(&Origin::parse("http://10.0.0.2:8096").unwrap(), &signed_in())
        }
    }

    #[test]
    fn deck_removals_are_per_user_capped_and_survive_a_fresh_sign_in() {
        let server = "http://10.0.0.2:8096";
        let mut r = Roster::default();
        r.remember(user("a", "t1"));
        r.remember(user("b", "t2"));
        let hide = |k: &str| DeckHide { key: k.into(), seen: "2026-11-24T00:00:00Z".into() };
        assert!(r.hide_on_deck(server, "a", hide("s1")));
        assert!(r.hide_on_deck(server, "a", hide("s1")), "the same key again replaces it");
        assert!(!r.hide_on_deck(server, "nobody", hide("s1")));
        assert_eq!(r.user_mut(server, "a").unwrap().deck_hidden.len(), 1);
        assert!(r.user_mut(server, "b").unwrap().deck_hidden.is_empty(), "another user's deck is untouched");
        for i in 0..40 {
            r.hide_on_deck(server, "a", hide(&format!("k{i}")));
        }
        let kept = &r.user_mut(server, "a").unwrap().deck_hidden;
        assert_eq!(kept.len(), MAX_DECK_HIDDEN);
        assert_eq!(kept.last().unwrap().key, "k39", "the oldest go first");
        r.remember(user("a", "fresh-token"));
        assert_eq!(r.user_mut(server, "a").unwrap().deck_hidden.len(), MAX_DECK_HIDDEN, "a new token keeps the removals");
        assert!(r.unhide_on_deck(server, "a", "k39"));
        assert!(!r.unhide_on_deck(server, "a", "k39"));
        let v = serde_json::to_value(user("c", "t")).unwrap();
        assert!(v.get("deck_hidden").is_none(), "an empty list is not written, so older builds read the same record");
    }

    /// A record an earlier build wrote — one sign-in, no `users` — is a roster of one, active.
    #[test]
    fn a_version_one_record_is_a_roster_of_one() {
        let v1 = serde_json::json!({"version":1,"server":"http://10.0.0.2:8096","token":"tok","user_id":"u1",
            "user_name":"Cursor","server_id":"AB-CD","server_name":"Home","server_version":"12.0.0","device_user":"cursor"});
        let r = Roster::from_value(&v1).unwrap();
        assert_eq!(r.users.len(), 1);
        assert_eq!(r.current().unwrap().token, "tok");
    }

    /// The record keeps the ACTIVE user's sign-in where a version-1 reader looks, so going back to
    /// an older build keeps that user signed in instead of signing everyone out.
    #[test]
    fn an_older_build_reading_the_record_finds_the_active_user() {
        let mut r = Roster::default();
        r.remember(user("alex", "t-alex"));
        r.remember(user("sam", "t-sam"));
        assert!(r.activate("http://10.0.0.2:8096", "alex"));
        let value = r.to_value().unwrap();
        let as_v1: Stored = serde_json::from_value(value.clone()).unwrap();
        assert_eq!((as_v1.user_id.as_str(), as_v1.token.as_str()), ("alex", "t-alex"));
        assert!(as_v1.usable());
        assert_eq!(Roster::from_value(&value).unwrap(), r, "and this build reads the whole roster back");
    }

    /// Signing a user in again refreshes their token in place and brings them to the front; a
    /// different user joins the list; past the limit the oldest one goes.
    #[test]
    fn remembering_replaces_the_same_user_and_keeps_the_others() {
        let mut r = Roster::default();
        r.remember(user("alex", "t1"));
        r.remember(user("sam", "t2"));
        r.remember(user("alex", "t3"));
        let order: Vec<(&str, &str)> = r.users.iter().map(|u| (u.user_id.as_str(), u.token.as_str())).collect();
        assert_eq!(order, [("alex", "t3"), ("sam", "t2")]);
        assert_eq!(r.current().unwrap().user_id, "alex");
        for i in 0..MAX_USERS + 3 {
            r.remember(user(&format!("u{i}"), "t"));
        }
        assert_eq!(r.users.len(), MAX_USERS);
        assert!(r.users.iter().all(|u| u.user_id != "sam"), "the user signed in longest ago went");
    }

    /// Switching makes another kept user active; forgetting the active one leaves nobody active
    /// and the rest kept; an unknown user changes nothing.
    #[test]
    fn activating_and_forgetting_move_the_active_user() {
        let mut r = Roster::default();
        r.remember(user("alex", "ta"));
        r.remember(user("sam", "ts"));
        assert!(r.activate("http://10.0.0.2:8096", "alex"));
        assert_eq!(r.current().unwrap().user_id, "alex");
        assert!(!r.activate("http://10.0.0.2:8096", "nobody"));
        assert!(!r.activate("http://10.9.9.9:8096", "sam"), "another server's user is not this one");
        assert!(r.forget("http://10.0.0.2:8096", "alex"));
        assert!(r.current().is_none());
        assert_eq!(r.users.len(), 1);
        assert!(r.activate("http://10.0.0.2:8096", "sam"));
        assert!(r.forget("http://10.0.0.2:8096", "sam"));
        let value = r.to_value().unwrap();
        assert!(value.get("users").is_none() && value.get("token").is_none(), "no user is kept: {value}");
        assert_eq!(value["recent_server"]["server"], "http://10.0.0.2:8096", "only the server is");
        assert!(Roster::default().to_value().is_none(), "an empty roster keeps nothing");
    }

    /// A kept user with no token is not anyone, in either version of the record.
    #[test]
    fn a_roster_drops_users_without_a_token() {
        let value = serde_json::json!({"version":2,"server":"http://10.0.0.2:8096","token":"ta","user_id":"alex",
            "users":[{"server":"http://10.0.0.2:8096","token":"ta","user_id":"alex"},
                     {"server":"http://10.0.0.2:8096","token":"","user_id":"sam"}]});
        let r = Roster::from_value(&value).unwrap();
        assert_eq!(r.users.len(), 1);
        assert_eq!(r.current().unwrap().user_id, "alex");
    }

    /// The live roster: a sign-in is kept beside the others, `set_live(None)` (today's sign-out)
    /// still forgets every user — but not the server, which only `forget_everything` drops.
    #[test]
    fn the_live_roster_keeps_every_sign_in_until_a_sign_out() {
        let _g = nj_base::testlock::serial();
        forget_everything();
        assert!(recent_server().is_none());
        set_live(Some(user("alex", "ta")));
        remember(user("sam", "ts"));
        assert_eq!(current().unwrap().user_id, "sam");
        assert_eq!(roster().users.len(), 2);
        assert!(activate("http://10.0.0.2:8096", "alex"));
        assert_eq!(current().unwrap().user_id, "alex");
        assert!(forget_user("http://10.0.0.2:8096", "sam"));
        assert_eq!(roster().users.len(), 1);
        set_live(None);
        assert!(current().is_none() && roster().users.is_empty());
        assert_eq!(recent_server().unwrap().server, "http://10.0.0.2:8096");
        forget_everything();
        assert!(recent_server().is_none());
    }

    /// After everyone signs out the record keeps the server and nothing that signs anyone in: no
    /// token, no user, and no top-level field an older build would read as a sign-in.
    #[test]
    fn signing_everyone_out_keeps_only_the_server() {
        let mut r = Roster::default();
        r.remember(user("alex", "ta"));
        r.remember(user("sam", "ts"));
        r.sign_out_all();
        let value = r.to_value().unwrap();
        let text = value.to_string();
        assert!(!text.contains("\"ta\"") && !text.contains("\"ts\"") && !text.contains("alex"), "{text}");
        assert!(serde_json::from_value::<Stored>(value.clone()).is_err(), "an older build sees no sign-in");
        let back = Roster::from_value(&value).unwrap();
        assert!(back.users.is_empty() && back.current().is_none());
        assert_eq!(back.recent, Some(RecentServer {
            server: "http://10.0.0.2:8096".into(), server_id: "AB-CD".into(), server_name: "Home".into() }));
    }

    /// The answers about unencrypted connections are kept per (server, address), outlive every
    /// sign-out in a record with no user and no token, and go with Delete all local data.
    #[test]
    fn plaintext_answers_outlive_a_sign_out_and_go_with_everything() {
        let mut r = Roster::default();
        r.remember(user("alex", "ta"));
        r.plaintext.push(PlaintextAllow { server_id: "abcd".into(), server: "http://10.0.0.2:8096".into(),
            server_name: "Home".into(), allowed: true });
        r.sign_out_all();
        let value = r.to_value().unwrap();
        assert!(value.get("token").is_none() && value.get("users").is_none(), "{value}");
        let back = Roster::from_value(&value).unwrap();
        assert_eq!(back.plaintext, r.plaintext);
        let mut only = Roster::default();
        only.plaintext = r.plaintext.clone();
        assert!(Roster::from_value(&only.to_value().unwrap()).is_some(), "an answer alone is kept");

        let _g = nj_base::testlock::serial();
        forget_everything();
        let origin = Origin::parse("http://10.0.0.2:8096").unwrap();
        assert_eq!(plaintext_choice("abcd", &origin), None);
        set_plaintext("abcd", "Home", &origin, true);
        set_plaintext("abcd", "Home", &origin, false);
        assert_eq!(plaintext_choice("abcd", &origin), Some(false), "one answer per server and address");
        assert_eq!(plaintext_choice("abcd", &Origin::parse("http://10.0.0.3:8096").unwrap()), None, "another address is asked again");
        assert_eq!(plaintext_answers().len(), 1);
        forget_everything();
        assert!(plaintext_answers().is_empty());
    }

    /// A record written before `recent_server` existed still offers its server as *Recent*.
    #[test]
    fn an_earlier_record_offers_its_server_as_recent() {
        let v1 = serde_json::json!({"version":1,"server":"http://10.0.0.2:8096","token":"tok","user_id":"u1",
            "server_name":"Home"});
        let r = Roster::from_value(&v1).unwrap();
        assert_eq!(r.recent.unwrap().server_name, "Home");
    }

    /// The active Jellyfin user is the profile every per-user list is filed under: switching
    /// moves the key, signing everyone out clears it.
    #[test]
    fn each_jellyfin_user_files_history_under_their_own_key() {
        use crate::catalog::session::current_profile_key;
        let _g = nj_base::testlock::serial();
        let (alex, sam) = (user("alex", "ta"), user("sam", "ts"));
        assert_ne!(alex.profile_key(), sam.profile_key());
        set_live(Some(alex.clone()));
        assert_eq!(current_profile_key(), alex.profile_key());
        remember(sam.clone());
        assert_eq!(current_profile_key(), sam.profile_key());
        assert!(activate("http://10.0.0.2:8096", "alex"));
        assert_eq!(current_profile_key(), alex.profile_key());
        set_live(None);
        let after = current_profile_key();
        assert!(after != alex.profile_key() && after != sam.profile_key(), "nobody is active: {after}");
        forget_everything();
    }

    /// An install upgraded from one Jellyfin user kept that user's history under the empty key; it
    /// becomes the active user's, list by list, and never over a list that user already has.
    #[test]
    fn earlier_history_becomes_the_active_users_and_never_overwrites_theirs() {
        use crate::catalog::session::{adopt_unscoped_profile, HomePins, LastLibrary, RecentSearches, Session};
        let key = user("alex", "ta").profile_key();
        let s = Session {
            home_pins: vec![HomePins { user: String::new(), asked: true, ..Default::default() }],
            recent_searches: vec![
                RecentSearches { user: String::new(), terms: vec!["old".into()], ..Default::default() },
                RecentSearches { user: key.clone(), terms: vec!["mine".into()], ..Default::default() },
            ],
            last_library: vec![LastLibrary { user: "jf-someone-else".into(), ..Default::default() }],
            ..Default::default()
        };
        let next = adopt_unscoped_profile(&s, &key).expect("the pins move");
        assert_eq!(next.home_pins[0].user, key);
        assert!(next.pins_for(&key).is_some_and(|p| p.asked), "the answer moved with the pins");
        let mine: Vec<_> = next.recent_searches.iter().filter(|r| r.user == key).collect();
        assert_eq!(mine.len(), 1, "their own searches stay theirs alone");
        assert_eq!(mine[0].terms, ["mine"]);
        assert_eq!(next.last_library[0].user, "jf-someone-else");
        assert!(adopt_unscoped_profile(&next, &key).is_none(), "nothing left to move");
        assert!(adopt_unscoped_profile(&s, "").is_none());
    }

    #[test]
    fn a_file_without_a_token_or_server_is_nobody() {
        let d = temp_dir("unusable");
        let p = d.join("jellyfin.json");
        std::fs::write(&p, br#"{"server":"http://10.0.0.2:8096","token":"","user_id":"u"}"#).unwrap();
        assert!(load_from(std::slice::from_ref(&p)).is_none());
        std::fs::write(&p, br#"{"server":"","token":"t","user_id":"u"}"#).unwrap();
        assert!(load_from(std::slice::from_ref(&p)).is_none());
        std::fs::write(&p, b"not json").unwrap();
        assert!(load_from(std::slice::from_ref(&p)).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}
