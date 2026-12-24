//! Live executor for the Jellyfin sign-in screen (`screens::jf_login`), and the two account moves
//! that are Jellyfin's own: adopting a sign-in and signing out of one.
//!
//! The Session owner speaks plex.tv only, so a Jellyfin sign-in never passes through it. Adopting
//! one registers the seat, keeps the token (`jf::store`) and queues the same landing a Session
//! handoff takes (`bridge::follow_auth_landing`), which installs the server and enters Home.
use crate::jf::store::Stored;
use crate::screens::registry::{JfAuthCmd, JfAuthReply};
use nj_base::eventlog::log;
use std::sync::mpsc::Sender;

fn answer(what: &str, reply: Sender<JfAuthReply>, work: impl FnOnce() -> JfAuthReply + Send + 'static) {
    // A refused spawn drops the sender; the screen reads the disconnect as a failed step.
    nj_base::task::spawn_small(what, move || {
        let _ = reply.send(work());
        nj_machine::idle::invalidate();
    });
}

pub(super) fn execute(bridge: &mut super::bridge::Bridge, command: JfAuthCmd) {
    let client_id = crate::catalog::session::peek().client_id.clone();
    match command {
        // A server that answers only over plain http, in a build that will not send a credential
        // there on its own, is admitted at once when the person already allowed it (the probe has
        // just proved which server answers), and otherwise asked about.
        JfAuthCmd::Probe { candidates, reply } => answer("jf probe", reply, move || {
            let scope = crate::catalog::grant::scope();
            match crate::jf::auth::probe_first(&candidates, &client_id) {
                Ok((origin, info)) if crate::jf::plaintext::needs_consent(&origin) => {
                    let server_id = crate::jf::ids::normalize(&info.id);
                    match crate::jf::plaintext::admit_proved(scope, &origin, &server_id) {
                        Ok(()) => JfAuthReply::Probed(Ok((origin, info))),
                        Err(_) => {
                            let internet = crate::jf::plaintext::on_internet(&origin);
                            log(&format!("jf: {} answers only without encryption — asking", origin.log_form()));
                            JfAuthReply::Consent { origin, info, internet }
                        }
                    }
                }
                other => JfAuthReply::Probed(other),
            }
        }),
        JfAuthCmd::AllowPlaintext { origin, server_id, server_name, reply } => answer("jf allow plaintext", reply, move || {
            crate::jf::store::set_plaintext(&server_id, &server_name, &origin, true);
            let roster = crate::jf::store::roster();
            let _ = crate::jf::store::persist(&roster);
            log(&format!("jf: unencrypted connections allowed for the server at {}", origin.log_form()));
            JfAuthReply::Allowed(crate::jf::plaintext::admit(&origin, &server_id))
        }),
        JfAuthCmd::Password { origin, username, password, reply } => answer("jf sign-in", reply, move || {
            JfAuthReply::SignedIn(crate::jf::auth::sign_in_with_password(&origin, &client_id, &username, &password))
        }),
        JfAuthCmd::QuickConnectStart { origin, reply } => answer("jf quick connect", reply, move || {
            JfAuthReply::QuickConnect(crate::jf::auth::quick_connect_start(&origin, &client_id))
        }),
        JfAuthCmd::QuickConnectPoll { origin, qc, reply } => answer("jf quick connect", reply, move || {
            JfAuthReply::Polled(crate::jf::auth::quick_connect_poll(&origin, &client_id, &qc))
        }),
        JfAuthCmd::Adopt { origin, signed_in } => adopt(bridge, origin, signed_in),
        JfAuthCmd::PublicUsers { origin, reply } => answer("jf public users", reply, move || {
            JfAuthReply::People(crate::jf::auth::public_users(&origin, &client_id))
        }),
        JfAuthCmd::CheckKept { index, reply } => {
            let Some(user) = crate::jf::store::roster().users.get(usize::from(index)).cloned() else {
                let _ = reply.send(JfAuthReply::Checked(index, Err(crate::jf::auth::AuthError::Malformed)));
                return;
            };
            let Some(origin) = user.origin() else {
                let _ = reply.send(JfAuthReply::Checked(index, Err(crate::jf::auth::AuthError::Malformed)));
                return;
            };
            answer("jf check user", reply, move || {
                let verdict = crate::jf::auth::check_token(&origin, &client_id, &user.token, &user.device_user);
                // The picture as the server has it now, recorded before the switch it precedes: a
                // user kept without one (or who changed it) wears it from their first frame.
                if let Ok(Some(tag)) = &verdict {
                    if crate::jf::store::set_image_tag(&user.server, &user.user_id, tag) {
                        let _ = crate::jf::store::persist(&crate::jf::store::roster());
                    }
                }
                JfAuthReply::Checked(index, verdict.map(|_| ()))
            })
        }
    }
}

