//! What the connected server says about ITSELF — its version — held as process state for the
//! diagnostics surfaces.
//!
//! **Visibility only, never behavior.** Nothing here may feed a routing or profile decision: the
//! value is fetched asynchronously and can be stale or unknown at decision time.
//!
//! **PER SERVER, keyed the way the registry is.** This was one process-global answer, justified
//! by "host/port fix at the first install (a later install is only a token swap)" — a premise
//! [`super::servers`] retired: the table re-targets the current server, and a household can hold
//! its own server and a friend's share at once. A single global would mean the stats panel
//! describing SERVER A's build while the user is looking at something from server B. So state is
//! an array indexed by [`ServerId::raw`], the registry's own slot number, and every accessor comes in two forms:
//! `_of(id)` for a caller that knows which server it is talking about, and the bare form for one
//! that means "the current server" (which is what every reader meant when there was only one).
//!
//! One fetch per registration: `servers::register` calls [`refresh`] for the server it just
//! registered, so no caller has to remember to. It rides the ordinary typed client, so nothing new
//! touches the transport and no token can appear here or in the log line.

use super::client::Client;
use super::servers::{ServerId, MAX_SERVERS};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;

/// Each server's full build string ("1.43.3.10861-cd85035e7"), "" until its fetch lands. ONE
/// Mutex over the whole array rather than one per slot: it is read at 2 Hz by the stats panel's
/// sample step and written once per registration — never in a per-frame path, and never held
/// across a round trip (the fetch happens first, the store second).
static VERSION: Mutex<[String; MAX_SERVERS]> = Mutex::new([const { String::new() }; MAX_SERVERS]);
/// Single-flight, PER SERVER: boot registers a server and a profile pick re-registers it moments
/// later; two live workers would answer the same question twice and double the log line. Per
/// server rather than global because two servers' fetches are different questions — a shared
/// server registered while our own is mid-fetch must not be silently skipped.
static INFLIGHT: [AtomicBool; MAX_SERVERS] = [const { AtomicBool::new(false) }; MAX_SERVERS];

/// The array index for a server, `None` for [`ServerId::UNSET`] and for any id the registry
/// cannot have issued. The registry's own ceiling is the bound (see [`MAX_SERVERS`]), so this
/// cannot silently disagree with it — and an unknown id reads as "nothing known", never as
/// another server's answer or a panic.
fn slot(id: ServerId) -> Option<usize> {
    let i = id.raw() as usize;
    (id.is_set() && i < MAX_SERVERS).then_some(i)
}

/// The build string of a NAMED server; "" while unknown, and for an id that names nothing.
pub(crate) fn version_of(id: ServerId) -> String {
    if super::client_for(id).is_none() {
        return String::new();
    }
    let Some(i) = slot(id) else {
        return String::new();
    };
    VERSION.lock().map(|g| g[i].clone()).unwrap_or_default()
}

/// The CURRENT server's build string, "" while unknown. Clones under the lock — callers sample it
/// (the stats panel holds each sample for 500 ms), they don't call it per frame. A caller that
/// knows which server it means wants [`version_of`]: with two servers registered this one would
/// attribute one server's build to the other's item.
pub(crate) fn version() -> String {
    version_of(super::current_server())
}

/// Fetch `GET /` for ONE server on a worker and store what it says. Called by
/// `servers::register`, i.e. once per registration (own server or shared); fire-and-forget, and a
/// refused spawn (`task::spawn_small`'s EAGAIN case) only costs the refresh — the version
/// stays unknown.
///
/// **The client is resolved HERE, at the spawn site, and moved in.** The worker never asks the
/// registry anything: `client()` inside it would mean "whichever server is current when the
/// thread happens to run", which with two servers is how server A's build string ends up filed
/// under server B. The `&'static Client` is sound to hold across the spawn because registry
/// clients are leaked (see `servers.rs`) — a re-point mid-fetch costs one round trip to where
/// that server used to be, never a dangling reference.
pub(super) fn refresh(id: ServerId) {
    let Some(i) = slot(id) else { return };
    let Some(c) = super::client_for(id) else {
        return;
    }; // nothing registered there to ask
    if INFLIGHT[i].swap(true, Relaxed) {
        return; // a fetch for THIS server is already in flight; it answers for this one too
    }
    let spawned = nj_base::task::spawn_small("serverinfo", move || {
        fetch_once(id, c);
        INFLIGHT[i].store(false, Relaxed);
    });
    if !spawned {
        INFLIGHT[i].store(false, Relaxed);
    }
}

