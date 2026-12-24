//! Who this client says it is — ONE set of constants for every request that names the client.
//!
//! This is an unofficial client and names itself as one: no first-party naming pattern, no one
//! developer's television model, no claim about a room the app cannot see.
//!
//! The client IDENTIFIER is deliberately not here — it is per-install, not per-build. It is minted
//! once from `/dev/urandom` and persisted by [`session`](super::session).

/// The product name. Unique, and not `Plex …` anything.
pub(crate) const PRODUCT: &str = "Native Jelly";

/// The app version, derived from `Cargo.toml` rather than written as a literal — `pkg/appinfo.json`
/// (which is the single source for the ipk's version) and this must not be able to disagree, and
/// the two literals this replaces were already stale in opposite directions before the first
/// release.
///
/// **A release reports the package version exactly; anything else reports the next MINOR with a
/// `-dev` suffix** — `0.5.0` published, `0.6.0-dev` in the tree, because trunk is where features
/// land and a patch is cut from an existing minor's own line. `rust-modules/build.rs` is where
/// that rule is written and why. Every other surface that reports a version — the telemetry
/// release, the lab snapshot, the usage context — reads the same `NJ_VERSION`, so they cannot
/// drift apart.
pub(crate) const VERSION: &str = env!("NJ_VERSION");

/// Device CLASS — what kind of thing this is. Generic on purpose: this app runs on any rooted
/// webOS 4.x panel, not on the model it was developed against.
pub(crate) const DEVICE: &str = "LG webOS TV";

/// The FRIENDLY name, which is what a user actually reads in plex.tv's device list and in the
/// server's Now Playing. Names the app rather than a room, so it is true on every install and
/// distinguishable from an official client sharing the same TV.
///
/// **A flavoured install says so.** Two builds can sit on one television now
/// ([`nj_base::paths::app_id`]) and they hold separate session files, so each mints its own
/// client identifier and each appears as its own device. Without the suffix
/// the server grows two entries spelled identically, and revoking "the one on the TV" is a
/// coin flip. The shipped app's name is unchanged, which matters because it is already in every
/// existing user's device list — a rename there would read as a new, unknown device.
pub(crate) fn device_name() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| match nj_base::paths::flavour() {
        None => "Native Jelly (LG TV)".to_string(),
        Some(f) => format!("Native Jelly {f} (LG TV)"),
    })
}

/// The HTTP `User-Agent` for the libcurl transport (plex.tv).
///
/// This was `PlexForWebOS/1.0 (LG webOS)` — the same impersonation as the product string and
/// arguably the worse one, since it is what lands in Plex's own server logs, and it named no
/// version that has ever existed.
pub(crate) fn user_agent() -> String {
    // An RFC 9110 product token admits no space.
    format!("{}/{VERSION} ({DEVICE})", PRODUCT.replace(' ', ""))
}

#[cfg(test)]
mod tests {
    /// Read the same `RELEASE_LINE` marker `build.rs::release_line` reads, so this test's
    /// expectation tracks that function's behavior instead of assuming trunk unconditionally.
    /// `None` on trunk (no marker); `Some((major, minor))` on a maintenance branch.
    fn release_line() -> Option<(u32, u32)> {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo = manifest_dir.parent()?;
        let content = std::fs::read_to_string(repo.join("RELEASE_LINE")).ok()?;
        let line = content.trim();
        let (major, minor) = line.split_once('.')?;
        Some((major.parse().ok()?, minor.parse().ok()?))
    }

    /// The point of the module: an unofficial client must not present as a first-party one.
    /// `Plex for <platform>` is Plex's documented pattern for its OWN apps.
    #[test]
    fn identity_never_claims_to_be_plex() {
        for s in [
            super::PRODUCT,
            super::DEVICE,
            super::device_name(),
            &super::user_agent(),
        ] {
            let low = s.to_ascii_lowercase();
            assert!(
                !low.starts_with("plex for"),
                "{s:?} uses Plex's own first-party naming pattern"
            );
            assert!(
                !low.starts_with("plexfor"),
                "{s:?} uses Plex's own first-party naming pattern"
            );
        }
    }

