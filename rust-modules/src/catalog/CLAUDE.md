# catalog/ — the catalog facade (Plex-shaped DTOs over Jellyfin)

This is **`catalog::Client`**: the typed data layer screens, stores and the player speak.
Field names (`ratingKey`, `MediaContainer`, `Metadata`, hub identifiers such as `home.continue`)
are the screenshot/replay contract, not a protocol of their own. **Product traffic is Jellyfin** —
implemented in `crate::jf` (REST + convert) and installed after `screens/jf_login.rs`. A client
whose sign-in is gone has no `jf()`: its operations fail and send nothing.

The client is `client.rs` (one server) and the registry that holds them is `servers.rs`.
Library/hubs/metadata reads (`library.rs`/`hubs.rs`/`models.rs`) and playback ops (`transcoder.rs`,
`timeline.rs`) stay here as the facade; `route/` holds playback *state* (`decision.rs`) + policy
(`plan.rs`), never a query string. Jellyfin endpoints belong in `jf/`.

## The guiding principle: direct-play first

The whole point of this client is that **the TV plays the library natively**. Prefer a **direct-play**
part over a transcode wherever the TV can decode it; when a transcode is unavoidable, request it as a
**progressive stream the existing demuxer already handles** (H264+AC3 MKV) rather than inventing a new
container/codec path. Every "just transcode it" shortcut pushes work onto the server *and* degrades
quality — reach for it only when direct-play genuinely can't work. See `[[server-hevc-encode-gating]]`
and the `soft-subs` note below for why "direct-play everything" keeps paying off.

## More than one server: the registry (`servers.rs`)

**A second server is not a second address, it is a second AUTHORITY** — its own identifier, its
own token, its own `ratingKey` space and its own watch state (`docs/shared-servers.md`). So this
layer is keyed on servers, not on one host and port.

`client()` and `client_opt()` still mean what they always did, they just mean **the CURRENT
credential-eligible server** now — which is why nothing outside `catalog/` changed when the
`OnceLock<Client>` singleton became a table. `client_for(id)` is the multi-server addition;
`register_origin(machine_id, &Origin, token, ConnectionFacts)` puts a server
in the table. **`install(&Origin, token, ConnectionFacts)` is the SESSION
path** (boot, sign-in, switching user) and retargets when the origin may carry a credential — it
grew the `ConnectionFacts` parameter in #95 step 8: `ConnectionFacts{tier, ip}` is
applied to the published `Client` INSIDE the same registration write that creates or re-points its
slot, never as a separate post-hoc `set_link`/`set_connection` call a caller could forget or a
re-point could race. `None` in either field means **leave unchanged**, not "set unknown" — a
same-origin retoken that knows nothing new about the connection passes `ConnectionFacts::default()`
and the client's prior tier/IP survive; only a re-point (a genuinely fresh `Client`, which
`Client::new` starts at `LINK_UNKNOWN`/`IP_UNKNOWN` regardless) or an explicit `Some` actually
changes what's stored. `register_origin` takes `ConnectionFacts` directly rather than keeping a
connection-less twin beside it; `register_captured_origin_with_connection` is the `pub(crate)` seam
that carries it through `auth::install_captured_registry` (the primary, and the dev trigger's
extras); it derives the IP family from the candidate's own advertised `address`, never `Origin::host()` —
a `plex.direct` origin's host is a certificate NAME `IpVersion::of_host` cannot parse as a literal,
which is why that used to read `unknown` on almost every real boot (issue #95's R3(a)).

**A server's address is an `Origin` — scheme + host + port — and it is PARSED FROM A URL, never
assembled from an address.** `net/origin.rs` is the type and the reasoning (it lives in the
transport so the transport can read it; `catalog/origin.rs` re-exports it and keeps
`CredentialPolicy`). A certificate is issued for a name, so a control plane carrying only an address
cannot validate one. Two invariants come with it: `Origin::host()` is **always unbracketed** (it is
the `getaddrinfo` node) while `Origin::authority()` **always** brackets a v6 literal (it is URL
serialization). `register(machine_id, host, port, token)` and `Origin::http(host, port)` assume
cleartext, which makes them the grep for such places. `http.rs` sends an HTTPS origin through
libcurl, and playback keeps the scheme too: `StreamUrl` preserves it and `ff.rs` selects
`stream.rs` for plaintext or `curlio.rs` for HTTPS.

A server's name is resolved through DNS like any other. `/tmp/nativejelly-nowan` makes every name
fail as a dead resolver would, which is how a LAN with its uplink down is reproduced on a desk.

**"May a credential go to this origin" has ONE answer: `grant::credential_allowed`** (or
`grant::allowed_under` where a pure function receives the policy). It is the build's
`CredentialPolicy` OR a live `PlaintextGrant` for that exact origin. Whoever puts a particular
SERVER's token on an origin asks `grant::allowed_for(policy, machine_id, origin)`. Nothing else asks `CredentialPolicy::may_carry_credential` or
`Origin::is_tls` for a credential decision — `grep -rn may_carry_credential src/` finds only
`grant.rs` (plus doc links). A grant is minted only by `jf::plaintext`, after the person allowed it
and the server's anonymous `/System/Info/Public` named it at that origin (`grant`'s module doc). It is never persisted; ending one re-grades the registry (`servers::regrade_credentials`
blanks every client a grant was carrying, `ON_GRANT`).

