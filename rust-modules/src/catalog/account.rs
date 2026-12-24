//! What is left of the plex.tv client: its transport and identity headers, and the log lines for an
//! answer that is refused or will not parse. Only its tests call it. What is logged, on a failure
//! only, is the **status**, the **shape** of the endpoint and — for a body that will not
//! deserialize — serde's error category and position, never a token or a body.
//!
//! [`backoff`] is the capped geometric delay the hub fetch's retry ladder steps
//! (`super::retry::backoff_secs`).
use serde::de::DeserializeOwned;
use std::time::Duration;

/// Identity + optional account token for plex.tv calls. `client_id` is the stable per-device
/// `X-Plex-Client-Identifier` (persisted across launches — plex.tv keys the authorized-device list
/// on it). `token` is the account token, if there is one.
pub struct AccountClient {
    client_id: String,
    token: Option<String>,
}

impl AccountClient {
    pub fn new(client_id: &str, token: Option<&str>) -> AccountClient {
        AccountClient {
            client_id: client_id.to_owned(),
            token: token.map(|t| t.to_owned()),
        }
    }

    /// The `X-Plex-*` identity headers every plex.tv request carries (+ the token when present).
    ///
    /// **This surface is the account's AUTHORIZED-DEVICE LIST**, and that is what decides which
    /// fields belong here. A user reads this list to find one television among several
    /// and revoke it, so every field that helps them TELL DEVICES APART belongs here: what the app
    /// is, what it runs on, which firmware, who made the panel, and the per-install identifier the
    /// entry is keyed on. Fields that exist so a SERVER can decide what to send — a codec profile,
    /// a screen size — do not: plex.tv sends no media.
    ///
    /// Every value comes from [`identity`](super::identity) rather than a literal here. The two
    /// lists had drifted on five of seven fields, and one of them ("Plex for webOS") read as an
    /// official Plex client in a stranger's account.
    ///
    /// Three of these were added when the control plane learned to reach a server over the public
    /// internet, because a reviewer signing in from somewhere else is exactly the person reading
    /// this list:
    ///
    /// * **`X-Plex-Platform-Version`** — the real firmware, off the set (`identity::platform_version`).
    ///   PMS has been told this since issue #22, and plex.tv had not been, so an account's list
    ///   said "webOS" with no version while `/status/sessions` said "webOS 6.5.2".
    /// * **`X-Plex-Device-Vendor`** — `LG`. Not a choice this app makes; see [`identity::VENDOR`].
    /// * **`X-Plex-Provides`** — `player`. plex.tv reports this field back per device in
    ///   `/api/v2/resources` (it is what `Resource::is_server` reads on the way in), so a client
    ///   that never sends it is asking to be classified by absence.
    ///
    /// Two headers the official webOS client sends are **deliberately absent**, because each is a claim this
    /// app cannot honestly make: `X-Plex-Device-Screen-Resolution` and `X-Plex-Features`.
    /// `X-Plex-Language` carries the UI language resolved at boot by
    /// `identity::language`, including the English fallback.
    fn headers(&self) -> Vec<String> {
        use super::identity as id;
        let mut h = vec![
            "Accept: application/json".to_string(),
            format!("X-Plex-Product: {}", id::PRODUCT),
            format!("X-Plex-Version: {}", id::VERSION),
            format!("X-Plex-Platform: {}", id::PLATFORM),
            format!("X-Plex-Platform-Version: {}", id::platform_version()),
            format!("X-Plex-Device: {}", id::DEVICE),
            format!("X-Plex-Device-Name: {}", id::device_name()),
            format!("X-Plex-Device-Vendor: {}", id::VENDOR),
            format!("X-Plex-Model: {}", id::MODEL),
            format!("X-Plex-Provides: {}", id::PROVIDES),
            format!("X-Plex-Client-Identifier: {}", self.client_id),
        ];
        if let Some(language) = id::language() {
            h.push(format!("X-Plex-Language: {language}"));
        }
        if let Some(t) = &self.token {
            h.push(format!("X-Plex-Token: {t}"));
        }
        h
    }

