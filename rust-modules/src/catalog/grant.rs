//! **May a credential go to this origin — the ONE answer, and the plaintext grants behind it.**
//!
//! Every layer that puts a token on a request asks [`credential_allowed`] (or, in a pure
//! function that receives the build's policy as a parameter, [`allowed_under`]): the registry
//! when it admits an origin. The control-plane transport (`crate::http`) and the media plane
//! (`crate::curlio`, `crate::stream_redirect`'s plaintext hops, the player's stream start) hold a
//! request and ask [`request_allowed_under`]. Nothing else re-derives the rule, and nothing asks `Origin::is_tls` for a credential
//! decision on its own.
//!
//! ## The rule
//!
//! A TLS origin may always carry a credential. A plaintext origin may when the BUILD allows it
//! ([`CredentialPolicy::AllowPlaintext`], developer builds only — [`CredentialPolicy::build`] is
//! still the only `cfg!` for this), or when a live [`PlaintextGrant`] names that exact origin. A
//! store build therefore sends a token over plaintext to exactly the origins the person consented
//! to, on the network and under the identity they consented on — and to nothing else.
//!
//! ## What a grant is bound to
//!
//! A grant is minted by `crate::jf::plaintext` ([`mint_jellyfin`]): the person consented to that
//! server (by its own id) at that exact origin, and the anonymous `/System/Info/Public` at that
//! origin answered with that id under the current generations. It names:
//!
//! * the server, by [`jellyfin_machine`];
//! * the exact plaintext origin — scheme, host and port — that verified. The grant admits that
//!   origin for the client the registry holds there whatever machine id that slot carries — a
//!   Jellyfin install registers by address, with no machine id — because the origin itself is what
//!   was verified;
//! * the **identity generation** it was minted under ([`identity_changed`]: a sign-in, a user
//!   switch, a sign-out);
//! * the **network generation** it was minted under ([`network_changed`]: the app returning to the
//!   foreground, where nothing proves the television is still on the network it consented on).
//!
//! A grant whose generations are not the current ones is dead: it admits nothing, and the table
//! drops it. Nothing about a grant is persisted: the consent is (`crate::jf::store`), and the
//! server is proved again before the next one is minted.
//!
//! ## Revocation
//!
//! [`revoke`], [`identity_changed`] and [`network_changed`] change the table at once, and the
//! authority is asked when a request STARTS: every request that starts after the change — queued,
//! retried, a cached token-bearing URL, a media reopen — is refused at the transport, and the
//! registry re-grades every published client ([`super::servers::regrade_credentials`]), blanking
//! the token of any whose origin may no longer carry one. A request already on the wire is not
//! interrupted: it completes (or fails) with the credential it started with, and nothing after it
//! gets a new one. Nothing here watches the network itself — the platform offers this app no
//! network-change signal it subscribes to — so the foreground return is the one continuity break
//! treated as a new network.
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

use super::origin::{CredentialPolicy, Origin, Scheme};

/// The generations a grant is bound to — captured by the verifying worker when it starts, so a grant
/// it mints after the identity or the network moved is dead on arrival.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GrantScope {
    identity: u64,
    network: u64,
}

impl GrantScope {
    /// Is `other` on the same network generation — nothing since suggests the television moved?
    pub(crate) fn same_network(self, other: GrantScope) -> bool {
        self.network == other.network
    }
}

/// One consented plaintext origin. Never persisted; see the module doc.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlaintextGrant {
    scope: GrantScope,
    machine_id: String,
    origin: Origin,
    /// A Jellyfin grant ([`mint_jellyfin`]): it admits its origin for whatever machine id the
    /// registry's slot there carries.
    by_origin: bool,
}

