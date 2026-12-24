//! Server registry credential policy: what a stored or freshly installed server's token may travel
//! over, and which install identity a registration carries.

use super::*;
use crate::catalog::probe::Outcome;
use crate::catalog::{CredentialPolicy, ServerId};

fn source(machine_id: &str, token: &str) -> SourceRef {
    SourceRef {
        machine_id: machine_id.into(),
        name: machine_id.into(),
        owned: true,
        address: "10.0.0.1".into(),
        port: 32400,
        token: token.into(),
        ..Default::default()
    }
}

fn install_stored_source(source: &SourceRef, policy: CredentialPolicy) -> ServerId {
    let origin = source.origin().expect("stored source has a well-formed origin");
    let id = crate::catalog::register_pinned_with_client_id_and_policy(
        &source.machine_id,
        &origin,
        &source.token,
        source.resolve_pin().as_ref(),
        "stored-install-test",
        crate::catalog::ConnectionFacts::new(
            source.tier,
            crate::catalog::IpVersion::of_host(&source.address),
        ),
        policy,
    );
    crate::catalog::describe_server(id, &source.name, &source.shared_by, grant_of(source));
    id
}

#[test]
fn stored_credential_policy_https_only_does_not_activate_plaintext_with_its_credential() {
    let _g = nj_base::testlock::serial();
    crate::catalog::reset_servers_for_test();
    let mut previously_live = source("stored-http", "previous-token");
    previously_live.origin_url = "https://stored.example.test:32400".into();
    install_stored_source(&previously_live, CredentialPolicy::HttpsOnly);
    assert!(crate::catalog::client_opt().is_some());

    let mut stored = source("stored-http", "stored-token");
    stored.origin_url = "http://192.0.2.10:32400".into();

    let id = install_stored_source(&stored, CredentialPolicy::HttpsOnly);

    assert!(crate::catalog::client_opt().is_none(), "plaintext must not become the current credentialed client");
    assert_eq!(crate::catalog::server_probe_result(id), Some(Outcome::InsecureOnly));
    crate::catalog::reset_servers_for_test();
}

#[test]
fn stored_credential_policy_covers_legacy_address_and_port_that_synthesizes_http() {
    let _g = nj_base::testlock::serial();
    crate::catalog::reset_servers_for_test();
    let legacy = source("legacy-http", "legacy-token");
    assert!(legacy.origin_url.is_empty());
    assert!(!legacy.origin().expect("legacy fallback").is_tls());

    let id = install_stored_source(&legacy, CredentialPolicy::HttpsOnly);

    assert!(crate::catalog::client_opt().is_none(), "the synthesized HTTP origin is governed by the same gate");
    assert_eq!(crate::catalog::server_probe_result(id), Some(Outcome::InsecureOnly));
    crate::catalog::reset_servers_for_test();
}

#[test]
fn stored_credential_policy_allow_plaintext_keeps_dev_installation_usable() {
    let _g = nj_base::testlock::serial();
    let stored = source("dev-http", "developer-token");

    crate::catalog::reset_servers_for_test();
    install_stored_source(&stored, CredentialPolicy::HttpsOnly);
    assert!(crate::catalog::client_opt().is_none(), "the store policy rejects the same source");

    crate::catalog::reset_servers_for_test();
    let id = install_stored_source(&stored, CredentialPolicy::AllowPlaintext);
    assert_eq!(crate::catalog::current_server(), id);
    assert!(crate::catalog::client_opt().is_some(), "developer builds keep plaintext support");
    crate::catalog::reset_servers_for_test();
}

#[test]
fn stored_credential_policy_rejection_retains_insecure_recovery_metadata() {
    let _g = nj_base::testlock::serial();
    crate::catalog::reset_servers_for_test();
    let stored = source("recover-http", "stored-token");

    let id = install_stored_source(&stored, CredentialPolicy::HttpsOnly);

    assert_eq!(crate::catalog::server_ids().collect::<Vec<_>>(), vec![id]);
    assert_eq!(crate::catalog::server_facts(id).map(|f| f.name.as_str()), Some("recover-http"));
    assert_eq!(crate::catalog::server_probe_result(id), Some(Outcome::InsecureOnly));
    crate::catalog::reset_servers_for_test();
}