    /// The plain decode-or-nothing read, over the same transport and identity headers.
    pub(super) fn get<T: DeserializeOwned>(&self, url: &str) -> Option<T> {
        decode("GET", url, self.get_raw(url).ok()?)
    }

    fn get_raw(&self, url: &str) -> Result<nj_net::net::Resp, nj_net::net::RequestFailure> {
        nj_net::net::request_evidence(url, &self.headers(), "GET", None,
            nj_net::net::API, false, None, None)
    }

}

/// Is this a status by which plex.tv refused the IDENTITY a request carried (the token
/// `headers()` attached), as opposed to failing to serve it? One definition, read by the log line
/// below and by every caller that must tell "this account may not do this" from "no answer" — a
/// managed Plex Home profile's token gets 401 from `/api/v2/home/users` (#132), and reporting that
/// as a connection problem sends the person looking for a network fault that does not exist.
pub fn refuses_identity(status: u16) -> bool {
    matches!(status, 401 | 403)
}

/// Shared capped geometric delay. `misses == 0` is the base cadence; callers which count the
/// first failure as one pass `misses - 1` to preserve their established schedule.
pub(crate) fn backoff(misses: u32, base: Duration, ceiling: Duration) -> Duration {
    let factor = 1u32.checked_shl(misses.min(30)).unwrap_or(u32::MAX);
    base.checked_mul(factor).unwrap_or(ceiling).min(ceiling)
}

/// Status + body → the typed DTO, with a LOG LINE for each of the two ways that fails.
///
/// `net::request_tls_evidence` names its **transport** failures well (`net: curl rc=60 — peer
/// certificate has expired — the device clock may be wrong (…)`, worded by
/// `net::tls_verify_why`) and returns `Some(Resp)` for every
/// request that *completed*, whatever the server said in it. So the two failures that reach here
/// arrive carrying no description of themselves: a status this client declines, and a 2xx body
/// that will not deserialize. Both leave by the same `None`.
fn decode<T: DeserializeOwned>(verb: &str, url: &str, resp: nj_net::net::Resp) -> Option<T> {
    if !resp.ok() {
        log_status_failure(verb, url, resp.status);
        return None;
    }
    match serde_json::from_slice::<T>(&resp.body) {
        Ok(v) => Some(v),
        // `json_fault`, never `{e}`, which quotes the value it choked on. The byte count separates
        // "empty" from "a page of something else".
        Err(e) => {
            nj_base::eventlog::log(&format!(
                "account: {verb} {} -> HTTP {} but the body did not parse: {} ({} bytes)",
                endpoint_shape(url),
                resp.status,
                crate::http::json_fault(&e),
                resp.body.len()
            ));
            None
        }
    }
}

fn log_status_failure(verb: &str, url: &str, status: u16) {
    // 401/403 earns a word of its own because the app has nowhere else to say it: the request
    // arrived, and what plex.tv refused is the IDENTITY it carried — the token `headers()`
    // attached. Downstream that becomes a verdict about a server or a network (see this
    // function's doc for the exact copy), so the distinction has to be drawn in the line that
    // still knows it.
    let hint = if refuses_identity(status) {
        " — plex.tv refused this identity (token no longer valid?)"
    } else {
        ""
    };
    // Tagged for the CLIENT (`account:`) and not for the host, because the host is already in the
    // shape.
    nj_base::eventlog::log(&format!(
        "account: {verb} {} -> HTTP {}{hint}",
        endpoint_shape(url),
        status
    ));
}

