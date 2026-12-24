//! The boot's server install and the owner that sequences it with *Delete all local data*.
//!
//! The application's Bridge contains the concrete [`SessionMachine`] and a separate Session
//! resource adapter. Commands enter that owner; the UI borrows its coherent publication. Resource
//! commits and the Ready handoff are accepted on main with exact request/epoch checks. Tokens are
//! never logged. A Jellyfin sign-in, user switch and sign-out are `app::jf_login`'s.
use crate::catalog::probe;
use crate::catalog::session::{self, SourceRef};
use crate::catalog::Origin;

pub(crate) mod owner;
pub(crate) use owner::{SessionInit, SessionMachine, SessionRead};

/// Application commands are the concrete owner's domain vocabulary, not global operations.
pub(crate) use owner::Command as SessionCmd;

/// Where the session owner is — the loop's sign-in follower reads it each frame.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, serde::Serialize, serde::Deserialize)]
pub enum Phase {
    /// Nothing installed by this owner: signed out, or signed in through `app::jf_login`.
    #[default]
    Idle,
    /// The boot's server is installed — the main loop goes Home.
    Ready,
    /// The boot's install was refused.
    Error,
    /// All local state was erased.
    Deleted,
}

/// The server the main loop installs: the boot's own, or the one a sign-in or a user switch handed
/// over (`app::jf_login`).
pub struct ReadyCreds {
    pub(crate) install: owner::ReadyInstall,
    /// **Where the primary server is** — an [`Origin`], not a `(host, port)` pair, because the
    /// pair cannot say `https` and the host a certificate is issued for is not the address behind
    /// it (`plex::origin`).
    pub origin: Origin,
    /// The advertised address BEHIND `origin` — a dotted quad or v6 literal, never a
    /// `plex.direct` hostname. `plex::IpVersion::of_host` can classify this even when `origin`'s
    /// own host is a certificate NAME it cannot parse as an address (#95 step 8 / R3(a)).
    pub address: String,
    pub token: String,
    /// How far away the server is, restored only after the main thread installs/re-points the
    /// client because a fresh client deliberately starts with an unknown link.
    pub tier: Option<probe::Location>,
    /// The origin's resolve pin, read off the same stored record ([`ServerRef::resolve_pin`](crate::catalog::session::ServerRef::resolve_pin))
    /// so the install this hands off dials the LAN name with no resolver, exactly as the boot
    /// gate does.
    pub pin: Option<crate::catalog::ResolvePin>,
}

/// Native registry effects executed only by the Session resource adapter, after its borrowed
/// owner permit has been validated.
pub(crate) fn execute_session_registry(plan: &owner::RegistryPlan) {
    let owner::RegistryPlan::DevInstall { primary, extras, client_id } = plan;
    install_captured_registry(&primary.origin(), &primary.address, &primary.token,
        primary.tier, primary.resolve_pin().as_ref(), extras, Some(client_id));
}

/// Shared resource installer. Dev boot supplies its captured device identity so registration
/// cannot mint/read a session file; every other caller uses the already-loaded session cache.
///
/// `address` is the advertised address BEHIND `origin` (#95 step 8 / R3(a)): `origin.host()` is
/// usually a `plex.direct` certificate NAME that `IpVersion::of_host` cannot parse, so deriving
/// the IP family from it silently produced `None` on every real boot. The stored/advertised
/// address is the one value that is actually a literal.
pub(crate) fn install_captured_registry(origin: &Origin, address: &str, token: &str,
    tier: Option<probe::Location>, pin: Option<&crate::catalog::ResolvePin>, extras: &[SourceRef],
    client_id: Option<&str>) {
    // Applies `connection` atomically, inside the same registration write, on whichever branch
    // runs (#95 step 8) — the primary and every extra used to register first and set the
    // connection facts in a SEPARATE call afterward, which is exactly the gap `ConnectionFacts`
    // exists to close.
    let register = |machine: &str, origin: &Origin, token: &str,
        pin: Option<&crate::catalog::ResolvePin>, connection: crate::catalog::ConnectionFacts| {
        if let Some(cid) = client_id {
            crate::catalog::register_captured_origin_with_connection(machine, origin, token, pin, cid,
                connection)
        } else {
            crate::catalog::register_captured_origin_with_connection(machine, origin, token, pin,
                &session::peek().client_id, connection)
        }
    };
    let primary_connection =
        crate::catalog::ConnectionFacts::new(tier, crate::catalog::IpVersion::of_host(address));
    let id = register("", origin, token, pin, primary_connection);
    crate::catalog::set_current(id);
    for source in extras {
        let Some(origin) = source.origin() else { continue };
        if source.token.is_empty() { continue; }
        let connection = crate::catalog::ConnectionFacts::new(
            source.tier,
            crate::catalog::IpVersion::of_host(&source.address),
        );
        let id = register(&source.machine_id, &origin, &source.token,
            source.resolve_pin().as_ref(), connection);
        crate::catalog::describe_server(id, &source.name, &source.shared_by, grant_of(source));
    }
}

/// The grant evidence a persisted [`SourceRef`] carries, for the registry describers.
fn grant_of(source: &SourceRef) -> crate::catalog::GrantEvidence {
    crate::catalog::GrantEvidence {
        owned: source.owned,
        home: source.home,
        owner_id: source.owner_id,
    }
}

#[cfg(test)]
#[path = "auth_registry_tests.rs"]
mod registry_tests;