fn adopt(bridge: &mut super::bridge::Bridge, origin: crate::catalog::Origin, signed_in: crate::jf::auth::SignedIn) {
    // Whoever was signed in leaves first, as in `pick_user`: a person added from ANOTHER server
    // would otherwise browse the previous one's server too, under the previous one's token.
    // Revoking also ends the grant this very sign-in was allowed; its server was proved on this
    // network a moment ago, so it is minted again before the install asks for it.
    crate::catalog::revoke_for_user_switch();
    crate::jf::plaintext::remint();
    crate::jf::seat::register_with(&origin, signed_in.seat());
    let stored = Stored::new(&origin, &signed_in);
    crate::jf::store::set_live(Some(stored));
    // Persist the whole roster: this sign-in is now the active user, and anyone signed in on this
    // TV before stays remembered beside it.
    let roster = crate::jf::store::roster();
    let _ = nj_base::storage_worker::submit_retained(move || crate::jf::store::persist(&roster));
    log(&format!("jf: signed in at {} — installing the server", origin.log_form()));
    bridge.hand_off_jf(ready_creds(&origin, signed_in.token));
}

/// The install a Jellyfin server takes: itself as the primary, no extras, its tier read off the
/// address as the dev boot does (there is no plex.tv connection list to read one from).
pub(super) fn ready_creds(origin: &crate::catalog::Origin, token: String) -> crate::auth::ReadyCreds {
    crate::auth::ReadyCreds {
        install: crate::auth::owner::ReadyInstall::PrimaryAndExtras(Vec::new()),
        origin: origin.clone(),
        address: origin.host().to_owned(),
        token,
        tier: Some(crate::catalog::probe::configured_tier(origin.host())),
    }
}

/// **Choose the kept user at `index`** on the who's-watching screen. The user already running
/// enters straight away; another one becomes the active user and takes the same handoff a
/// sign-in does (`bridge::follow_auth_landing`), which reinstalls the server under their token
/// and drops every page of the previous user.
pub(super) fn pick_user(pages: &mut crate::ui::dispatch::Dispatcher<super::bridge::AppHost>,
    bridge: &mut super::bridge::Bridge, index: usize) {
    let roster = crate::jf::store::roster();
    let Some(user) = roster.users.get(index).cloned() else {
        log("jf: who's watching — that user is no longer kept");
        return;
    };
    let Some(origin) = user.origin() else { return };
    if roster.current().is_some_and(|live| live.same_user(&user)) {
        log("jf: who's watching — the signed-in user carries on");
        enter_signed_in(pages, bridge);
        return;
    }
    crate::jf::store::activate(&user.server, &user.user_id);
    let roster = crate::jf::store::roster();
    let _ = nj_base::storage_worker::submit_retained(move || crate::jf::store::persist(&roster));
    // The previous user's clients go; the server is installed again under this user's token and
    // their own DeviceId, exactly as after a sign-in. Revoking ends every unencrypted-connection
    // grant with the identity; the server was proved on this network already, so it is minted
    // again before the install asks for it.
    crate::catalog::revoke_for_user_switch();
    crate::jf::plaintext::remint();
    crate::jf::seat::register_with(&origin, user.seat());
    log(&format!("jf: switching user at {} — installing the server", origin.log_form()));
    bridge.hand_off_jf(ready_creds(&origin, user.token));
}