/// #95 step 8 / A2: the boot primary install (`install_captured_registry`, what
/// `RegistryPlan::DevInstall` and the boot gate's `install_pms_owned` both call) derives the
/// IP family from the ADVERTISED ADDRESS, not `origin.host()` — a `plex.direct` origin's host
/// is a certificate NAME `IpVersion::of_host` cannot parse as a literal, which is exactly why
/// R3(a) found this reading unknown on every real boot before the fix. The stored tier is
/// applied in the same write.
#[test]
fn a_boot_primary_install_of_a_plex_direct_origin_derives_ip_from_the_stored_address() {
    let _g = nj_base::testlock::serial();
    crate::catalog::reset_servers_for_test();
    let origin = Origin::parse("https://192-168-1-50.h4sh.plex.direct:32400").unwrap();
    install_captured_registry(&origin, "192.168.1.50", "tok",
        Some(probe::Location::Local), None, &[], Some("cid"));
    let id = crate::catalog::current_server();
    let client = crate::catalog::client_for(id).expect("the primary is registered and current");
    assert_eq!(client.link(), Some(probe::Location::Local), "the stored tier");
    assert_eq!(
        client.ip_version(),
        Some(crate::catalog::IpVersion::V4),
        "derived from the address, not the plex.direct hostname `origin.host()` carries"
    );
    crate::catalog::reset_servers_for_test();
}

/// After *Delete all local data* or a sign-out the cached session names no install; a registration
/// that was handed the identity uses that, never the empty cache.
#[test]
fn post_sign_out_registration_keeps_the_captured_client_id() {
    let _g = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("registration-after-sign-out");
    crate::catalog::reset_servers_for_test();
    let captured = crate::catalog::session::load().client_id;
    assert!(!captured.is_empty());
    crate::catalog::session::revoke_cached_session();
    assert!(crate::catalog::session::peek().client_id.is_empty());
    execute_session_registry(&owner::RegistryPlan::DevInstall {
        primary: crate::catalog::session::ServerRef { address: "server.example.test".into(), port: 32400,
            origin_url: "https://server.example.test:32400".into(), token: "synthetic-token".into(),
            tier: Some(probe::Location::Local), ..Default::default() },
        extras: Vec::new(), client_id: captured.clone(),
    });
    let client = crate::catalog::client_opt().unwrap();
    assert_eq!(client.client_id_for_test(), captured,
        "the install must use the captured identity even while CACHE is revoked");
    crate::catalog::reset_servers_for_test();
}

// ---- plaintext grants through the registry ----

fn lan_source(token: &str) -> SourceRef {
    let mut stored = source("lan-http", token);
    stored.origin_url = "http://192.168.0.10:32400".into();
    stored
}

/// **A session file never reactivates a plaintext origin by itself.** A stored source naming the
/// LAN plaintext address the person once allowed registers tokenless and insecure-only until its
/// server has answered as itself on this network and a grant is minted — the consent is remembered, the transport is not.
#[test]
fn a_stored_plaintext_source_stays_tokenless_without_a_fresh_grant() {
    let _g = nj_base::testlock::serial();
    crate::catalog::reset_servers_for_test();
    crate::catalog::grant::reset_for_test();
    let id = install_stored_source(&lan_source("stored-token"), CredentialPolicy::HttpsOnly);
    assert!(crate::catalog::client_opt().is_none());
    assert_eq!(crate::catalog::client_for(id).unwrap().current_token(), "");
    assert_eq!(crate::catalog::server_probe_result(id), Some(Outcome::InsecureOnly));
    crate::catalog::reset_servers_for_test();
}

/// **Revocation takes the credential off every published client at once.** Under a live grant the
/// slot is credentialed and current; revoking the grant (Settings), a network change or a change
/// of user blanks the token in place — every reference already handed out follows — marks the slot
/// insecure-only and moves `current` off it.
#[test]
fn revoking_a_grant_blanks_the_published_client_in_place() {
    use crate::catalog::grant;
    let _g = nj_base::testlock::serial();
    let origin = Origin::http("192.168.0.10", 32400);
    for end in ["revoke", "network", "identity"] {
        crate::catalog::reset_servers_for_test();
        grant::reset_for_test();
        grant::mint_jellyfin(grant::scope(), "server-a", &origin).unwrap();
        let id = install_stored_source(&lan_source("granted-token"), CredentialPolicy::HttpsOnly);
        let held = crate::catalog::client_opt().expect("the grant makes the slot current");
        assert_eq!(held.current_token(), "granted-token");
        match end {
            "revoke" => assert!(grant::revoke(&grant::jellyfin_machine("server-a"))),
            "network" => grant::network_changed(),
            _ => grant::identity_changed(),
        }
        assert_eq!(held.current_token(), "", "{end}");
        assert!(crate::catalog::client_opt().is_none(), "{end}");
        assert_eq!(crate::catalog::server_probe_result(id), Some(Outcome::InsecureOnly), "{end}");
    }
    grant::reset_for_test();
    crate::catalog::reset_servers_for_test();
}