    /// The version must track the package, not a literal that goes stale the day it is written —
    /// and a build that is NOT a release must not report the published version.
    ///
    /// A release commit leaves every tracked file at the version it just published, so every
    /// developer build after it reported that exact number: to the server's device list, to Sentry as `nativejelly@X.Y.Z`, and on the diagnostics panel that
    /// is designed to be photographed into a bug report. Nothing downstream could tell the shipped
    /// binary from a working tree. So a non-release build names the version it is working TOWARDS,
    /// suffixed — `0.5.0` published, `0.6.0-dev` in the tree, the next MINOR because trunk is where
    /// features land and a patch release is cut from an existing minor's own line rather than from
    /// here — and that string is produced by `rust-modules/build.rs`, the only place the rule is
    /// written.
    ///
    /// **On a maintenance line** — a tracked `RELEASE_LINE` marker at the repo root — the next
    /// thing cut from it is a PATCH on the same `major.minor`, never a minor bump the line will
    /// never make (`build.rs::emit_version`'s maintenance-line arm). This checkout carries such a
    /// marker while `release/v0.6` exists, so this test reads it the same way `build.rs` does
    /// rather than assuming trunk's rule unconditionally.
    #[test]
    fn version_is_the_package_or_the_next_minor_dev() {
        let pkg = env!("CARGO_PKG_VERSION");
        let v = super::VERSION;
        assert!(super::user_agent().contains(v));
        // The same input `build.rs` decides on: set by the Makefile for `RELEASE=1` and by
        // nothing else, so an ordinary `make check` compiles the developer answer.
        let release = matches!(option_env!("NJ_RELEASE"), Some(s) if !s.is_empty());
        match v.strip_suffix("-dev") {
            None => {
                assert!(release, "a non-release build reports the published version {v:?}");
                assert_eq!(v, pkg, "a release build reports the package version exactly");
            }
            Some(base) => {
                assert!(!release, "a RELEASE build must report {pkg:?} exactly, not {v:?}");
                let n: Vec<u32> = pkg
                    .split('.')
                    .map(|p| p.parse().expect("the package version is three integers"))
                    .collect();
                assert_eq!(n.len(), 3, "the package version is three integers");
                let expected = match release_line() {
                    Some((line_major, line_minor)) => {
                        assert_eq!(
                            (line_major, line_minor),
                            (n[0], n[1]),
                            "the RELEASE_LINE marker names this checkout's own major.minor"
                        );
                        format!("{}.{}.{}", n[0], n[1], n[2] + 1)
                    }
                    None => format!("{}.{}.0", n[0], n[1] + 1),
                };
                assert_eq!(
                    base,
                    expected,
                    "a developer build on trunk names the next MINOR with the patch reset; on a \
                     RELEASE_LINE maintenance branch it names the next PATCH on that line instead"
                );
            }
        }
    }

    /// The developer's own panel must not be reported as every user's hardware.
    #[test]
    fn no_specific_model_is_asserted() {
        for s in [
            super::DEVICE,
            super::device_name(),
        ] {
            assert!(
                !s.contains("49SM9000"),
                "{s:?} names the author's television"
            );
        }
    }

    /// The shipped app's device name must not move — it is already in every existing user's
    /// authorized-device list, and a rename there reads as a new, unknown device. A flavoured
    /// install must move, or the two separate sign-ins are indistinguishable in that list.
    #[test]
    fn only_a_flavoured_install_renames_the_device() {
        let name = super::device_name();
        match nj_base::paths::flavour() {
            None => assert_eq!(name, "Native Jelly (LG TV)"),
            Some(f) => assert!(name.contains(f), "{name:?} does not name the {f} install"),
        }
        assert!(name.starts_with("Native Jelly"));
    }

    #[test]
    fn a_process_locale_becomes_a_safe_plex_language_tag() {
        assert_eq!(
            nj_platform::i18n::normalize("en_US.UTF-8"),
            Some("en-US".into())
        );
        assert_eq!(
            nj_platform::i18n::normalize("mn_Cyrl_MN.UTF-8"),
            Some("mn-Cyrl-MN".into())
        );
        assert_eq!(nj_platform::i18n::normalize("pt-BR"), Some("pt-BR".into()));
        assert_eq!(nj_platform::i18n::normalize("C.UTF-8"), None);
        assert_eq!(nj_platform::i18n::normalize("POSIX"), None);
        assert_eq!(
            nj_platform::i18n::normalize("en_US\r\nX-Plex-Token: stolen"),
            None
        );
    }
}