/// **The kept user at `index` was refused by the server** (their token was revoked, or expired):
/// forget them here, and ask for their password again — the add-a-user screen, open at
/// *Sign in as name* with a line saying why. Whoever is signed in underneath stays.
pub(super) fn reauth_user(pages: &mut crate::ui::dispatch::Dispatcher<super::bridge::AppHost>,
    bridge: &mut super::bridge::Bridge, index: usize) {
    let Some(user) = crate::jf::store::roster().users.get(index).cloned() else { return };
    crate::jf::store::forget_user(&user.server, &user.user_id);
    let roster = crate::jf::store::roster();
    let _ = nj_base::storage_worker::submit_retained(move || crate::jf::store::persist(&roster));
    log("jf: who's watching — the server refused that user's sign-in; asking for it again");
    let name = if user.user_name.is_empty() { user.user_id.clone() } else { user.user_name.clone() };
    super::bridge::open_login_as(pages, bridge, crate::screens::jf_login::Opening::SignInAgain {
        server: user.server, server_name: user.server_name, id: user.user_id, name });
}

/// The signed-in user leaves the who's-watching screen as themselves: on to their Home, or their
/// first-run Favourites when they have never answered it — the landing a sign-in takes, without
/// installing anything again.
fn enter_signed_in(pages: &mut crate::ui::dispatch::Dispatcher<super::bridge::AppHost>,
    bridge: &mut super::bridge::Bridge) {
    use crate::screens::registry::AppArg;
    super::input::maybe_ask_consent(pages);
    bridge.refresh_browse_directory();
    let to = if crate::stores::browse::onboard::asks(bridge.browse_directory()) { AppArg::Onboard } else { AppArg::Home };
    super::bridge::nav_root(pages, to);
}

/// What a Jellyfin sign-out left on this television.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SignedOut {
    /// No Jellyfin user was signed in: the caller signs out of plex.tv instead.
    NotJellyfin,
    /// Other users are still kept: the who's-watching screen offers them.
    OthersRemain,
    /// Nobody is kept: the sign-in screen, with the server under *Recent*.
    Nobody,
}

/// **Sign the active Jellyfin user out**: forget their sign-in here at once, tell the server on a
/// worker, and drop every registered client. Everyone else kept on this television stays, and so
/// do the server's address and name, for the sign-in screen's *Recent* row.
pub(super) fn sign_out() -> SignedOut {
    let Some(live) = crate::jf::store::current() else { return SignedOut::NotJellyfin };
    crate::jf::store::forget_user(&live.server, &live.user_id);
    let roster = crate::jf::store::roster();
    let left = if roster.users.is_empty() { SignedOut::Nobody } else { SignedOut::OthersRemain };
    let _ = nj_base::storage_worker::submit_retained(move || crate::jf::store::persist(&roster));
    crate::catalog::revoke_all();
    // Revoking ends every unencrypted-connection grant with the identity. The server was proved on
    // this network already: mint again, so the sign-out below reaches it, and whoever is still
    // kept picks themselves next over the same connection.
    crate::jf::plaintext::remint();
    revoke(live, false);
    left
}

/// Sign-out for Delete all local data: every kept user and the server go, and every stored copy
/// with them. Each kept user's token is revoked at the server. Nothing is written back — the
/// session file is about to be deleted, and a write queued behind that delete would bring it back.
pub(super) fn sign_out_and_forget_server() {
    let users = crate::jf::store::roster().users;
    // Each sign-out below may need the answer this erases (a server reached without encryption):
    // read it first, and let each worker prove its server once more for that last request.
    let allowed: Vec<bool> = users
        .iter()
        .map(|u| u.origin().is_some_and(|o| {
            crate::jf::store::plaintext_choice(&crate::jf::ids::normalize(&u.server_id), &o) == Some(true)
        }))
        .collect();
    crate::jf::store::forget_everything();
    let _ = nj_base::storage_worker::submit_retained(crate::jf::store::erase);
    crate::catalog::revoke_all();
    for (user, allowed) in users.into_iter().zip(allowed) {
        revoke(user, allowed);
    }
}

