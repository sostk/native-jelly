//! **What is known about a server's address**, as pure policy: how far away it is ([`Location`],
//! [`configured_tier`]), what kind of literal it is ([`AddressScope`]) and how the last probe of it
//! ended ([`Outcome`]). No socket, no thread, no clock.
use serde::{Deserialize, Serialize};

/// Where an address sits relative to us. The ranking axis every Plex client agrees on, ordered
/// best-first by declaration so the derived `Ord` *is* the preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Location {
    /// Same LAN — no internet needed, and the only tier that survives the WAN going away.
    Local,
    /// Reached over the internet, directly to the owner's address.
    Remote,
}

/// How the last probe of a server ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Answered, as the server asked for.
    Reachable,
    /// Answered, but as a different machine.
    WrongServer,
    /// 401 — an authorization/access-policy answer, not silence.
    Unauthorized,
    /// No answer: refused, timed out, or unresolvable.
    Unreachable,
    /// The right server, but only over a transport this build may not put a credential on without a
    /// consented grant (`super::grant`). Kept apart from [`Self::Unreachable`] because the remedy and
    /// the words are both different: the server answered.
    InsecureOnly,
}

/// A port this client could actually dial, narrowed to the `i32` the transport takes — `None` for
/// anything outside `1..=65535`. The narrowing and its reasons are documented where it is defined,
/// [`nj_net::net::origin::dial_port`]: it sits beside the `Origin` parsing that shares it, below
/// the Plex layer (`docs/module-layers.md`, step L6). Re-exported so `probe::dial_port` keeps
/// resolving for every caller that turns an advertised port into a connection.
pub use nj_net::net::origin::dial_port;

/// The tier of an origin, read off its address: a Jellyfin server's, and the `nativejelly-token`
/// boot's, whose host and port are compiled into the C shim. Before this existed that path passed
/// `None`, which is "nothing has said" and is the one answer that is certainly
/// wrong: it left [`Client::link`](super::client::Client::link) unknown, so `abr::bootstrap` never
/// ran and **Auto could not choose Original on a gigabit LAN** — on the exact boot path the device
/// harness and `tools/tv-session.sh` use, i.e. every automated run.
///
/// **Address shape is weaker evidence than a probe, and deliberately so.** A private literal
/// reached through a VPN is not on this LAN, and this will call it `Local` anyway. That is
/// affordable exactly here: a wrong `Local` starts Original, and `OriginalModeController` watches
/// it — measuring 750 ms windows and leaving on the starvation horizon once a window has actually
/// observed the reserve draining. A wrong `Remote` costs one bounded startup probe. Neither can
/// strand a playback, which is why this guesses rather than blocking the boot on a measurement.
///
/// **This paragraph was FALSE from the day it was written until 2026-08-27, in both halves.**
/// `route::auto_original_watch` required `Location::Remote`, so on a `Local` link that controller
/// was never constructed at all and a LAN which did not carry the source ran the film at 8-25 %
/// of real time forever, with no `abr:` line in the log
/// (`docs/measurements/local-original-blind.md`). And the horizon it names fired on the FIRST
/// window, where the reserve is the prime remnant and `conservative_kbps` is pinned to half the
/// measurement by the uncertainty floor — which cost a real playback its 4K Dolby Vision
/// (`docs/measurements/orig-first-window-fallback.md`). Both are fixed; the wording above is now
/// the behaviour rather than the intention.
pub fn configured_tier(host: &str) -> Location {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    if let Ok(v4) = h.parse::<std::net::Ipv4Addr>() {
        return if v4.is_private() || v4.is_loopback() || v4.is_link_local() {
            Location::Local
        } else {
            Location::Remote
        };
    }
    if let Ok(v6) = h.parse::<std::net::Ipv6Addr>() {
        let [first, ..] = v6.segments();
        // Hand-rolled rather than `is_unique_local`/`is_unicast_link_local`, which are still
        // unstable: ULA is `fc00::/7`, link-local is `fe80::/10`.
        let ula = first & 0xfe00 == 0xfc00;
        let link_local = first & 0xffc0 == 0xfe80;
        return if v6.is_loopback() || ula || link_local {
            Location::Local
        } else {
            Location::Remote
        };
    }
    // A name, not a literal. `.local` is mDNS (RFC 6762), which is link-scoped by definition of the
    // protocol; `localhost` is reserved to the loopback (RFC 6761). Anything else is a name this
    // function cannot resolve without a socket, and `Remote` is the answer that pays for a probe
    // instead of assuming.
    let lower = h.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".local") || lower.ends_with(".localhost") {
        Location::Local
    } else {
        Location::Remote
    }
}

