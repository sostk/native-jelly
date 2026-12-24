//! The `Client` (immutable origin/token + identity) and what every op file routes through:
//!   * [`Client::jf`] — the Jellyfin operations, `None` once the sign-in behind the client is gone;
//!     an op file answers that as a failed request, and nothing is sent.
//!   * [`Client::jf_send`] and its file-reading siblings — the ONLY code that issues a request,
//!     through [`crate::http`], which dispatches on the origin's SCHEME. Nothing below this file
//!     knows there is more than one transport.
//!   * `urlenc_str` — the ONLY place a value is percent-encoded.
//! Plus `StreamUrl`, the built-playback-target return type for the demux/cue sockets.
//!
//! Fields + helpers are `pub(super)` (visible inside the `plex` module tree only): the op
//! files live in sibling submodules and add `impl Client` blocks, so they need to read the
//! identity fields and call the helpers — but nothing OUTSIDE `plex` can reach them.
//!
//! A `Client` is ONE server. WHICH servers exist, which one is current, and how a `&'static
//! Client` is handed out live next door in [`super::servers`] — this file is the type, that
//! file is the table.
use super::origin::Origin;
use super::probe::Location;
use super::servers::ServerId;
use crate::http::{self, Method};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering::Relaxed};
use std::sync::RwLock;

/// Immutable after construction (apart from the token + its generation, both interior-mutable).
/// Cheap to share by `&ref` across threads (poster workers, the timeline reporter, the detail
/// loader all read it). Its address is an [`Origin`] — see the field, and `origin.rs` for why a
/// `(host, port)` pair could not be the whole of one. The origin's SCHEME picks the transport
/// ([`crate::http`]), so a client whose server is a `plex.direct` name over the public internet is
/// the same type reached a different way — no call site below this layer knows the difference.
pub struct Client {
    /// This client's slot in the [server registry](super::servers) — a stable handle for the
    /// life of the process, which is what lets a caller name a server without holding a
    /// reference to it. `ServerId::UNSET` on a `Client` built outside the registry (tests).
    pub(super) id: ServerId,
    /// The server's `machineIdentifier` — the registry KEY, i.e. the identity that survives the
    /// server changing address. `""` while it is not known yet: the legacy `install(host, port,
    /// token)` has only an address to go on, and a later `register` that learns the id adopts
    /// that slot rather than adding a second one for the same server.
    pub(super) machine_id: String,
    /// **WHERE this server is** — scheme, host and port as one value ([`Origin`]).
    ///
    /// It was a `host: String` + `port: i32` pair, and the pair could not say `https`. That was
    /// not a missing feature so much as a trap: plex.tv advertises a server's TLS origin as the
    /// `plex.direct` HOSTNAME while its `address` stays the dotted quad behind it, so a client
    /// carrying only an address can never validate a certificate however much TLS is added
    /// underneath it. The origin is PARSED from what plex.tv sent — see
    /// [`super::probe::Candidate::origin`].
    ///
    /// It is **the transport selector**: every request this client makes goes through
    /// [`crate::http`], which dispatches on this scheme. A `plex.direct` origin therefore reaches
    /// its server over libcurl with the certificate validated against [`Origin::host`], and a
    /// plaintext one keeps the raw socket it always used. [`Client::host`] and [`Client::port`]
    /// still answer exactly what they always did, which is why the ~30 call sites below this
    /// layer did not move.
    pub(super) origin: Origin,
    // The access token. Interior-mutable because it changes at runtime after boot: it's installed
    // once we've signed in, and swapped on a new sign-in to the same server.
    pub(super) token: RwLock<String>,
    // The device this client is to its server: `session::Session.client_id`, a v4 UUID minted on
    // first boot and persisted, so it is stable across runs and differs between installs.
    pub(super) client_id: String, // stable device id (NEVER per-item)
    // Token generation, PER SERVER. Bumped by `set_token`; read by caches keyed on a path that
    // bakes the token in (`app::adapters::poster::built_key`'s memo). This used to be a process-global
    // `static TOKEN_GEN`, which cannot express "server B's token changed" — with a registry that
    // would flush every server's cache on any server's profile switch, and (worse) would say
    // NOTHING changed when the CURRENT server switched from A to B, handing B's requests A's
    // memoised token. Seeded from a global sequence (see `next_gen`) so no two `Client`s ever
    // share a value: a cache that only compares "did this number move" therefore also flushes
    // when `client()` starts answering with a different server.
    token_gen: AtomicU32,
    /// **Grant epoch**: which IDENTITY the token speaks for, as opposed to which token string it
    /// is. Moves only when a token is revoked (blanked) or admitted after a revocation — the two
    /// edges every change of who is asking passes through, because the registry blanks a slot's
    /// token before a profile switch, a sign-out or a withdrawn plaintext grant re-keys it
    /// (`servers::revoke_for_profile_switch`, `revoke_for_user_switch`, `revoke_all`,
    /// `regrade_credentials`). A live token
    /// replaced in place by another live one is the same identity's credential refreshed —
    /// discovery re-registering a stored server under plex.tv's current grant — and keeps it.
    /// Read by caches of what a server SERVED rather than of a request string (resident poster
    /// art, `app::adapters::poster::lookup`), which must drop on a new identity and survive a
    /// refresh. Seeded from the same sequence as `token_gen`, so a new `Client` never shares one.
    grant_epoch: AtomicU32,
    /// Immutable process-local instance identity for adapter recordings, distinct from both the
    /// secret token and the Plex device identifier. A token swap must not rename this instance.
    instance_gen: u32,
    data_io_disabled: std::sync::atomic::AtomicBool,
    denied_data_requests: AtomicU32,
    /// HOW this server is reached — the tier of the connection that won the probe, or "nobody has
    /// said yet" ([`LINK_UNKNOWN`]). A property of the SERVER, not of the request, which is why it
    /// lives beside its address rather than being recomputed at a call site.
    ///
    /// Auto quality reads it to choose between starting Original and measuring the link first.
    ///
    /// Interior-mutable and lock-free: written once per activation (a cold path), read once per
    /// playback resolve on a WORKER thread. `Relaxed` is enough because the value stands alone —
    /// nothing else is published with it, and a resolve that raced an activation by a microsecond
    /// would have read the old value a microsecond earlier anyway. A re-point does not carry it
    /// over: a new address is a new tier, and whoever re-points is the one who knows it.
    link: AtomicU8,
    /// Address family of the connection that won discovery. Kept separately from `Origin::host`:
    /// an HTTPS origin is normally a `plex.direct` hostname, while the winning candidate still
    /// knows whether the address behind that certificate name was v4 or v6.
    ip_version: AtomicU8,
}