/// Tell the server to revoke `stored`'s token, on a worker, and forget its seat here.
/// `last_allowed`: the person's (now erased) answer for a server reached without encryption —
/// Delete all local data's last request to it; the grant it needs is withdrawn again after.
fn revoke(stored: Stored, last_allowed: bool) {
    let Some(origin) = stored.origin() else { return };
    crate::jf::seat::forget(&origin);
    let client_id = crate::catalog::session::peek().client_id.clone();
    let unanswered = SIGN_OUTS.begin();
    nj_base::task::spawn_small("jf sign-out", move || {
        let _unanswered = unanswered;
        let server_id = crate::jf::ids::normalize(&stored.server_id);
        if last_allowed {
            let _ = crate::jf::plaintext::admit_for_sign_out(&origin, &server_id, true);
        }
        let revoked = crate::jf::auth::sign_out_detached(&origin, &client_id, &stored.token, &stored.device_user);
        if last_allowed {
            crate::jf::plaintext::withdraw(&server_id);
        }
        log(if revoked { "jf: signed out — the server revoked this device's token" }
            else { "jf: signed out — the server could not be told (the token stays valid there)" });
    });
}

/// How long the exit waits for a sign-out the server has not answered. A server that is there
/// answers within milliseconds; for one that is not, the request itself would hold the exit for
/// its own limit (`nj_net`: 8 s to connect, 25 s in all) and still revoke nothing.
const SIGN_OUT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The sign-outs still on their way to a server.
struct SignOuts {
    unanswered: std::sync::Mutex<u32>,
    changed: std::sync::Condvar,
}