Slots are keyed on `machineIdentifier` because that is the only identity that survives a server
changing address — and a registration that has *learned* an id **adopts** an address-only slot
instead of adding a second one for the same machine.

Three design choices carry the weight, and each is a prevented bug rather than a preference:

- **An atomic-pointer table, not an `RwLock`.** `client()` is a HOT path: `app::adapters::poster::built_key`
  calls it **three times per key, for every visible art tile, every frame** (~25–40 tiles × 60 fps).
  A read is one relaxed load, one acquire load, a deref — no lock, no refcount, no allocation. An
  `RwLock` would add an atomic RMW pair per call plus a fairness stall every time a login writes,
  and an `Arc` would change every call site's type to buy a refcount bump per tile per frame.
- **Each slot's `Client` is LEAKED, deliberately.** That is what makes handing out `&'static
  Client` sound without an `Arc`: the reference a worker took at frame N must still be valid when a
  re-point lands at frame N+1 with that worker mid-request. Re-pointing publishes a NEW leaked
  `Client` over the pointer, so the worst case for the old reference is **one request sent to where
  that server used to be** — never a dangling pointer, which is the failure that has no debugger on
  this device. The leak is bounded: a handful of small structs, written on login / profile switch /
  server switch, never per frame.
- **Token generations come from a process-global sequence, so no two clients ever share one.**
  `token_gen` was a single process-wide counter, which cannot express "server B's token changed".
  Its only reader is `app::adapters::poster::built_key`'s memo and that memo compares **one number** — so two
  servers whose generations happened to agree would mean that the moment `client()` started
  answering with B, the memo said nothing had changed and served B its cards from **A's memoised,
  token-bearing paths**. Uniqueness makes "did this number move" also answer "is this even the same
  server".

## Granted, pinned, reachable — three states, and never the same question

The whole shared-source feature rests on keeping these apart:

- **granted** — the server is registered with a credential of its own. Not a setting of ours.
- **pinned** — the only thing the USER controls, it governs **every browsing surface**, and it is
  **per profile**. The user reads it as **Favorite libraries**; the identifier and the
  persisted `Session::home_pins` key keep their names on purpose (renaming the key would break
  rollback, not upgrade). It governed **Home alone** until 2026-09-05 and this paragraph said so;
  the owner's direction was that the setting affects the whole app. What reads it: Home's shelves,
  the top tab STRIP (a type with no favourite library draws no pill), and the Library's Sources
  picker. What does NOT: the browse grid, sort, the A–Z rail and the item pages, which are all
  downstream of a library you already chose — and **Search**, which stays grant-scoped and only
  RANKS favourites first, because a browsing preference is not an authorization boundary and
  removing results would invent a false negative for a film the user owns and can play. The
  unscoped list survives as `browse::all_source_rows`, which is the Favorite libraries editor's, and
  is the only way a non-favourite comes back. The rules are `pins.rs` (pure); the store is keyed by
  the profile's `uuid`; the page that edits them is `screens::onboard`'s owned `OnboardScreen`, a
  page of the Settings family (`SettingsPage::Favourites` — the enum lives in `screens/family.rs`, not
  `screens/settings.rs`). Owner's ruling, 2026-08-21 — "it
  is separate for each profile" — and it hung off the whole `Session` (one per install) before that.
- **reachable** — a fact about NOW: something answered at one of its addresses, *as the right
  machine*. It changes while nobody touches anything, and it is never a reason to forget the grant
  or the pin.

Collapsing any two of them produces a specific wrong behaviour rather than a vague one. A `401`
read as "unreachable" sends the user to the router when the fix is to sign in again. An unreachable server read as un-granted drops the
source out of the Sources list, so there is nothing left to retry.
A pinned-but-dead source drawn as a shelf is a spinner that never ends — the design's answer is that
a dead source is **absent** from Home and states itself in its own library section instead.

## Gotchas that bite (all verified in code)

- **A standard hub's title is the app's own.** `hub_title::localized_hub_title` is the ONE table
  Home's merge (`catalog_fetch`) and a library's shelves (`browse::section_hubs`) both call, scoped
  by `hub_title::Scope` (`Home` / `Section`): a recognized hub identifier gets a localized string
  (on Home, "Recently Added Movies" for the only shelf of its type and "Recently Added in
  {library}" otherwise), and an unrecognized one keeps the title it came with. A collection's name
  is the server's, like a film's title, and does not go through the table.
- **A ceiling is answered by the transcode FLAVOR *first*, and only then by a parameter.** A
  **user-chosen** ceiling (`route::Quality`, the picker in the player's `…` menu, for LG checklist
  #43 CASE1) makes `route::quality_policy` deny direct play *and* the container remux — the remux is
  the half that is easy to miss, since it copies the codecs and deliberately sends no cap, i.e. the
  same bytes at the same rate one layer down — and only once both are denied does a rate reach the
  WIRE. Note `TranscodeSpec`'s `ceiling` field itself rides EVERY spec, remux included —
  `transcode_query` reads it on the re-encode branch alone, and the remux branch's silence is an
  invariant a host test pins, not a `None` you can rely on. A number that is not preceded by a
  flavour refusal does nothing at all, because the flavour it would have bound is the one with no
  encoder in it.
- **Capture the server at the SPAWN SITE**, the rule the multi-server work inherits from
  `route::ResolveEnv` — whose doc says why in general: a worker reads no `static mut`, because the
  main thread reassigns those under it. "Which server is current" is exactly such a value, and a
  worker that asks *after* the user switched lands an answer belonging to the other machine's
  `ratingKey` space. Pass a `ServerId` (or the `&'static Client`) in with the job. One narrow
  exception exists today and is worth knowing rather than copying: `build_stream` reads
  `client_opt()` on the resolve worker. That is sound — the registry read is atomic and its clients
  are never freed — but it means "the current server", not "the server this play started from", and
  it is the line to change when a play can begin on a server that is not current.