/// What kind of address a literal is — the half of "is this the same network" an address can
/// answer by itself. Closed: the address never leaves this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum AddressScope {
    /// RFC 1918 IPv4.
    Private,
    /// IPv4 169.254/16 or IPv6 fe80::/10.
    LinkLocal,
    /// IPv6 unique-local fc00::/7.
    UniqueLocal,
    Loopback,
    /// Any other literal.
    Public,
    /// Not a literal at all — a hostname.
    Name,
}

/// The address family of a literal; `Unknown` for a hostname.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum AddressFamily {
    V4,
    V6,
    Unknown,
}

impl AddressScope {

    fn of_v4(a: std::net::Ipv4Addr) -> Self {
        if a.is_loopback() {
            Self::Loopback
        } else if a.is_private() {
            Self::Private
        } else if a.is_link_local() {
            Self::LinkLocal
        } else {
            Self::Public
        }
    }

    /// Classify `address`: a dotted quad, a v6 literal with or without brackets, or a hostname.
    pub(crate) fn of(address: &str) -> (Self, AddressFamily) {
        let bare = address
            .strip_prefix('[')
            .map_or(address, |h| h.strip_suffix(']').unwrap_or(h));
        match bare.parse::<std::net::IpAddr>() {
            Err(_) => (Self::Name, AddressFamily::Unknown),
            Ok(std::net::IpAddr::V4(a)) => (Self::of_v4(a), AddressFamily::V4),
            // `::ffff:a.b.c.d` is the v4 host `a.b.c.d` spelled for a v6 socket — the packets go to
            // the v4 address, so it is classified by that address, never as a public v6 literal.
            Ok(std::net::IpAddr::V6(a)) if a.to_ipv4_mapped().is_some() => {
                (Self::of_v4(a.to_ipv4_mapped().expect("checked")), AddressFamily::V4)
            }
            Ok(std::net::IpAddr::V6(a)) => {
                let first = a.segments()[0];
                (
                    if a.is_loopback() {
                        Self::Loopback
                    } else if first & 0xfe00 == 0xfc00 {
                        Self::UniqueLocal
                    } else if first & 0xffc0 == 0xfe80 {
                        Self::LinkLocal
                    } else {
                        Self::Public
                    },
                    AddressFamily::V6,
                )
            }
        }
    }
}

impl AddressScope {
    /// The scopes a plaintext credential may ever travel to: a numeric literal on the local
    /// network. Loopback is excluded, and so is every name, which a resolver could answer with anything.
    pub(crate) fn is_private_network(self) -> bool {
        matches!(self, Self::Private | Self::LinkLocal | Self::UniqueLocal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The scope is the literal's own class, never a guess from a name; v6 ULA and link-local are
    /// read by prefix, and brackets are tolerated.
    #[test]
    fn address_scope_reads_only_the_literal() {
        for (address, want) in [
            ("192.168.0.10", (AddressScope::Private, AddressFamily::V4)),
            ("10.0.0.2", (AddressScope::Private, AddressFamily::V4)),
            ("169.254.3.4", (AddressScope::LinkLocal, AddressFamily::V4)),
            ("127.0.0.1", (AddressScope::Loopback, AddressFamily::V4)),
            ("203.0.113.9", (AddressScope::Public, AddressFamily::V4)),
            ("[fd12:3456::1]", (AddressScope::UniqueLocal, AddressFamily::V6)),
            ("fe80::1", (AddressScope::LinkLocal, AddressFamily::V6)),
            ("2001:db8::1", (AddressScope::Public, AddressFamily::V6)),
            ("nas.example.test", (AddressScope::Name, AddressFamily::Unknown)),
            // An IPv4-mapped v6 literal is its embedded v4 address, not a public v6 one.
            ("::ffff:192.168.0.10", (AddressScope::Private, AddressFamily::V4)),
            ("[::ffff:10.1.2.3]", (AddressScope::Private, AddressFamily::V4)),
            ("::ffff:127.0.0.1", (AddressScope::Loopback, AddressFamily::V4)),
            ("::ffff:169.254.9.9", (AddressScope::LinkLocal, AddressFamily::V4)),
            ("::ffff:203.0.113.9", (AddressScope::Public, AddressFamily::V4)),
        ] {
            assert_eq!(AddressScope::of(address), want, "{address}");
        }
    }

    // The link classifier (`LinkClass`, `classify`) lived in `telemetry::incident` until `plex`
    // had to grade a probe's transport failure with it; its tests came down with it.

}