/// One of them. Dropped when its worker ends, or was never started.
struct Unanswered(&'static SignOuts);

static SIGN_OUTS: SignOuts = SignOuts::new();

impl SignOuts {
    const fn new() -> Self {
        Self { unanswered: std::sync::Mutex::new(0), changed: std::sync::Condvar::new() }
    }

    fn begin(&'static self) -> Unanswered {
        *self.unanswered.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Unanswered(self)
    }

    /// Wait until every sign-out has ended, `limit` at most. `true` when they all have.
    fn wait(&self, limit: std::time::Duration) -> bool {
        let unanswered = self.unanswered.lock().unwrap_or_else(|e| e.into_inner());
        let (unanswered, _) = self.changed.wait_timeout_while(unanswered, limit, |n| *n > 0)
            .unwrap_or_else(|e| e.into_inner());
        *unanswered == 0
    }
}

impl Drop for Unanswered {
    fn drop(&mut self) {
        *self.0.unanswered.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        self.0.changed.notify_all();
    }
}

/// At exit: let a sign-out reach its server before the process ends with its worker. Returns at
/// once when none is on its way.
pub(super) fn finish_sign_outs() {
    if !SIGN_OUTS.wait(SIGN_OUT_WAIT) {
        log("jf: a sign-out was not answered in time — exiting without it (the token may stay valid there)");
    }
}

/// The re-admission of a server reached without encryption: one attempt in flight at most, the
/// next one not before `due` (frame ms).
struct Readmit {
    in_flight: bool,
    due: u32,
    attempt: u32,
    /// The error the last failed attempt was logged with — so a server that stays away for an
    /// hour says so a few times while the back-off grows, then again only when the reason changes.
    last_logged: Option<crate::jf::auth::AuthError>,
    /// The server a worker has just proved again, and the token it was proved for ([`reconnect`]).
    proved: Option<(crate::catalog::Origin, String)>,
}

static READMIT: std::sync::Mutex<Readmit> =
    std::sync::Mutex::new(Readmit { in_flight: false, due: 0, attempt: 0, last_logged: None, proved: None });

/// The back-off step from which a repeated failure is no longer logged. Attempts grow 5 s, 10 s,
/// 20 s, 40 s; past that the delay stops growing, and so does anything new a repeat could say.
const READMIT_LOGGED_ATTEMPTS: u32 = 4;

/// The event-log line for a failed re-admission, or `None` when it would only repeat the last
/// one. A failed attempt used to be silent (issue #66: a log that showed the boot's one refusal
/// and then nothing, so no one could tell whether the retries were running, or why they failed).
fn readmit_failure_line(
    attempt: u32,
    error: &crate::jf::auth::AuthError,
    last_logged: Option<&crate::jf::auth::AuthError>,
    retry_ms: u32,
) -> Option<String> {
    if attempt > READMIT_LOGGED_ATTEMPTS && last_logged == Some(error) {
        return None;
    }
    Some(format!(
        "jf: unencrypted connection not proved again (attempt {attempt}: {error:?}) — retrying in {}s",
        retry_ms / 1000
    ))
}

/// **Keep the active user's unencrypted connection admitted**, once per frame. Its grant dies with
/// the network (the app returning to the foreground) and is never minted when the server could not
/// be proved (it was off at boot), and Settings can turn it back on; in each case the server is
/// proved again here on a worker — never by asking the person again — and the token the registry
/// blanked is put back ([`reconnect`]). Backs off from 5 s to a minute between attempts; costs two
/// locks when there is nothing to do.
pub(super) fn step_plaintext(now: u32) {
    let Some(user) = crate::jf::store::current() else { return };
    let Some(origin) = user.origin() else { return };
    if !crate::jf::plaintext::needs_consent(&origin) {
        return;
    }
    // Taken before the grant is read: the worker grants first and leaves its proof after, so a proof
    // in hand always meets the grant it earned.
    let proved = READMIT.lock().unwrap_or_else(|e| e.into_inner()).proved.take();
    if crate::jf::plaintext::granted(&origin) {
        if let Some(proved) = proved {
            reconnect(&user, &origin, &proved, |origin, token|
                crate::catalog::install(origin, token, crate::catalog::ConnectionFacts::default()));
        }
        return;
    }
    let server_id = crate::jf::ids::normalize(&user.server_id);
    if crate::jf::store::plaintext_choice(&server_id, &origin) != Some(true) {
        return;
    }
    {
        let mut r = READMIT.lock().unwrap_or_else(|e| e.into_inner());
        if r.in_flight || now.wrapping_sub(r.due) > u32::MAX / 2 {
            return;
        }
        r.in_flight = true;
    }
    nj_base::task::spawn_small("jf readmit", move || {
        let outcome = crate::jf::plaintext::admit(&origin, &server_id);
        let admitted = outcome.is_ok();
        let mut r = READMIT.lock().unwrap_or_else(|e| e.into_inner());
        r.in_flight = false;
        r.proved = admitted.then(|| (origin, user.token));
        // Counted uncapped (saturating) so the log can tell the fifth failure from the fourth;
        // the delay below still stops growing at 40 s.
        let failures = if admitted { 0 } else { r.attempt.saturating_add(1) };
        r.attempt = failures;
        let wait_ms = (5_000u32 << failures.min(3)).min(60_000);
        r.due = now.wrapping_add(wait_ms);
        match outcome {
            Ok(()) => r.last_logged = None,
            Err(error) => {
                if let Some(line) = readmit_failure_line(failures, &error, r.last_logged.as_ref(), wait_ms) {
                    log(&line);
                }
                r.last_logged = Some(error);
            }
        }
        drop(r);
        nj_machine::idle::invalidate();
    });
}

/// The registry blanked this server's token when its grant ended: put it back. On the main thread,
/// where users change, and only for the sign-in the server was proved for: another user may have
/// been picked while the worker was asking, and has been installed with their own token.
fn reconnect(user: &Stored, origin: &crate::catalog::Origin, proved: &(crate::catalog::Origin, String),
    install: impl FnOnce(&crate::catalog::Origin, &str)) {
    if (&proved.0, &proved.1) != (origin, &user.token) {
        return;
    }
    install(origin, &user.token);
    log(&format!("jf: unencrypted connection to {} proved again — reconnected", origin.log_form()));
}

#[cfg(test)]
mod reconnect_tests {
    use super::*;

    /// A server proved again for one user must not bring that user's token back over the one who was
    /// picked while the server was being asked, on the same server or on another.
    #[test]
    fn a_proof_made_for_the_previous_user_does_not_sign_them_back_in() {
        let _g = nj_base::testlock::serial();
        crate::catalog::reset_servers_for_test();
        // `catalog::install` without its request to the server.
        let install = |origin: &crate::catalog::Origin, token: &str| {
            let id = crate::catalog::register_for_test("", origin.host(), origin.port(), token, "cid");
            crate::catalog::set_current(id);
        };
        let origin = |url: &str| crate::catalog::Origin::parse(url).unwrap();
        let (a, b) = (origin("http://192.0.2.10:8096"), origin("http://192.0.2.20:8096"));
        for (server, now) in [(&a, "same server"), (&b, "another server")] {
            crate::catalog::revoke_all();
            install(server, "token-2");
            let picked = Stored { server: server.server_url(), token: "token-2".into(), user_id: "2".into(), ..Default::default() };
            reconnect(&picked, server, &(a.clone(), "token-1".into()), install);
            assert_eq!(crate::catalog::server_ids().count(), 1, "{now}");
            assert_eq!(crate::catalog::client_opt().unwrap().current_token(), "token-2", "{now}");
        }
        // The user it was proved for, whose token the registry had blanked.
        crate::catalog::client_opt().unwrap().set_token("");
        let same = Stored { server: b.server_url(), token: "token-2".into(), user_id: "2".into(), ..Default::default() };
        reconnect(&same, &b, &(b.clone(), "token-2".into()), install);
        assert_eq!(crate::catalog::client_opt().unwrap().current_token(), "token-2");
        crate::catalog::reset_servers_for_test();
    }
}

#[cfg(test)]
mod sign_out_wait_tests {
    use super::SignOuts;
    use std::time::Duration;

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn an_exit_with_no_sign_out_on_its_way_does_not_wait() {
        static NONE: SignOuts = SignOuts::new();
        assert!(NONE.wait(Duration::MAX)); // a wait would never end
    }

    #[test]
    fn the_exit_waits_until_the_last_sign_out_is_answered() {
        static TWO: SignOuts = SignOuts::new();
        let (first, last) = (TWO.begin(), TWO.begin());
        let answered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = answered.clone();
        drop(first);
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            seen.store(true, std::sync::atomic::Ordering::SeqCst);
            drop(last);
        });
        assert!(TWO.wait(LONG));
        assert!(answered.load(std::sync::atomic::Ordering::SeqCst), "it returned before the answer");
        worker.join().unwrap();
    }

    /// The request a deletion or a sign-out sends is one the exit waits for.
    #[test]
    fn a_revocation_on_its_way_to_the_server_is_waited_for() {
        use std::io::{Read, Write};
        let _serial = nj_base::testlock::serial();
        let _session = crate::catalog::session::TempSession::new("jf-sign-out-wait");
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = crate::catalog::Origin::parse(&format!("http://{}", server.local_addr().unwrap())).unwrap();
        let answered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = answered.clone();
        let worker = std::thread::spawn(move || {
            let (mut c, _) = server.accept().unwrap();
            let _ = c.read(&mut [0; 4096]);
            std::thread::sleep(Duration::from_millis(100));
            seen.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = c.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        });
        super::revoke(crate::jf::store::Stored::new(&origin, &crate::jf::auth::SignedIn {
            token: "token".into(), user_id: "a".repeat(32), user_name: "person".into(), server_id: "b".repeat(32),
            server_name: "server".into(), server_version: "10.11".into(), device_user: "person".into(), image_tag: String::new(),
        }), false);
        assert!(super::SIGN_OUTS.wait(LONG));
        assert!(answered.load(std::sync::atomic::Ordering::SeqCst), "the exit did not wait for the server's answer");
        worker.join().unwrap();
    }

    #[test]
    fn an_unanswered_sign_out_holds_the_exit_for_the_limit_only() {
        static SILENT: SignOuts = SignOuts::new();
        let _never = SILENT.begin();
        assert!(!SILENT.wait(Duration::from_millis(50)));
    }
}