/// The source of every [`Client::token_gen`] value, process-wide. Only the UNIQUENESS matters
/// (see the field's note); it is never compared for order.
static GEN_SEQ: AtomicU32 = AtomicU32::new(1);
fn next_gen() -> u32 {
    GEN_SEQ.fetch_add(1, Relaxed)
}

/// [`Client::link`] before discovery has activated a candidate. Distinct from every real tier on
/// purpose: "unknown" is not "local", and the policy treats the two differently.
const LINK_UNKNOWN: u8 = 0;
const IP_UNKNOWN: u8 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpVersion {
    V4,
    V6,
}

impl IpVersion {
    /// Classify a numeric peer address without pretending that an unresolved DNS name is IPv4.
    /// `Origin::host()` is deliberately unbracketed, so both literal forms parse directly.
    pub fn of_host(host: &str) -> Option<Self> {
        match host.parse::<IpAddr>().ok()? {
            IpAddr::V4(_) => Some(Self::V4),
            IpAddr::V6(_) => Some(Self::V6),
        }
    }
}

/// `Location`/`IpVersion` ⇄ `u8`, so each tier fits in an atomic. **The one encode/decode pair for
/// both fields** — this `Client`'s own atomics and [`crate::player::report`]'s packed attempt
/// snapshot (`ATTEMPT_CONNECTION`) both go through these rather than keeping a second private
/// table each, which is what let the two drift apart before. Written as total matches rather than
/// a cast: `Location`'s declaration ORDER is its preference order (`probe`'s derived `Ord` is the
/// ranking), so a discriminant cast would silently tie the stored encoding to that ordering and
/// break the moment a tier is inserted in the middle. `0` is the shared "unknown"/`None` code for
/// both fields.
pub(crate) fn encode_link(l: Option<Location>) -> u8 {
    match l {
        None => LINK_UNKNOWN,
        Some(Location::Local) => 1,
        Some(Location::Remote) => 2,
    }
}
pub(crate) fn decode_link(c: u8) -> Option<Location> {
    match c {
        1 => Some(Location::Local),
        2 => Some(Location::Remote),
        _ => None,
    }
}
pub(crate) fn encode_ip(ip: Option<IpVersion>) -> u8 {
    match ip {
        None => IP_UNKNOWN,
        Some(IpVersion::V4) => 1,
        Some(IpVersion::V6) => 2,
    }
}
pub(crate) fn decode_ip(c: u8) -> Option<IpVersion> {
    match c {
        1 => Some(IpVersion::V4),
        2 => Some(IpVersion::V6),
        _ => None,
    }
}

impl Client {
    #[cfg(test)]
    pub(crate) fn client_id_for_test(&self) -> &str { &self.client_id }

    pub(crate) fn capture_generation_seed() -> u32 { GEN_SEQ.load(Relaxed) }