static GRANTS: Mutex<Vec<PlaintextGrant>> = Mutex::new(Vec::new());
/// How many grants the table holds — the lock-free fast path: a household that never consented
/// (every household but the few this exists for) answers every request with one relaxed load.
static COUNT: AtomicUsize = AtomicUsize::new(0);
static IDENTITY: AtomicU64 = AtomicU64::new(1);
static NETWORK: AtomicU64 = AtomicU64::new(1);
/// Bumped whenever anything a consent surface reads moves — the grant table, the generations — so a
/// reader polling it every frame takes no lock until something did.
static REVISION: AtomicU64 = AtomicU64::new(1);

fn moved() {
    REVISION.fetch_add(1, Ordering::AcqRel);
}

/// The current revision of everything this module publishes; see [`REVISION`].
pub(crate) fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}

/// The generations a grant minted NOW would be bound to.
pub(crate) fn scope() -> GrantScope {
    GrantScope {
        identity: IDENTITY.load(Ordering::Acquire),
        network: NETWORK.load(Ordering::Acquire),
    }
}

/// **May a credential go to `origin` — the live answer**, under the build's own policy, for a
/// caller that holds a URL rather than a server. A grant admits its origin whichever server it was
/// minted for.
pub fn credential_allowed(origin: &Origin) -> bool {
    allowed_under(CredentialPolicy::build(), origin)
}

/// [`credential_allowed`] with the policy supplied — for the pure functions that receive the
/// build's policy as a parameter, and their tests. The grant half is always the live table.
pub(crate) fn allowed_under(policy: CredentialPolicy, origin: &Origin) -> bool {
    policy.may_carry_credential(origin) || (!origin.is_tls() && granted(None, origin))
}

/// [`allowed_under`] for one request, asked by the transport. A media URL's origin is the bare address ([`Origin::root`])
/// and the path its server lives under is part of the request's own path, so a grant for a server
/// under a path also admits the requests below that path. Below it only: another server at the same
/// address, under another path, was not allowed anything. A path that whoever answers could read as
/// leading elsewhere (`/jellyfin/../other`) is not below it.
pub(crate) fn request_allowed_under(policy: CredentialPolicy, origin: &Origin, path: &str) -> bool {
    if allowed_under(policy, origin) {
        return true;
    }
    if origin.is_tls() || !origin.mount().is_empty() || COUNT.load(Ordering::Acquire) == 0 {
        return false;
    }
    let bare = path.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    if ["..", "//", "\\", "%2e", "%2f", "%5c"].iter().any(|odd| bare.contains(odd)) {
        return false;
    }
    let now = scope();
    let grants = GRANTS.lock().unwrap_or_else(|e| e.into_inner());
    grants.iter().any(|g| g.scope == now && g.origin.root() == *origin && g.origin.relative(path).len() < path.len())
}

/// **May `machine_id`'s credential go to `origin`** — the question for whoever is about to put a
/// server's own token on an origin: registry admission (`super::servers`).
pub(crate) fn allowed_for(policy: CredentialPolicy, machine_id: &str, origin: &Origin) -> bool {
    policy.may_carry_credential(origin) || granted_now(machine_id, origin)
}

/// **May a REMEMBERED origin carry a credential** — an address read back from the session file. The
/// build's policy alone: a grant is re-proved by asking the server who it is, never assumed from a
/// remembered address.
pub(crate) fn remembered_allowed(policy: CredentialPolicy, origin: &Origin) -> bool {
    policy.may_carry_credential(origin)
}

/// Does `machine_id`'s credential at `origin` rest on a grant — `policy` alone refuses it and a
/// live grant admits it? The registry records this per slot so a revocation re-grades exactly the
/// slots a grant was carrying, whatever the build's own policy.
pub(crate) fn rests_on_grant(policy: CredentialPolicy, machine_id: &str, origin: &Origin) -> bool {
    !policy.may_carry_credential(origin) && granted_now(machine_id, origin)
}

/// Is `machine_id` at `origin` admitted by a live grant right now (the grant half of
/// [`allowed_for`] alone)?
pub(crate) fn granted_now(machine_id: &str, origin: &Origin) -> bool {
    !origin.is_tls() && granted(Some(machine_id), origin)
}