#[cfg(test)]
mod readmit_log_tests {
    use super::readmit_failure_line;
    use crate::jf::auth::AuthError;

    /// Issue #66: every failed re-admission was silent. The first few now say why, with the delay
    /// before the next; once the back-off stops growing a repeat of the same error is quiet, and a
    /// CHANGED error is said again, however late.
    #[test]
    fn failed_readmissions_are_logged_until_the_backoff_settles() {
        let line = readmit_failure_line(1, &AuthError::Unreachable, None, 10_000).expect("first failure is logged");
        assert_eq!(line, "jf: unencrypted connection not proved again (attempt 1: Unreachable) — retrying in 10s");
        for attempt in 2..=4 {
            assert!(
                readmit_failure_line(attempt, &AuthError::Unreachable, Some(&AuthError::Unreachable), 40_000).is_some(),
                "attempt {attempt} still logged while the back-off grows"
            );
        }
        assert_eq!(
            readmit_failure_line(5, &AuthError::Unreachable, Some(&AuthError::Unreachable), 40_000),
            None,
            "a settled back-off repeating itself is not logged"
        );
        assert!(
            readmit_failure_line(9, &AuthError::NotJellyfin, Some(&AuthError::Unreachable), 40_000)
                .is_some_and(|l| l.contains("NotJellyfin")),
            "a changed reason is logged whenever it happens"
        );
    }
}