    /// Called only before constructing controlled resources in an empty registry.
    pub(crate) fn restore_generation_seed(seed: u32) -> Result<(), &'static str> {
        if seed == 0 || super::server_count() != 0 { return Err("invalid client initialization boundary"); }
        GEN_SEQ.store(seed, Relaxed);
        Ok(())
    }
    /// Build a client for ONE server. `pub(super)`: a `Client` nobody can reach is useless, so
    /// the only construction site is [`super::servers::register`], which leaks it into the slot
    /// named by `id`.
    ///
    /// `client_id` is passed IN. It used to be resolved here as `session::load().client_id` —
    /// but `session::load` reads a file and can WRITE one (it mints + persists the uuid on first
    /// boot), which was tolerable behind a `OnceLock` singleton built exactly once and is not on
    /// a registry that constructs a `Client` per server and re-points slots. The registry does
    /// receives a captured identity (or consults the non-blocking cache), so this constructor touches no filesystem and no
    /// global but the generation counter.
    pub(super) fn new(
        id: ServerId,
        machine_id: &str,
        origin: Origin,
        token: &str,
        client_id: &str,
    ) -> Client {
        debug_assert!(!client_id.is_empty(), "Client requires a captured device identity");
        let generation = next_gen();
        Client {
            id,
            machine_id: machine_id.to_owned(),
            origin,
            token: RwLock::new(token.to_owned()),
            client_id: client_id.to_owned(),
            token_gen: AtomicU32::new(generation),
            grant_epoch: AtomicU32::new(generation),
            instance_gen: generation,
            data_io_disabled: std::sync::atomic::AtomicBool::new(false),
            denied_data_requests: AtomicU32::new(0),
            link: AtomicU8::new(LINK_UNKNOWN),
            ip_version: AtomicU8::new(IP_UNKNOWN),
        }
    }

    /// Swap the token at runtime (same server, new sign-in). Cheap; the next request picks it up.
    /// Bumps the token
    /// generation so token-baked caches (the poster key memo) invalidate, and — only across a
    /// revocation edge (live → blank, blank → live) — the [`Client::grant_epoch`].
    pub fn set_token(&self, token: &str) {
        if let Ok(mut g) = self.token.write() {
            if g.is_empty() != token.is_empty() {
                self.grant_epoch.store(next_gen(), Relaxed);
            }
            *g = token.to_owned();
        }
        self.token_gen.store(next_gen(), Relaxed);
    }
    /// The identity epoch of this server's credential — see the field. Unchanged by a live-to-live
    /// retoken; moved by every revocation and by the admission that follows one.
    pub(crate) fn grant_epoch(&self) -> u32 {
        self.grant_epoch.load(Relaxed)
    }
    /// Token generation for THIS server — moved by [`Client::set_token`]; caches keyed on paths
    /// that embed the token compare this to know when to flush. Signature unchanged from the
    /// process-global era on purpose: `app/adapters/poster.rs` reads it through `client()` and must keep
    /// compiling untouched.
    pub fn token_gen(&self) -> u32 {
        self.token_gen.load(Relaxed)
    }
    pub(crate) fn instance_gen(&self) -> u32 { self.instance_gen }
    /// Resource capability only. Revocation is irreversible for this incarnation and never
    /// changes a logical result; a controlled replay must supply that result through ingress.
    pub(crate) fn disable_data_io(&self) { self.data_io_disabled.store(true, Relaxed); }
    pub(crate) fn denied_data_requests(&self) -> u32 { self.denied_data_requests.load(Relaxed) }
    fn may_send(&self) -> bool {
        if !self.data_io_disabled.load(Relaxed) { return true; }
        self.denied_data_requests.fetch_add(1, Relaxed);
        false
    }
    /// The host to DIAL — never bracketed, even for a v6 literal (see [`Origin::host`]). Unchanged
    /// in meaning and in bytes from when this was a plain field.
    pub fn host(&self) -> &str {
        self.origin.host()
    }
    pub fn port(&self) -> i32 {
        self.origin.port()
    }
    /// **Where this server is, whole** — the value to pass on rather than re-deriving a pair from
    /// [`Client::host`] and [`Client::port`], which cannot carry the scheme.
    pub fn origin(&self) -> &Origin {
        &self.origin
    }
    /// This client's registry slot — pass it to [`super::servers::client_for`] to get back a
    /// `&'static Client` from anywhere.
    pub fn id(&self) -> ServerId {
        self.id
    }
    /// The server's `machineIdentifier`, `""` if it has not been learned yet.
    pub fn machine_id(&self) -> &str {
        &self.machine_id
    }
    /// Record which tier of connection reached this server — for the code that ACTIVATES a
    /// candidate (`probe::candidates` ranks them; racing and dialling them lands with the
    /// transport work). Until someone sets it, [`Client::link`] is `None` and playback policy is
    /// unrestricted.
    ///
    /// **Every production caller was moved onto [`Client::apply_connection`] / the registry's
    /// [`super::servers::ConnectionFacts`] in #95 step 8** — the same "register, then set" order
    /// this comment used to require raced a re-point (a fresh `Client` starting at
    /// `LINK_UNKNOWN`) against the separate follow-up call, and `ConnectionFacts` is applied
    /// atomically inside the registration write itself instead. This method remains a plain,
    /// unconditional setter for tests that want to seed a tier directly (e.g. to grade
    /// `finish_profile_switch` against a known-good roster) without going through the registry.
    pub fn set_link(&self, l: Location) {
        self.link.store(encode_link(Some(l)), Relaxed);
    }
    /// Publish both coarse network facts unconditionally — `ip_version: None` sets `ip_version()`
    /// back to `None`/unknown, unlike [`Client::apply_connection`]'s "leave unchanged" semantics.
    /// Superseded in production by `apply_connection`/`ConnectionFacts` (#95 step 8); this stays a
    /// direct test seam.
    pub fn set_connection(&self, l: Location, ip_version: Option<IpVersion>) {
        self.set_link(l);
        self.ip_version.store(encode_ip(ip_version), Relaxed);
    }
    /// Apply [`super::servers::ConnectionFacts`] captured AT registration (#95 step 8 / A1).
    /// `None` in either field of `conn` is LEFT UNCHANGED — never written as unknown — so a
    /// same-origin retoken cannot blank a tier or IP a previous activation already proved. The
    /// registry is the only caller: it applies this inside the same write that creates or
    /// re-points the slot, never as a separate step a caller can forget.
    pub(crate) fn apply_connection(&self, conn: super::servers::ConnectionFacts) {
        if let Some(tier) = conn.tier {
            self.link.store(encode_link(Some(tier)), Relaxed);
        }
        if let Some(ip) = conn.ip {
            self.ip_version.store(encode_ip(Some(ip)), Relaxed);
        }
    }
    /// How this server is reached, `None` while nothing has said.
    pub fn link(&self) -> Option<Location> {
        decode_link(self.link.load(Relaxed))
    }
    pub fn ip_version(&self) -> Option<IpVersion> {
        decode_ip(self.ip_version.load(Relaxed))
    }

    // ---- transport choke points: the only code that touches nj_net::stream ----

    /// GET the bytes of an artwork path this server's client ALREADY BUILT (`app/adapters/poster.rs`,
    /// where the built path is also the cache key), keeping WHY there are none: the difference between a
    /// poster that will never exist (a 404) and one that could not be fetched right now (a refused
    /// or timed-out connect, a link this client may not send on yet — the shapes a boot's
    /// address race and an endpoint refresh take). The poster store retries the second kind and
    /// not the first.
    pub(crate) fn fetch_built_outcome(&self, path_with_token: &str) -> ArtFetch {
        if !self.may_send() || self.jf().is_none() {
            return ArtFetch::NoResponse;
        }
        // `request_image`, not `request_bulk`: a server may answer artwork with a redirect to its
        // public source (AIOStreams does by default), which this fetch follows. No header is sent
        // for that source to receive.
        match http::request_image(
            &self.origin,
            &self.origin.api(path_with_token),
            Method::Get,
            &[],
        ) {
            Some(r) if r.ok() => ArtFetch::Bytes(r.body),
            Some(r) => ArtFetch::Status(r.status),
            None => ArtFetch::NoResponse,
        }
    }

    pub(crate) fn current_token(&self) -> String {
        self.token.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub(crate) fn client_id(&self) -> &str {
        &self.client_id
    }

    /// **Where a built artwork request is kept in the artwork cache**, or `None` when it may not be
    /// kept, as judged by [`crate::jf::images::artwork_cache_key`].
    pub(crate) fn artwork_cache_key(
        &self,
        request: &str,
    ) -> Option<nj_platform::imgcache::DiskKey> {
        self.jf()?;
        crate::jf::images::artwork_cache_key(&self.origin, request)
    }

    /// The Jellyfin operations for this client, when its origin is a Jellyfin seat.
    pub(crate) fn jf(&self) -> Option<crate::jf::Jf<'_>> {
        crate::jf::seat::is_jf(&self.origin).then(|| crate::jf::Jf::new(self))
    }

    /// Optional Jellyfin images/metadata: a bounded read under the ordinary credential policy.
    pub(crate) fn jf_preview_get(&self, path: &str, headers: &[&str], max: usize) -> ArtFetch {
        self.jf_file_get(path, headers, max, 3)
    }

    /// A bounded binary GET with the caller's `Authorization` header.
    pub(crate) fn jf_file_get(&self, path: &str, headers: &[&str], max: usize, timeout_s: i32) -> ArtFetch {
        if !self.may_send() { return ArtFetch::NoResponse; }
        match http::request_probe(&self.origin, &self.origin.api(path), Method::Get, headers, max, timeout_s) {
            Ok(r) if r.ok() => ArtFetch::Bytes(r.body),
            Ok(r) => ArtFetch::Status(r.status),
            Err(_) => ArtFetch::NoResponse,
        }
    }

    /// One Jellyfin request. The data-io gate and the credential policy apply, the credential rides
    /// the caller's `Authorization` header rather than the query string, and a write may carry a
    /// JSON body.
    ///
    /// This is the Jellyfin API's one door, and so the one place that asks for a compressed
    /// answer, for reads only: an answer that cannot be decoded is asked for again
    /// (`crate::http`), which a write must never be. Media, images and subtitle files never ask:
    /// they go elsewhere, an external subtitle through [`Self::jf_get_file`].
    pub(crate) fn jf_send(
        &self,
        path: &str,
        method: Method,
        headers: &[&str],
        body: Option<&[u8]>,
    ) -> Option<http::Reply> {
        if !self.may_send() { return None; }
        let mut headers = headers.to_vec();
        // Read per request, so a change applies to the next one.
        if method == Method::Get && super::session::peek().compress_library_data() {
            headers.push(nj_net::coding::ACCEPT_GZIP);
        }
        http::request_with_body(&self.origin, &self.origin.api(path), method, &headers, body.unwrap_or(&[]))
    }

    /// [`Self::jf_send`] for a `GET` whose answer is a file rather than the API's JSON: the same
    /// request and timeouts, never compressed.
    pub(crate) fn jf_get_file(&self, path: &str, headers: &[&str]) -> Option<http::Reply> {
        if !self.may_send() { return None; }
        http::request_bulk(&self.origin, &self.origin.api(path), Method::Get, headers)
    }
}