- **The deserializers are lenient** (`de_i64`/`de_f64` and friends in `models.rs`): a strict
  field that meets a string or `null` fails the whole `MediaContainer`, not one field. A new model
  field uses the lenient adapter.
- **The session file has several writers and exactly one door for changing part of it.** `session.rs`'s
  `update(|s| …)` does the read-modify-write under the module's own lock and writes through a
  sibling tmp + `rename`; `save` is a whole-file REPLACE that only tests use. Reach for `update` for anything that touches one field — the roster,
  the search terms — because the others are workers and the two failures are both silent: a lost
  update resumes the next boot as the wrong profile, and a torn `O_TRUNC` write is an unparseable
  file, which is a sign-in on the next boot rather than a stale roster. The lock (`IO`) is held
  across the write's `sync_all`, so **nothing per-frame may take it directly** — but a per-frame
  reader may now call `session::peek()`, because `peek()` is backed by a live in-memory read
  cache, not a per-call file transaction.
- **`session::peek()` is a write-through cache over the persisted session, not a fresh read.** A
  hit is one uncontended `Mutex` lock and an `Arc<Session>` clone — no `IO`, no helper round trip —
  which is what makes it safe to call every frame (`player::preview::enabled` does). The invariants
  that keep it correct, all in `session.rs`'s module doc and worth knowing before touching either
  the cache or a write path:
  - Cached records come from completed reads or durable writes under `IO`. `Revoked` separately
    suppresses credentials immediately during a queued sign-out, even if its disk clear fails.
    Reads and preference edits preserve it; only an explicit proven credential write ends it.
  - Only `session.rs` writes the session domain of the record; every `persistence::commit_*`/
    `write_session`/`commit_cleared` caller updates the cache through a read install, proven-write
    install, cache drop, or local revocation. Read installs cannot undo revocation.
  - `peek` never takes `IO`, including on a miss. It returns the previous snapshot and schedules
    one refresh on `storage_worker`'s bounded FIFO. The worker reads and installs under `IO`,
    then advances a visible-session generation only if the served content changed. The bridge
    observes it and invalidates on the frame thread. Cached views also observe it through
    `VisibleSessionWatch` (or include `visible_generation()` in their cache key) and rebuild;
    invalidating drawing alone cannot refresh a retained value. `peek_settled()` keeps transient
    reads distinct from an authoritative empty session. Unchanged retries remain quiet. A queued
    read cannot overwrite a newer write or sign-out.
  - Writers never read the cache to decide what to write — they always re-read the authority under
    `IO` first (the fence/OCC check), then install their own proven outcome. A miss can therefore
    never overwrite a newer concurrent write.
  - A `Locked`/`Blocked` read (keymanager unavailable, a helper hiccup) is cached only
    transiently, for `LOCKED_RETRY` (about a second) after completion — never latched forever the way a naive
    per-field cache once was (the bug PR #120's stopgap shipped and this cache replaced).
  - Sign-out (`clear()`) drops the cached `Arc` immediately; the tokens it held must not remain
    reachable in memory after a sign-out just because nothing had overwritten the cache yet.
  - `catalog::session::async_persistence`'s Stage B coordinator is unwired and keeps its own,
    separate `CACHE` today; when it is wired up, it must install into/drop the cache above
    (`install_locked`/`drop_cache_locked`, under `IO`) instead of maintaining a second copy of the
    session.
- **Subtitles: the client renders them, and a conversion burns only what it must.** Direct play
  draws the file's own track. A conversion asks for the selected subtitle and the PlaybackInfo
  answer says how it arrives (`MediaStream.DeliveryMethod` → `jf::playback::SubtitleDelivery`): a
  text track as the server's extracted file (`External`, drawn by the sidecar renderer), a bitmap
  track muxed into the converted Matroska (`Embed`, ordinal 0 of the output), or burned
  (`Encode`). The ask never forces a burn. `docs/jellyfin-playback.md` "Subtitles" has the table.

## Where the bytes go next

This layer only *decides and locates*; the actual byte stream (direct-play or transcode) is pulled
through `stream.rs` or `curlio.rs`, demuxed by `ff.rs`, and fed to Starfish by the `player/` engine
— see `player/CLAUDE.md` for the Load-payload/codec and subtitle-rendering rules on the other side
of the handoff. The old hand-rolled `mkv.rs` path is retired.