#[cfg(test)]
mod adopt_tests {
    use crate::jf::auth::SignedIn;

    fn person(server: char, user: char) -> SignedIn {
        SignedIn { token: format!("token-{user}"), user_id: user.to_string().repeat(32), user_name: format!("person {user}"),
            server_id: server.to_string().repeat(32), server_name: format!("server {server}"), server_version: "10.11".into(),
            device_user: format!("person {user}"), image_tag: String::new() }
    }

    /// What `bridge::follow_auth_landing` does with a sign-in's handoff, down to the registry.
    fn land(bridge: &mut super::super::bridge::Bridge, origin: &crate::catalog::Origin, who: SignedIn) {
        super::adopt(bridge, origin.clone(), who);
        let c = bridge.take_jf_ready_for_test().expect("a sign-in hands its credentials over");
        crate::auth::install_captured_registry(&c.origin, &c.address, &c.token, c.tier, &[], Some("cid"));
    }

    /// **Adding a user from another server leaves the first person's server behind.** The app shows
    /// one Jellyfin user at a time. With the first server still registered, under the first
    /// person's token, the person just added got both servers' libraries, and the first-run
    /// Favourites question that only several sources ask.
    #[test]
    fn a_user_added_from_another_server_does_not_keep_the_first_ones() {
        let _g = nj_base::testlock::serial();
        let _session = crate::catalog::session::TempSession::new("jf-add-user");
        crate::catalog::reset_servers_for_test();
        crate::jf::seat::reset_for_test();
        let (a, b) = (crate::catalog::Origin::parse("https://a.example.test").unwrap(),
            crate::catalog::Origin::parse("https://b.example.test").unwrap());
        let mut bridge = super::super::bridge::Bridge::for_test(|| 0);
        land(&mut bridge, &a, person('a', '1'));
        let first = crate::catalog::client_opt().expect("the first server is current");
        assert_eq!(first.current_token(), "token-1");

        land(&mut bridge, &b, person('b', '2'));
        let live: Vec<_> = crate::catalog::server_ids().map(|id| crate::catalog::client_for(id).unwrap().origin().server_url()).collect();
        assert_eq!(live, [b.server_url()], "only the added user's server is registered");
        assert_eq!(first.current_token(), "", "the first person's token is out of every client");
        assert_eq!(crate::catalog::client_opt().unwrap().current_token(), "token-2");

        // Someone else on the SAME server takes the slot over with their own token.
        land(&mut bridge, &b, person('b', '3'));
        assert_eq!(crate::catalog::server_ids().count(), 1);
        assert_eq!(crate::catalog::client_opt().unwrap().current_token(), "token-3");
        nj_base::storage_worker::drain_for_test();
        crate::jf::store::set_live(None);
        crate::catalog::reset_servers_for_test();
        crate::jf::seat::reset_for_test();
    }