// The singleton that used to live here — `static PLEX: OnceLock<Client>`, `TOKEN_GEN`, `install`,
// `client`, `client_opt` — is now the registry in `servers.rs`. `client()`/`client_opt()` keep
// their exact signatures there and mean "the CURRENT server", so no call site outside `plex`
// changed.

// ---- urlenc_str — the percent-encoding choke point ----

/// RFC3986-unreserved passthrough; everything else → %XX, into a `String`. THE percent-encoder:
/// every Rust caller that needs one value encoded (re-exported as
/// `crate::catalog::urlenc_str`) come here, so the encoder lives in exactly one place. It began as
/// `pms::urlenc_str` and moved down when the data layer stopped being nameable from `plex`.
pub(crate) fn urlenc_str(src: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(src.len());
    for &ch in src.as_bytes() {
        if ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'.' | b'~') {
            out.push(ch as char);
        } else {
            out.push('%');
            out.push(HEX[(ch >> 4) as usize] as char);
            out.push(HEX[(ch & 15) as usize] as char);
        }
    }
    out
}

/// `(width, height)` read from a query's two named size parameters, both present and non-zero.
pub(crate) fn query_box(query: &str, width: &str, height: &str) -> Option<(u32, u32)> {
    let param = |name: &str| {
        query.split('&').find_map(|p| {
            let (k, v) = p.split_once('=')?;
            (k == name).then(|| v.parse::<u32>().ok()).flatten()
        })
    };
    let (w, h) = (param(width)?, param(height)?);
    (w > 0 && h > 0).then_some((w, h))
}