/// One round trip, one log line, for the server whose client was captured at the spawn site.
///
/// On failure that server's stored state is KEPT, not wiped. The old justification for keeping it
/// ("host/port fix at the first install") died with the singleton; the surviving one is per-slot
/// and stronger: a registry slot is one SERVER for the life of the process — `register` matches
/// on `machineIdentifier`, and a slot whose address moves is the same machine at a new address —
/// so a stale answer still describes the server it is filed under, while wiping would let one
/// wifi hiccup blank a fact we already knew.
fn fetch_once(id: ServerId, c: &Client) {
    let Some(i) = slot(id) else { return };
    let Some(mc) = c.server_root() else {
        nj_base::eventlog::log(&format!(
            "catalog: server {i} version unavailable (the request failed)"
        ));
        return;
    };
    store(id, &mc.version);
    // The version identifies a RELEASE, not a household — safe to log, and safe
    // for the stats panel to photograph. The SLOT number names which server said it, because the
    // `machineIdentifier` that really identifies one is a permanent household fingerprint
    // (`servers::register` keeps it out of the log for the same reason), and the address is the
    // owner's. The token never appears: the URL is built and consumed inside `get_json`.
    nj_base::eventlog::log(&format!(
        "catalog: server {i} version={}",
        if mc.version.is_empty() {
            "unknown"
        } else {
            &mc.version
        }
    ));
}

/// Publish one server's answer into its slot. Split from [`fetch_once`] so the SCOPING is
/// host-testable without a socket: above this line is a round trip, below it is per-slot state,
/// and the property that matters — one server's answer never reaching another's reader — lives
/// entirely below.
///
/// **This is an async LANDING, so it owes the present gate a poke.** It runs on a worker, seconds
/// after boot, and it changes what a SETTLED screen says: the stats panel's Server row reads it.
/// Without the [`nj_machine::idle::invalidate`] call the new fact arrives invisibly and the screen
/// keeps stating the old one until the next keypress — bounded only by the 2 s keepalive, which is
/// insurance and not pacing (that module's rule: *a new async landing that repaints must add a call
/// there*). Unconditional rather than change-guarded: a re-registration that stores the same answer
/// costs one frame.
fn store(id: ServerId, version: &str) {
    let Some(i) = slot(id) else { return };
    if let Ok(mut g) = VERSION.lock() {
        g[i] = version.to_owned();
    }
    nj_machine::idle::invalidate();
}