fn granted(machine_id: Option<&str>, origin: &Origin) -> bool {
    if COUNT.load(Ordering::Acquire) == 0 {
        return false;
    }
    let grants = GRANTS.lock().unwrap_or_else(|e| e.into_inner());
    admits(&grants, scope(), machine_id, origin)
}

/// Pure: does any grant in `grants` admit `origin` at `now` — for `machine_id` when one is named?
/// Only a grant minted under the current generations counts, and only for its exact origin —
/// scheme, host and port.
/// A Plex grant admits only its own server, and an empty `machine_id` names no server; a Jellyfin
/// grant admits its verified origin for whichever slot holds it.
fn admits(grants: &[PlaintextGrant], now: GrantScope, machine_id: Option<&str>, origin: &Origin) -> bool {
    grants.iter().any(|g| {
        g.scope == now
            && g.origin == *origin
            && machine_id.is_none_or(|m| g.by_origin || (!m.is_empty() && g.machine_id == m))
    })
}

/// Why [`mint_jellyfin`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MintRefusal {
    /// The origin is not plaintext — TLS needs no grant, and must never be recorded as one.
    NotPlaintext,
    /// The identity or the network moved since the minting worker started.
    Stale,
    /// No server is named.
    NotConsented,
}

/// The grant table's name for a Jellyfin server: its own id, normalized, in a namespace no Plex
/// `machineIdentifier` can collide with.
pub(crate) fn jellyfin_machine(server_id: &str) -> String {
    format!("jf:{server_id}")
}

/// **Mint a Jellyfin grant** for the server `server_id` (normalized) at the plaintext `origin`, at
/// the `scope` the verifying worker captured before it asked the server who it is. The caller has
/// established both halves of the evidence: the person's consent
/// for this server at this origin, and the anonymous answer naming this server there. A server
/// holds one grant: a new origin replaces the old one.
pub(crate) fn mint_jellyfin(scope: GrantScope, server_id: &str, origin: &Origin) -> Result<(), MintRefusal> {
    if origin.scheme() != Scheme::Http {
        return Err(MintRefusal::NotPlaintext);
    }
    if server_id.is_empty() {
        return Err(MintRefusal::NotConsented);
    }
    let machine_id = jellyfin_machine(server_id);
    let mut grants = GRANTS.lock().unwrap_or_else(|e| e.into_inner());
    if scope != self::scope() {
        return Err(MintRefusal::Stale);
    }
    let fresh = PlaintextGrant { scope, machine_id: machine_id.clone(), origin: origin.clone(), by_origin: true };
    let already = grants.contains(&fresh);
    let before = grants.len();
    grants.retain(|g| g.machine_id != machine_id && g.scope == scope);
    let replaced = grants.len() != before && !already;
    grants.push(fresh);
    COUNT.store(grants.len(), Ordering::Release);
    drop(grants);
    moved();
    if replaced {
        super::servers::regrade_credentials();
    }
    if !already {
        nj_base::eventlog::log(&format!(
            "security: consented plaintext credentials for one Jellyfin server at {}",
            origin.log_form()
        ));
    }
    Ok(())
}

/// The plaintext origin `machine_id` is credentialed at right now, if any — what Settings shows as
/// "Connected without encryption".
pub(crate) fn granted_origin(machine_id: &str) -> Option<Origin> {
    if COUNT.load(Ordering::Acquire) == 0 {
        return None;
    }
    let now = scope();
    let grants = GRANTS.lock().unwrap_or_else(|e| e.into_inner());
    grants.iter().find(|g| g.scope == now && g.machine_id == machine_id).map(|g| g.origin.clone())
}

/// **Revoke `machine_id`'s grant now** — consent withdrawn in Settings. Returns whether there was one.
pub(crate) fn revoke(machine_id: &str) -> bool {
    let removed = retain(|g| g.machine_id != machine_id);
    if removed {
        nj_base::eventlog::log("security: plaintext credentials withdrawn for one server");
    }
    removed
}