// ---- StreamUrl — the streaming return type ----

/// A built playback target for the raw demux/cue sockets. NOT a fetched response — the player
/// passes its origin and path straight to `nj_net::stream::http_open`. Range headers for seeks
/// are added by the player as `http_open`'s `extra`, never by this layer. `path` includes the
/// `?query&ApiKey`.
pub struct StreamUrl {
    /// Where the bytes come from ([`Origin`]) — copied from the [`Client`] that built this, so a
    /// stream target can never disagree with the control plane about which scheme, host and port
    /// it means.
    pub origin: Origin,
    pub path: String,
}

impl StreamUrl {
    /// The full `{scheme}://{authority}{path}` form — what `route` stores as the playback URL
    /// (the engine later splits it back with [`StreamUrl::parse`]).
    ///
    /// Byte-identical to the `format!("http://{host}:{port}{path}")` it replaced for a legacy
    /// plaintext origin, and correct for the two shapes that spelling could not express: an https
    /// origin, and a v6 literal (which must be BRACKETED in a URL and BARE at the resolver — see
    /// [`Origin`]).
    pub fn to_url(&self) -> String {
        format!("{}{}", self.origin.base(), self.path)
    }

    /// Parse an EXTERNAL full URL (the `/tmp/nativejelly-url` override) back into parts —
    /// replaces `player::engine::parse_stream_url`.
    ///
    /// **Total**, because its caller has no failure path: a garbage override has to come back as
    /// *something* to fail on at `http_open`. That is why it goes through [`super::origin::split`]
    /// rather than [`Origin::parse`] — the defaults are the ones this function has always had (no
    /// scheme means `http`, no port means 32400), and an undialable port becomes the default
    /// instead of wrapping into one nobody wrote down.
    pub fn parse(url: &str) -> StreamUrl {
        let (origin, path) = super::origin::split(url);
        StreamUrl {
            origin,
            path: if path.is_empty() {
                "/".into()
            } else {
                path.into()
            },
        }
    }

    /// The host to DIAL — bare, never bracketed. `nj_net::stream` takes this; a URL takes
    /// [`StreamUrl::to_url`].
    pub fn host(&self) -> &str {
        self.origin.host()
    }
    pub fn port(&self) -> i32 {
        self.origin.port()
    }
}