impl Client {
    /// The server root: its self-description envelope, read for the version.
    fn server_root(&self) -> Option<super::models::MediaContainer> {
        if let Some(j) = self.jf() { return j.server_root(); }
        self.get_json("/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer filed under one server must be invisible to a reader asking about another, and the
    /// bare accessor must follow `current` rather than the last fetch that happened to land.
    ///
    /// Registry state is a crate global, so this holds `testlock::serial()` (the registry's own
    /// tests do too) and it registers through the client-id seam — the plain `register` fetches
    /// server info, which on the host would mean a worker thread dialling a fictional address.
    ///
    /// The guard empties the registry on the way OUT as well as in — `servers`' own `Fresh`
    /// discipline. This test used to reset only on entry, and the two servers it left behind read
    /// as a live two-server roster to any later test that derives one: `pms::sync_roster` kept a
    /// seeded source table alive on exactly that, and which test inherited the leak depended on
    /// parallel completion order — the worst shape a flake can take.
    #[test]
    fn one_servers_version_is_never_read_as_the_others() {
        use super::super::servers;
        struct Fresh(#[allow(dead_code)] nj_base::testlock::Serial);
        impl Drop for Fresh {
            fn drop(&mut self) {
                servers::reset_for_test();
            }
        }
        let _g = Fresh(nj_base::testlock::serial());
        servers::reset_for_test();
        let reg =
            |m: &str, host: &str| servers::register_with_client_id(m, host, 32400, "tok", "cid");
        let (a, b) = (reg("mach-A", "10.0.0.1"), reg("mach-B", "10.0.0.2"));
        // the slot arrays outlive `reset_for_test` (they are keyed on the slot, not the client),
        // so start from the boot state explicitly rather than from what an earlier test left
        store(a, "");
        store(b, "");

        store(a, "1.43.3.10861-cd85035e7");
        assert_eq!(version_of(a), "1.43.3.10861-cd85035e7");
        assert_eq!(version_of(b), "", "and B has not answered");

        store(b, "1.32.0.6918-free");
        assert_eq!(version_of(a), "1.43.3.10861-cd85035e7");

        // the bare accessors mean "the current server", which is what every reader that has not
        // yet learned which server it is describing gets
        assert!(servers::set_current(a));
        assert_eq!(version(), "1.43.3.10861-cd85035e7");
        assert!(servers::set_current(b));
        assert_eq!(version(), "1.32.0.6918-free");

        // an id that names no server is "nothing known" — never slot 0's answer, never a panic,
        // and a write through one must not reach the array at all
        assert_eq!(version_of(ServerId::UNSET), "");
        let past_end = ServerId::from_raw(MAX_SERVERS as u16);
        store(ServerId::UNSET, "nowhere");
        store(past_end, "nowhere");
        assert_eq!(version_of(a), "1.43.3.10861-cd85035e7");
        assert_eq!(version_of(b), "1.32.0.6918-free", "no write landed in a real slot");

        assert!(servers::set_current(a));
        servers::revoke_for_profile_switch();
        assert_eq!(version_of(b), "", "nor its old build string");
    }

    /// **This is an async LANDING, so it owes the frame gate a poke.** The answer arrives on a
    /// worker seconds after boot — later still for a share registered while the user is reading a
    /// page — by which time the screen that reads it has settled and stopped presenting: the stats
    /// panel's Server row. Without the `nj_machine::idle::invalidate` inside [`store`] the new fact
    /// reaches the panel only on the next keypress (bounded by the 2 s keepalive, which is
    /// insurance and not pacing) — the "arrives invisibly" failure `nj_machine::idle::invalidate`'s
    /// call-site list exists to prevent.
    ///
    /// Takes `testlock::serial()`: the gate's flag is a crate global that `nj_machine::idle`'s own
    /// "a settled screen does not repaint" assertions read, so an unlocked test here would fail
    /// ANOTHER module's tests intermittently — `ui::xfade`'s test module states the same rule, and
    /// this borrows its isolation helper.
    #[test]
    fn a_landed_server_fact_asks_the_frame_gate_to_repaint() {
        let _g = nj_base::testlock::serial();
        // `frame_begin` forgets last frame's motion, `note_present` retires the 2 s keepalive, and
        // `should_present` TAKES-AND-CLEARS — so each call answers for exactly the frames since the
        // previous one, and nothing but the store below can be what answered.
        let asked = || {
            nj_machine::idle::set_enabled(true); // a test that disabled the gate leaves it off
            nj_machine::idle::frame_begin(1.0 / 60.0);
            nj_machine::idle::note_present(0);
            nj_machine::idle::should_present(0)
        };
        asked(); // drain whatever the previous test left on the shared flag
        assert!(
            !asked(),
            "the gate is quiet before the landing — or this proves nothing"
        );

        let id = ServerId::from_raw(0);
        store(id, "1.32.0.6918-free");
        assert!(
            asked(),
            "a version that just landed must reach the screen stating it"
        );

        store(id, "");
        assert!(asked(), "…and so must the boot state being put back");

        // a write through an id that names no server publishes nothing, so it wakes nothing
        store(ServerId::UNSET, "nowhere");
        assert!(!asked(), "a write that landed in no slot changed no screen");
    }
}