    /// Adding a user, like switching to one, is an everyday act on a television that keeps the app
    /// running for days: the servers keep their registry slots however often it happens.
    #[test]
    fn any_number_of_added_users_keeps_one_slot_per_server() {
        let _g = nj_base::testlock::serial();
        let _session = crate::catalog::session::TempSession::new("jf-add-user-slots");
        crate::catalog::reset_servers_for_test();
        crate::jf::seat::reset_for_test();
        let servers = [('a', "https://a.example.test"), ('b', "https://b.example.test")]
            .map(|(id, url)| (id, crate::catalog::Origin::parse(url).unwrap()));
        let mut bridge = super::super::bridge::Bridge::for_test(|| 0);
        let mut slots = std::collections::BTreeSet::new();
        for n in 0..20 {
            let (id, origin) = &servers[n % 2];
            land(&mut bridge, origin, person(*id, if n % 4 < 2 { '1' } else { '2' }));
            let live: Vec<_> = crate::catalog::server_ids().collect();
            assert_eq!(live.len(), 1, "sign-in {n}: the added user's server is registered, and only it");
            slots.insert(live[0].raw());
        }
        assert_eq!(slots.len(), 2, "one slot per server");
        nj_base::storage_worker::drain_for_test();
        crate::jf::store::set_live(None);
        crate::catalog::reset_servers_for_test();
        crate::jf::seat::reset_for_test();
    }

    /// Dropping the previous person must not cost the new one the unencrypted connection they were
    /// just allowed: their server keeps its grant, and the previous server loses its own.
    #[test]
    fn a_user_added_on_an_unencrypted_server_keeps_its_permission() {
        let _g = nj_base::testlock::serial();
        let _session = crate::catalog::session::TempSession::new("jf-add-user-plain");
        crate::catalog::reset_servers_for_test();
        crate::catalog::grant::reset_for_test();
        crate::jf::seat::reset_for_test();
        let mut bridge = super::super::bridge::Bridge::for_test(|| 0);
        for (server, user, host) in [('a', '1', "http://192.0.2.10:8096"), ('b', '2', "http://192.0.2.20:8096")] {
            let origin = crate::catalog::Origin::parse(host).unwrap();
            let who = person(server, user);
            crate::jf::store::set_plaintext(&who.server_id, &who.server_name, &origin, true);
            crate::jf::plaintext::mint_for_test(&who.server_id, &origin);
            let machine = crate::catalog::grant::jellyfin_machine(&who.server_id);
            land(&mut bridge, &origin, who);
            assert_eq!(crate::catalog::grant::granted_origin(&machine), Some(origin), "server {server}");
        }
        assert_eq!(crate::catalog::server_ids().count(), 1);
        nj_base::storage_worker::drain_for_test();
        crate::jf::store::forget_everything();
        crate::catalog::reset_servers_for_test();
        crate::catalog::grant::reset_for_test();
        crate::jf::seat::reset_for_test();
    }
}