#[cfg(test)]
#[path = "client_compression_tests.rs"]
mod compression_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn a_client(machine: &str, token: &str) -> Client {
        Client::new(
            ServerId::from_raw(3),
            machine,
            Origin::http("10.0.0.1", 32400),
            token,
            "cid-42",
        )
    }

    /// PR #104 review: `encode_link`/`decode_link` and `encode_ip`/`decode_ip` are the ONE
    /// encode/decode pair for both fields — `Client`'s own atomics and `player::report`'s packed
    /// attempt snapshot both go through these instead of each keeping a private copy. Every
    /// `Location`/`IpVersion` value, plus `None`, must round-trip through its pair.
    /// Every read and write a screen or a worker makes of a server, and an item's artwork.
    #[cfg(feature = "devtriggers")]
    fn use_every_operation(client: &Client) {
        let _ = client.sections();
        let _ = client.friendly_name();
        let _ = client.find_by_guid("imdb://tt0000001");
        let _ = client.section_directory(1, "genre", None);
        let _ = client.metadata("1001");
        let _ = client.extras("1001");
        let _ = client.metadata_many(&["1001"]);
        let _ = client.children("1001");
        let _ = client.all_leaves("1001");
        let _ = client.scrobble("1001");
        let _ = client.unscrobble("1001");
        let _ = client.sidecar_subtitle("/library/streams/1", "srt");
        let _ = client.section_collections(1, 0, 10);
        let _ = client.collection("1001");
        let _ = client.search("ab", 5, 0);
        let _ = client.remove_from_continue_watching("1001");
        let _ = client.machine_identity();
        let art = client.image_transcode_path("/library/metadata/1001/thumb", 100, 150, false);
        let _ = client.fetch_built_outcome(&art);
    }

    /// Signing out forgets the seat while background work may still hold the client. It asks the
    /// server for nothing from then on: there is no other protocol to fall back to.
    #[cfg(feature = "devtriggers")]
    #[test]
    fn a_client_whose_sign_in_is_gone_sends_nothing() {
        let _serial = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        assert!(nj_net::net::global_init());
        let server = crate::catalog::rendezvous_test_support::Rendezvous::start(&[], |_| "{}".into());
        let client = crate::catalog::client_for(server.sid).unwrap();
        crate::catalog::rendezvous_test_support::guid(1001);
        crate::jf::seat::forget(client.origin());
        use_every_operation(client);
        let seen = server.seen();
        crate::catalog::reset_servers_for_test();
        assert_eq!(seen, Vec::<String>::new());
    }

    /// Nothing a Jellyfin server is sent carries a Plex header, the artwork requests included.
    #[cfg(feature = "devtriggers")]
    #[test]
    fn a_jellyfin_server_is_sent_no_plex_header() {
        let _serial = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        assert!(nj_net::net::global_init());
        let _ru = nj_platform::i18n::language_on_this_thread_for_test(nj_platform::i18n::Preference::Ru);
        let server = crate::catalog::rendezvous_test_support::Rendezvous::start(&[], |_| "{}".into());
        let client = crate::catalog::client_for(server.sid).unwrap();
        crate::catalog::rendezvous_test_support::guid(1001);
        use_every_operation(client);
        let (seen, headers) = (server.seen(), server.headers());
        crate::catalog::reset_servers_for_test();
        assert!(seen.iter().any(|path| path.starts_with("/Items/") && path.contains("/Images/Primary")), "{seen:?}");
        let plex: Vec<&String> = headers.iter().filter(|h| h.to_ascii_lowercase().starts_with("x-plex")).collect();
        assert_eq!(plex, Vec::<&String>::new());
    }

    #[test]
    fn link_and_ip_codes_round_trip_every_value() {
        for l in [None, Some(Location::Local), Some(Location::Remote)] {
            assert_eq!(decode_link(encode_link(l)), l, "link {l:?} did not round-trip");
        }
        for ip in [None, Some(IpVersion::V4), Some(IpVersion::V6)] {
            assert_eq!(decode_ip(encode_ip(ip)), ip, "ip {ip:?} did not round-trip");
        }
        // `0` is the shared unknown/`None` code for both fields, and an unrecognised code decodes
        // to `None` rather than panicking — a packed word can carry any `u8` in these bits.
        assert_eq!(encode_link(None), 0);
        assert_eq!(encode_ip(None), 0);
        assert_eq!(decode_link(0), None);
        assert_eq!(decode_ip(0), None);
        assert_eq!(decode_link(200), None);
        assert_eq!(decode_ip(200), None);
    }

    /// A `Client` is one server's identity plus its token, and every piece of it now arrives
    /// through the constructor — including the device id, which used to be read from the session
    /// FILE in here (a read that can also write). Nothing is resolved behind the caller's back,
    /// which is what makes the registry able to build one per server on a cold path.
    #[test]
    fn a_client_carries_the_identity_it_was_built_with() {
        let c = a_client("mach-A", "tok-a");
        assert_eq!((c.host(), c.port()), ("10.0.0.1", 32400));
        assert_eq!(
            c.origin().base(),
            "http://10.0.0.1:32400",
            "…and those two are one value now"
        );
        assert_eq!(c.machine_id(), "mach-A");
        assert_eq!(c.id(), ServerId::from_raw(3));
        assert_eq!(c.current_token(), "tok-a");
        assert_eq!(c.client_id(), "cid-42", "the device id that was passed in");
        // a client built outside the registry says so rather than claiming slot 0
        assert!(!Client::new(
            ServerId::UNSET,
            "",
            Origin::http("1.2.3.4", 32400),
            "t",
            "cid"
        )
        .id()
        .is_set());
    }

    /// A fresh client knows nothing about how it is reached, and says so rather than guessing a
    /// tier.
    #[test]
    fn a_client_starts_with_no_known_link_and_remembers_the_one_it_is_told() {
        let c = a_client("mach-A", "tok-a");
        assert_eq!(c.link(), None, "nothing has probed anything yet");
        assert_eq!(
            c.ip_version(),
            None,
            "nor has anything named an address family"
        );

        for l in [Location::Local, Location::Remote] {
            c.set_link(l);
            assert_eq!(
                c.link(),
                Some(l),
                "the tier must round trip through the atomic"
            );
        }
        c.set_connection(Location::Remote, Some(IpVersion::V4));
        assert_eq!(c.ip_version(), Some(IpVersion::V4));
        c.set_connection(Location::Local, Some(IpVersion::V6));
        assert_eq!(c.ip_version(), Some(IpVersion::V6));
        assert_eq!(IpVersion::of_host("192.0.2.1"), Some(IpVersion::V4));
        assert_eq!(IpVersion::of_host("2001:db8::1"), Some(IpVersion::V6));
        assert_eq!(IpVersion::of_host("server.example"), None);
    }

    /// The token generation is per-CLIENT (it was a process-global `TOKEN_GEN`). Two properties
    /// matter to `app::adapters::poster::built_key`'s token-baked memo, which is the only reader: a swap must
    /// MOVE this server's number and no other's, and two servers must never share a value — the
    /// memo compares one number, so identical generations across servers would let server B be
    /// served server A's memoised, token-bearing paths.
    #[test]
    fn a_token_swap_moves_this_clients_generation_and_no_other() {
        let (a, b) = (a_client("mach-A", "tok-a"), a_client("mach-B", "tok-b"));
        let (ga, gb) = (a.token_gen(), b.token_gen());
        assert_ne!(ga, gb, "distinct clients, distinct generations");
        let instance = a.instance_gen();
        assert_ne!(instance, b.instance_gen());

        a.set_token("tok-a2");
        assert_eq!(a.current_token(), "tok-a2");
        assert_ne!(a.token_gen(), ga, "the swapped client's generation moved");
        assert_eq!(a.instance_gen(), instance, "a token swap does not replace the client");
        assert_eq!(b.token_gen(), gb, "the other client's did not");
    }

    /// **A client's ORIGIN is the whole address; `host()`/`port()` are views on it.** Those two
    /// accessors are what ~30 call sites below this layer read, so they must keep answering
    /// exactly what they did as plain fields — including for the shapes the pair could not spell.
    #[test]
    fn a_clients_host_and_port_are_views_on_its_origin() {
        let tls = Origin::parse("https://nas.hash.plex.direct:32400").expect("parses");
        let c = Client::new(ServerId::UNSET, "m", tls, "t", "cid");
        assert_eq!(
            c.host(),
            "nas.hash.plex.direct",
            "the NAME a certificate is validated against"
        );
        assert_eq!(c.port(), 32400);
        assert!(c.origin().is_tls());

        // a v6 origin: bare at the resolver, bracketed in a URL. `host()` is the resolver's half.
        let v6 = Client::new(
            ServerId::UNSET,
            "m",
            Origin::http("2001:db8::1", 32400),
            "t",
            "cid",
        );
        assert_eq!(v6.host(), "2001:db8::1");
        assert_eq!(v6.origin().authority(), "[2001:db8::1]:32400");
    }

    /// `StreamUrl`'s two halves answer two different questions: [`StreamUrl::to_url`] is what
    /// `route` STORES (a URL string) and [`StreamUrl::host`] is what `nj_net::stream` DIALS. The
    /// engine really does round-trip the stored string through [`StreamUrl::parse`], so that trip
    /// is graded rather than assumed — and the `to_url` bytes are pinned, because a change there
    /// is a change to every playback URL in the app.
    #[test]
    fn a_stream_url_round_trips_through_the_string_route_stores() {
        let su = StreamUrl {
            origin: Origin::http("10.0.0.1", 32400),
            path: "/Videos/a/stream.mkv?ApiKey=t".into(),
        };
        assert_eq!(
            su.to_url(),
            "http://10.0.0.1:32400/Videos/a/stream.mkv?ApiKey=t"
        );

        let back = StreamUrl::parse(&su.to_url());
        assert_eq!((back.host(), back.port()), ("10.0.0.1", 32400));
        assert_eq!(back.path, su.path);
        assert_eq!(back.to_url(), su.to_url());
    }

    /// The two shapes `StreamUrl` could not previously express. Nothing calls it with either yet —
    /// they are here so the transport lane inherits a splitter that is already right, and so the
    /// v6 case cannot regress to the old reading, which took `[` as the entire host.
    #[test]
    fn a_stream_url_understands_https_and_a_bracketed_v6_literal() {
        let s = StreamUrl::parse("https://nas.hash.plex.direct:32400/video/x?a=1");
        assert!(s.origin.is_tls());
        assert_eq!(
            (s.host(), s.port(), s.path.as_str()),
            ("nas.hash.plex.direct", 32400, "/video/x?a=1")
        );
        assert_eq!(s.to_url(), "https://nas.hash.plex.direct:32400/video/x?a=1");

        let v6 = StreamUrl::parse("http://[2001:db8::1]:32400/p");
        assert_eq!(
            v6.host(),
            "2001:db8::1",
            "the resolver never sees the brackets"
        );
        assert_eq!(
            v6.to_url(),
            "http://[2001:db8::1]:32400/p",
            "…and the URL always carries them"
        );
    }

    /// The defaults `player::engine::parse_stream_url` had and this inherited: no scheme means
    /// http, no port means 32400, and no path at all means `/` — a bare host is a request for the
    /// server's root, not for the empty string. The `/tmp/nativejelly-url` override is written by
    /// hand, so all three are reachable.
    #[test]
    fn a_stream_url_keeps_the_defaults_the_override_trigger_relies_on() {
        let bare = StreamUrl::parse("192.0.2.10");
        assert_eq!(
            (bare.host(), bare.port(), bare.path.as_str()),
            ("192.0.2.10", 32400, "/")
        );
        assert_eq!(StreamUrl::parse("192.0.2.10/x").port(), 32400);
        assert_eq!(
            StreamUrl::parse("http://192.0.2.10:8020/f.mkv").port(),
            8020
        );
    }

    /// A Jellyfin client at `url`, its origin registered as a Jellyfin seat. Each test passes its
    /// own host: the seat table is process-wide, keyed by origin.
    fn a_jf_client(url: &str) -> Client {
        let origin = Origin::parse_server(url).expect("a server url");
        crate::jf::seat::register_with(&origin, Default::default());
        Client::new(ServerId::from_raw(5), "", origin, "tok", "cid-42")
    }

    /// Artwork requests reach Jellyfin through this one call, and Jellyfin reads no `X-Plex-*`.
    #[test]
    fn an_artwork_request_carries_no_plex_header() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("accept the artwork request");
            let mut request = Vec::new();
            let mut chunk = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut chunk).expect("read the artwork request");
                assert!(n > 0, "the request ended before its headers did");
                request.extend_from_slice(&chunk[..n]);
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nart")
                .expect("answer the artwork request");
            String::from_utf8(request).expect("ascii request")
        });
        let c = a_jf_client(&format!("http://127.0.0.1:{port}"));
        assert_eq!(c.fetch_built_outcome(JF_POSTER), ArtFetch::Bytes(b"art".to_vec()));
        let request = server.join().expect("the server thread");
        assert!(request.starts_with(&format!("GET {JF_POSTER} ")), "{request}");
        assert!(!request.to_ascii_lowercase().contains("x-plex"), "{request}");
    }

    const JF_ITEM: &str = "/Items/a11101000002b443b0ffffffff000000/Images/Primary";
    const JF_POSTER: &str = concat!(
        "/Items/a11101000002b443b0ffffffff000000/Images/Primary",
        "?maxWidth=300&maxHeight=450&quality=90",
        "&tag=-2ELfPLauD51cG9zdGVyL3NtYWxsL3R0NDUzNjgyNDAvaW1n"
    );

    /// Jellyfin artwork used to be refetched every time a poster left graphics memory, because
    /// only Plex's `/photo/:/transcode` requests were given a place in the artwork cache.
    #[test]
    fn tagged_jellyfin_artwork_has_an_artwork_cache_key_and_untagged_has_none() {
        let c = a_jf_client("https://jf-art-tagged.test/jellyfin");
        assert!(c.artwork_cache_key(JF_POSTER).is_some(), "a tagged poster is cached");
        let untagged = format!("{JF_ITEM}?maxWidth=300&maxHeight=450&quality=90");
        assert!(
            c.artwork_cache_key(&untagged).is_none(),
            "an untagged poster could change under its key"
        );
    }

    /// Anything that changes the picture changes the key; what only re-spells the request does not.
    #[test]
    fn a_jellyfin_artwork_key_follows_the_picture_and_not_the_spelling() {
        let c = a_jf_client("https://jf-art-keys.test/jellyfin");
        let key = c.artwork_cache_key(JF_POSTER).unwrap();
        for other in [
            JF_POSTER.replace("tag=-2EL", "tag=-3EL"),
            JF_POSTER.replace("maxWidth=300", "maxWidth=301"),
            JF_POSTER.replace("maxHeight=450", "maxHeight=451"),
            JF_POSTER.replace("quality=90", "quality=80"),
            JF_POSTER.replace("/Primary?", "/Backdrop?"),
            JF_POSTER.replace("a111010", "b111010"),
            format!("{JF_POSTER}&format=Png"),
        ] {
            assert_ne!(key, c.artwork_cache_key(&other).unwrap(), "{other}");
        }
        let same = format!(
            "{JF_ITEM}?tag=-2ELfPLauD51cG9zdGVyL3NtYWxsL3R0NDUzNjgyNDAvaW1n\
             &quality=90&api_key=secret&maxHeight=450&maxWidth=300"
        );
        assert_eq!(
            key,
            c.artwork_cache_key(&same).unwrap(),
            "order and api_key do not name a picture"
        );

        let at_root = a_jf_client("https://jf-art-keys.test");
        let elsewhere = a_jf_client("https://jf-art-keys-2.test/jellyfin");
        assert_ne!(
            key,
            at_root.artwork_cache_key(JF_POSTER).unwrap(),
            "a mount is part of where the server is"
        );
        assert_ne!(
            key,
            elsewhere.artwork_cache_key(JF_POSTER).unwrap(),
            "another server's picture is another picture"
        );
    }

    /// An avatar is artwork too, under the same rule; a request that is not artwork is never kept.
    #[test]
    fn jellyfin_avatars_are_kept_and_other_requests_are_not() {
        let c = a_jf_client("https://jf-art-avatar.test/jellyfin");
        let avatar = "/UserImage?userId=u1&maxWidth=96&maxHeight=96&quality=90";
        assert!(c.artwork_cache_key(&format!("{avatar}&tag=abc")).is_some());
        assert!(c.artwork_cache_key(avatar).is_none());
        assert!(c.artwork_cache_key("/Items/abc/PlaybackInfo?tag=x").is_none());
        assert!(c.artwork_cache_key(JF_ITEM).is_none());
    }
}

/// What [`Client::fetch_built_outcome`] found: bytes, an HTTP status outside 2xx, or no
/// completed response at all (transport — refused, timed out, refused by this build's own
/// plaintext-credential rule, or a client that may not send yet).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ArtFetch {
    Bytes(Vec<u8>),
    Status(i32),
    NoResponse,
}