/// The **shape** of one of this client's URLs, for a log line: host + path, every id-shaped segment
/// folded to `{id}`, and the query string dropped whole.
///
/// None of these URLs may be logged verbatim: the query goes entirely rather than field by field,
/// which would need re-auditing every time a parameter is added.
///
/// The host is kept, because it is the half that says WHICH service answered, and it is a `const`
/// in this crate rather than anything a user or a server chose.
fn endpoint_shape(url: &str) -> String {
    let path = url.split('?').next().unwrap_or(url);
    let path = path.split_once("://").map(|(_, rest)| rest).unwrap_or(path);
    let mut out = String::with_capacity(path.len());
    for (i, seg) in path.split('/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        // `i == 0` is the host, kept whole; everything after it is a path segment.
        if i > 0 && id_shaped(seg) {
            out.push_str("{id}");
        } else {
            out.push_str(seg);
        }
    }
    out
}

/// Is this path segment an identifier rather than a route name? Two shapes reach these endpoints: a
/// decimal id (`/api/v2/pins/12345`) and a hex guid or uuid (`/api/v2/home/users/{uuid}/switch`,
/// `/library/people/5d77682aeb5d26001f1de4b0`).
///
/// The rule is written to be safe in the direction that matters: an unrecognised id is worse than a
/// folded route name. It still keeps every literal segment of the URLs built here — `api`, `v2`,
/// `pins`, `resources`, `home`, `users`, `switch` — because each is either too short to be a guid or
/// contains a letter past `f`.
/// The test below enumerates them, so adding an endpoint whose name would fold is a failing test
/// rather than a log line that no longer says which call failed.
fn id_shaped(seg: &str) -> bool {
    if seg.is_empty() {
        return false;
    }
    seg.bytes().all(|b| b.is_ascii_digit())
        || (seg.len() >= 8 && seg.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_headers_use_the_same_honest_language_source_as_pms() {
        let headers = AccountClient::new("cid", None).headers();
        let sent = headers
            .iter()
            .find_map(|h| h.strip_prefix("X-Plex-Language: "));
        assert_eq!(sent, super::super::identity::language());
    }

    /// The log's shape rule, on the exact URLs this file builds. Both halves are
    /// asserted: the route survives (or the line stops saying which call failed) and every
    /// identifier does not — the pin id redeems the account token, the `?pin=` is a managed user's
    /// PIN, and a guid is an id no log needs.
    #[test]
    fn an_endpoint_shape_keeps_the_route_and_drops_every_identifier() {
        // create_pin / resources / home_users: the query is dropped, the route is untouched.
        assert_eq!(
            endpoint_shape("https://plex.tv/api/v2/pins?strong=false"),
            "plex.tv/api/v2/pins"
        );
        assert_eq!(
            endpoint_shape(
                "https://plex.tv/api/v2/resources?includeHttps=1&includeRelay=1&includeIPv6=1"
            ),
            "plex.tv/api/v2/resources"
        );
        assert_eq!(
            endpoint_shape("https://plex.tv/api/v2/home/users"),
            "plex.tv/api/v2/home/users"
        );

        // poll_pin: a decimal id folds — `auth.rs` refuses to log this number for a reason.
        let shape = endpoint_shape("https://plex.tv/api/v2/pins/1234567");
        assert_eq!(shape, "plex.tv/api/v2/pins/{id}");
        assert!(!shape.contains("1234567"));

        // switch_user: a uuid mid-path folds while the trailing route name survives, and the PIN
        // in the query is gone with the rest of it.
        let shape = endpoint_shape("https://plex.tv/api/v2/home/users/2b3c4d5e-6f70-4a81-9b2c-3d4e5f607182/switch?pin=4321");
        assert_eq!(shape, "plex.tv/api/v2/home/users/{id}/switch");
        assert!(!shape.contains("4321") && !shape.contains("2b3c"));

        // Another host is kept — it is which service answered — and a guid folds like any other id.
        assert_eq!(
            endpoint_shape(
                "https://discover.provider.plex.tv/library/people/5d77682aeb5d26001f1de4b0"
            ),
            "discover.provider.plex.tv/library/people/{id}"
        );
    }
}
