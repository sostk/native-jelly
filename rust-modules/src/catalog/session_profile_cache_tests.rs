//! The stored `ProfileCreds` records and the PIN verifier's shape check: what earlier builds wrote
//! is still read and kept.

use super::*;

fn verifier() -> PinVerifier {
    PinVerifier { salt: "0a".repeat(16), hash: "02".repeat(32), iters: 20_000, ..Default::default() }
}

#[test]
fn a_verifier_of_any_other_shape_is_not_kept() {
    assert!(verifier().valid_shape());
    assert!(!PinVerifier::default().valid_shape());
    assert!(!PinVerifier { iters: 0, ..verifier() }.valid_shape());
    assert!(!PinVerifier { iters: PinVerifier::MAX_ITERS + 1, ..verifier() }.valid_shape());
    assert!(!PinVerifier { hash: "02".repeat(31), ..verifier() }.valid_shape());
    assert!(!PinVerifier { salt: "zz".repeat(16), ..verifier() }.valid_shape());
    assert!(!PinVerifier { salt: "07".repeat(8), ..verifier() }.valid_shape(), "a short salt");
    // non-ASCII text of the right byte length must not be sliced mid-character
    assert!(!PinVerifier { salt: format!("aé{}", "a".repeat(29)), ..verifier() }.valid_shape());
}

/// The shapes the APP writes — a real primary with a tier and an https origin, a roster
/// entry with a credit, a verifier — survive `to_vec_pretty` → `load`'s re-parse. Written
/// after a device wiped its cache on boot (2026-09-06): `load` re-saves every plaintext
/// session it parses, so an entry the parser drops is gone after one launch.
#[test]
fn an_app_written_record_survives_the_parse_that_every_boot_re_saves() {
    let server = ServerRef {
        machine_id: "abc123".into(),
        address: "192.168.0.10".into(),
        port: 32400,
        token: "srv-tok".into(),
        tier: Some(Location::Local),
        origin_url: "https://192-168-0-10.abcdef.plex.direct:32400".into(),
        ..Default::default()
    };
    let source = SourceRef {
        machine_id: "abc123".into(),
        name: "nas".into(),
        shared_by: String::new(),
        owned: true,
        address: "192.168.0.10".into(),
        port: 32400,
        token: "srv-tok".into(),
        tier: Some(Location::Local),
        origin_url: "https://192-168-0-10.abcdef.plex.direct:32400".into(),
        ..Default::default()
    };
    let mut s = Session {
        client_id: "cid".into(),
        account_token: "acct".into(),
        server: server.clone(),
        ..Default::default()
    };
    s.user = UserRef {
        id: 7,
        uuid: "u-admin".into(),
        title: "Admin".into(),
        thumb: "https://plex.tv/users/x/avatar?c=1".into(),
        token: "user-tok".into(),
        plex_tv_token: None,
        extensions: Default::default(),
    };
    s.sources = vec![source.clone()];
    s.profiles.push(ProfileCreds {
        uuid: "u-admin".into(),
        user: s.user.clone(),
        server,
        sources: vec![source],
        pin: Some(verifier()),
        extensions: Default::default(),
    });
    let bytes = serde_json::to_vec_pretty(&s).unwrap();
    let back: Session = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        back.profiles.len(),
        1,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let c = &back.profiles[0];
    assert_eq!(c.uuid, "u-admin");
    assert_eq!(c.server.tier, Some(Location::Local));
    let pin = c.pin.as_ref().expect("the verifier is kept");
    assert_eq!((&pin.salt, &pin.hash, pin.iters), (&verifier().salt, &verifier().hash, 20_000));
}

/// A file written before the field existed parses with an empty cache, never fails.
#[test]
fn a_legacy_file_has_an_empty_cache() {
    let back: Session =
        serde_json::from_str(r#"{"client_id":"c","account_token":"a"}"#).unwrap();
    assert!(back.profiles.is_empty());
    let back: Session = serde_json::from_str(
        r#"{"client_id":"c","profiles":[{"uuid":"u","user":{"token":"t"},"server":{"address":"10.0.0.1","port":"nope"}}, 7]}"#,
    )
    .unwrap();
    assert!(
        back.profiles.is_empty(),
        "a malformed entry costs the entry, not the session"
    );
}