/// The signed-in identity changed (a sign-in, a user switch, a sign-out): every grant is dead from
/// this instant.
pub(crate) fn identity_changed() {
    #[cfg(test)]
    nj_base::testlock::assert_held("the plaintext grant table (identity_changed)");
    IDENTITY.fetch_add(1, Ordering::AcqRel);
    if retain(|_| false) {
        nj_base::eventlog::log("security: plaintext credentials withdrawn — identity changed");
    }
    moved();
}

/// The television may be on a different network (the app returned to the foreground): every grant is
/// dead from this instant. `app::jf_login::step_plaintext` proves the active user's server again and
/// mints anew, without asking.
pub(crate) fn network_changed() {
    #[cfg(test)]
    nj_base::testlock::assert_held("the plaintext grant table (network_changed)");
    NETWORK.fetch_add(1, Ordering::AcqRel);
    if retain(|_| false) {
        nj_base::eventlog::log("security: plaintext credentials withdrawn — network continuity unknown");
    }
    moved();
}


/// Keep only the grants `keep` accepts; when any went, re-grade the registry so no published
/// client keeps a token its origin may no longer carry. Returns whether any went.
fn retain(keep: impl Fn(&PlaintextGrant) -> bool) -> bool {
    let mut grants = GRANTS.lock().unwrap_or_else(|e| e.into_inner());
    let before = grants.len();
    grants.retain(|g| keep(g));
    let removed = grants.len() != before;
    COUNT.store(grants.len(), Ordering::Release);
    drop(grants);
    if removed {
        super::servers::regrade_credentials();
        moved();
    }
    removed
}

/// Empty the table (the generations keep counting). Under [`nj_base::testlock::serial`].
#[cfg(test)]
pub(crate) fn reset_for_test() {
    nj_base::testlock::assert_held("the plaintext grant table (reset)");
    let mut grants = GRANTS.lock().unwrap_or_else(|e| e.into_inner());
    grants.clear();
    COUNT.store(0, Ordering::Release);
    drop(grants);
    moved();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lan() -> Origin {
        Origin::http("192.168.0.10", 32400)
    }

    /// The pure admission rule: only the exact origin, only under the current generations.
    #[test]
    fn a_grant_admits_only_its_exact_origin_under_the_current_generations() {
        let now = GrantScope { identity: 3, network: 5 };
        let grants = [PlaintextGrant { scope: now, machine_id: "m".into(), origin: lan(), by_origin: false }];
        assert!(admits(&grants, now, None, &lan()));
        assert!(!admits(&grants, now, None, &Origin::http("192.168.0.10", 32401)), "another port");
        assert!(!admits(&grants, now, None, &Origin::http("192.168.0.11", 32400)), "another host");
        assert!(
            !admits(&grants, now, None, &Origin::new(Scheme::Https, "192.168.0.10", 32400)),
            "another scheme"
        );
        assert!(!admits(&grants, GrantScope { identity: 4, network: 5 }, None, &lan()), "identity moved");
        assert!(!admits(&grants, GrantScope { identity: 3, network: 6 }, None, &lan()), "network moved");
        assert!(!admits(&[], now, None, &lan()));
        assert!(admits(&grants, now, Some("m"), &lan()));
        assert!(!admits(&grants, now, Some("other"), &lan()), "another server");
    }

    /// A Jellyfin grant admits its verified origin for whatever slot holds it — a Jellyfin install
    /// registers by address, with no machine id — while a Plex grant never admits an empty id.
    #[test]
    fn a_jellyfin_grant_admits_its_origin_for_any_slot_and_a_plex_one_does_not() {
        let now = GrantScope { identity: 3, network: 5 };
        let jf = Origin::http("nas.local", 8096);
        let grants = [
            PlaintextGrant { scope: now, machine_id: jellyfin_machine("abc"), origin: jf.clone(), by_origin: true },
            PlaintextGrant { scope: now, machine_id: "m".into(), origin: lan(), by_origin: false },
        ];
        assert!(admits(&grants, now, Some(""), &jf), "the address-only Jellyfin slot");
        assert!(admits(&grants, now, Some("anything"), &jf));
        assert!(admits(&grants, now, None, &jf), "the transport's question");
        assert!(!admits(&grants, now, Some(""), &lan()), "an empty id names no Plex server");
        assert!(!admits(&grants, now, Some(""), &Origin::http("nas.local", 8097)), "only its exact origin");
        assert!(!admits(&grants, GrantScope { identity: 3, network: 6 }, Some(""), &jf), "network moved");
    }

    /// Minting a Jellyfin grant: plaintext only, under the current generations only, for a named
    /// server only; it dies with the network like any grant.
    #[test]
    fn a_jellyfin_grant_is_minted_live_and_dies_with_the_network() {
        let _g = nj_base::testlock::serial();
        reset_for_test();
        let jf = Origin::http("192.168.1.20", 8096);
        let stale = scope();
        assert_eq!(mint_jellyfin(scope(), "abc", &Origin::new(Scheme::Https, "192.168.1.20", 8920)), Err(MintRefusal::NotPlaintext));
        assert_eq!(mint_jellyfin(scope(), "", &jf), Err(MintRefusal::NotConsented));
        assert_eq!(mint_jellyfin(scope(), "abc", &jf), Ok(()));
        assert!(granted_now("", &jf), "the Jellyfin slot is admitted");
        assert_eq!(granted_origin(&jellyfin_machine("abc")), Some(jf.clone()));
        network_changed();
        assert!(!granted_now("", &jf), "the network moved");
        assert_eq!(mint_jellyfin(stale, "abc", &jf), Err(MintRefusal::Stale), "proved before the move");
        reset_for_test();
    }

    /// A server behind a reverse proxy lives under a path. Its API requests name the server's whole
    /// URL; its media URLs name the address and carry the path in the request. One grant covers
    /// both, and nothing of another server at the same address.
    #[test]
    fn a_grant_for_a_server_under_a_path_covers_its_media_and_no_neighbour() {
        let _g = nj_base::testlock::serial();
        reset_for_test();
        let at = |url: &str| Origin::parse_server(url).unwrap();
        let (server, neighbour) = (at("http://192.0.2.10:8096/jellyfin"), at("http://192.0.2.10:8096/other"));
        let allowed = |origin: &Origin, path: &str| crate::http::credential_transport_allowed_by_policy(
            origin, path, &["Authorization: MediaBrowser Token=tok"], CredentialPolicy::HttpsOnly);
        let media = "/jellyfin/Videos/1/stream?static=true&ApiKey=tok";
        assert!(!allowed(&server.root(), media), "nothing is granted yet");
        mint_jellyfin(scope(), "abc", &server).unwrap();
        assert!(allowed(&server, "/jellyfin/Items"), "the server's API");
        assert!(allowed(&server.root(), media), "its media");

        assert!(!allowed(&neighbour, "/other/Sessions/Logout"), "a neighbour's API");
        assert!(!allowed(&neighbour, "/jellyfin/Items"), "whatever the path, the neighbour is asking");
        assert!(!allowed(&neighbour.root(), "/other/Videos/1/stream?ApiKey=tok"), "a neighbour's media");
        assert!(!allowed(&server.root(), "/jellyfin2/Videos/1/stream?ApiKey=tok"), "a path that only begins alike");
        assert!(!allowed(&server.root(), "/Videos/1/stream?ApiKey=tok"), "a server at the root");
        for odd in ["/jellyfin/../other/Sessions/Logout", "/jellyfin/%2e%2e/other/Sessions/Logout", "/jellyfin/.%2E/other/Items",
            "/jellyfin//../other/Items", "/jellyfin//other/Items", "/jellyfin/..%2fother/Items", "/jellyfin\\..\\other/Items",
            "/jellyfin/..%5Cother/Items", "/jellyfin/a%2Fb", "/jellyfin/a%5cb", "/jellyfin/a\\b"] {
            assert!(!allowed(&server.root(), odd), "{odd} may lead to a neighbour");
        }
        assert!(allowed(&server.root(), "/jellyfin/Videos/1/stream?tag=a%2Fb..c&ApiKey=tok"), "a query leads nowhere");
        assert!(!allowed(&Origin::http("192.0.2.10", 8097), media), "another port");
        assert!(!allowed(&Origin::http("192.0.2.11", 8096), media), "another host");
        network_changed();
        assert!(!allowed(&server.root(), media), "the network moved");
        reset_for_test();
    }

    /// The live authority end to end: a store policy refuses plaintext until a grant is minted,
    /// admits exactly that origin while it lives, and refuses it again the instant it is revoked —
    /// or the identity or the network moves.
    #[test]
    fn the_authority_follows_the_grant_table_live() {
        let _g = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        reset_for_test();
        let store = CredentialPolicy::HttpsOnly;
        let tls = Origin::parse("https://192-168-0-10.hash.plex.direct:32400").unwrap();
        assert!(allowed_under(store, &tls));
        assert!(!allowed_under(store, &lan()));
        assert!(allowed_under(CredentialPolicy::AllowPlaintext, &lan()));

        mint_jellyfin(scope(), "m", &lan()).expect("a plaintext origin and a named server");
        assert!(allowed_under(store, &lan()));
        assert!(!allowed_under(store, &Origin::http("192.168.0.11", 32400)));
        assert_eq!(granted_origin(&jellyfin_machine("m")), Some(lan()));
        assert!(revoke(&jellyfin_machine("m")));
        assert!(!allowed_under(store, &lan()));
        assert_eq!(granted_origin(&jellyfin_machine("m")), None);

        mint_jellyfin(scope(), "m", &lan()).expect("a plaintext origin and a named server");
        network_changed();
        assert!(!allowed_under(store, &lan()), "a new network proves nothing");
        mint_jellyfin(scope(), "m", &lan()).expect("a plaintext origin and a named server");
        let stale = scope();
        identity_changed();
        assert!(!allowed_under(store, &lan()), "another identity consented to nothing");
        assert_eq!(mint_jellyfin(stale, "m", &lan()), Err(MintRefusal::Stale));
        reset_for_test();
    }

    /// One server, one plaintext origin: a server that moved on the LAN does not keep its old
    /// address credentialed.
    #[test]
    fn a_new_grant_replaces_the_servers_previous_origin() {
        let _g = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        reset_for_test();
        mint_jellyfin(scope(), "m", &lan()).expect("a plaintext origin and a named server");
        let moved = Origin::http("192.168.0.20", 32400);
        mint_jellyfin(scope(), "m", &moved).expect("a plaintext origin and a named server");
        assert!(!allowed_under(CredentialPolicy::HttpsOnly, &lan()));
        assert!(allowed_under(CredentialPolicy::HttpsOnly, &moved));
        assert_eq!(granted_origin(&jellyfin_machine("m")), Some(moved));
        reset_for_test();
    }

    /// **A remembered origin never rests on a grant.**
    #[test]
    fn a_remembered_origin_is_allowed_by_the_build_alone() {
        let _g = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        reset_for_test();
        mint_jellyfin(scope(), "a", &lan()).expect("a plaintext origin and a named server");
        let tls = Origin::parse("https://192-168-0-10.hash.plex.direct:32400").unwrap();
        assert!(remembered_allowed(CredentialPolicy::HttpsOnly, &tls));
        assert!(!remembered_allowed(CredentialPolicy::HttpsOnly, &lan()), "the grant carried a cached origin");
        assert!(remembered_allowed(CredentialPolicy::AllowPlaintext, &lan()));
        reset_for_test();
    }

}
