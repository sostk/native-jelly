//! Calls to the set's audio service, `luna://com.webos.service.audio/<method>`, for the audio
//! bypass (`player::bypass`): the `UMI/register`, `tv/setQualityAttribute`, `UMI/connect`,
//! `UMI/disconnect` and `UMI/unregister` sequence LG's own player sends when its pipeline's sound
//! starts and stops. On an LG G6 (webOS 26, release 11.2.0) those methods are in the
//! `default.permission` group (`api-permissions.d/default.permission.api.json`).
//!
//! **Under a name, never anonymously.** `UMI/register` builds a string from the caller's service
//! name, and from a nameless client it aborts the whole audio daemon (`ConnectionManager::_register`
//! throws `std::logic_error`; four restarts of audiod, measured on the G6, 2026-12-14). The app id
//! is already held by the process, so the calls go out under a name in
//! `com.webos.avconnector.*`, the pattern the role file appinstalld generates for a native app
//! allows and lets call `com.webos.service.audio` (`/var/luna-service2-dev/roles.d/<id>.app.json`),
//! and the one LG's own media libraries register in the app's process. If that registration is
//! refused, nothing is called.
//!
//! Blocking, one round trip per call: call it from a worker or the GStreamer streaming thread,
//! never the frame thread.

#[cfg(all(not(feature = "hostsim"), not(any(test, feature = "test-support"))))]
const SERVICE: &str = "luna://com.webos.service.audio/";

/// `Ok` with the reply when the service answered `returnValue: true`; `Err` with its words, or
/// with why nothing was asked, otherwise.
#[cfg_attr(any(feature = "hostsim", feature = "test-support"), allow(dead_code))]
fn parse(reply: &str) -> Result<String, String> {
    let value: serde_json::Value = serde_json::from_str(reply).map_err(|_| format!("unreadable reply {reply:?}"))?;
    if value.get("returnValue").and_then(serde_json::Value::as_bool) == Some(true) {
        return Ok(reply.to_string());
    }
    Err(value.get("errorText").and_then(serde_json::Value::as_str).unwrap_or(reply).to_string())
}

#[cfg_attr(any(feature = "hostsim", feature = "test-support"), allow(dead_code))]
const UMI_MIXER: &str = r#""source":"AMIXER","sourcePort":4,"sink":"MAIN""#;
#[cfg_attr(any(feature = "hostsim", feature = "test-support"), allow(dead_code))]
const UMI_ATTRIBUTE: &str =
    r#""pipelineAttribute":{"sourceType":"MEDIA","sourceAttribute":"MEDIA","playFormatType":"media"}"#;

#[cfg_attr(any(feature = "hostsim", feature = "test-support"), allow(dead_code))]
fn umi_pipeline(pipeline_id: &str) -> String {
    format!(r#""pipelineId":"{pipeline_id}","streamType":"umimedia""#)
}

/// The three calls LG's player makes when its pipeline's sound starts: register the pipeline,
/// report the input (TrueHD as `truehd`; DTS-HD as `pcm`, which Kodi reports and which the G6
/// passes as DTS-HD MA and DTS:X; the channels; Atmos), connect mixer port 4 to the main output.
#[cfg_attr(any(feature = "hostsim", feature = "test-support"), allow(dead_code))]
fn connect_calls(stream: &crate::tv::AudioStream) -> [(&'static str, String); 3] {
    let pipeline = umi_pipeline(&stream.pipeline_id);
    let codec = if stream.truehd { "truehd" } else { "pcm" };
    let channels = stream.channels;
    let immersive = if stream.truehd && stream.atmos { "atmos" } else { "none" };
    [
        ("UMI/register", format!("{{{pipeline}}}")),
        (
            "tv/setQualityAttribute",
            format!(
                r#"{{"categoryType":"audioInputInfo","requestType":"setAudioInputInfo","pipelineInfo":{{{pipeline},"resource":"AMIXER4","sourceType":"MEDIA","sourceAttribute":"MEDIA","contentType":"movie","pipelinetype":"audiovideo"}},"categoryInfo":{{"codec":"{codec}","channel":"{channels}","immersive":"{immersive}"}}}}"#
            ),
        ),
        ("UMI/connect", format!(r#"{{{pipeline},{UMI_MIXER},{UMI_ATTRIBUTE},"activate":true}}"#)),
    ]
}

/// The two calls that remove the stream `pipeline_id` names: disconnect it from the main output,
/// then unregister it.
#[cfg_attr(any(feature = "hostsim", feature = "test-support"), allow(dead_code))]
fn disconnect_calls(pipeline_id: &str) -> [(&'static str, String); 2] {
    let pipeline = umi_pipeline(pipeline_id);
    [("UMI/disconnect", format!("{{{pipeline},{UMI_MIXER}}}")), ("UMI/unregister", format!("{{{pipeline},{UMI_ATTRIBUTE}}}"))]
}

/// A client of the audio service under its own bus name, held until dropped: the service ties a
/// registered pipeline to the client that registered it and removes the pipeline when that client
/// leaves the bus. Registered and dropped around each batch of calls, the stream was connected
/// (`connectStatus: true`) and then gone from `UMI/getStatus` seconds later, with silence at the
/// receiver (an LG G6, webOS 26, 2026-12-14); the caller therefore keeps one session from
/// `UMI/register` to `UMI/unregister`.
#[cfg(any(feature = "hostsim", test, feature = "test-support"))]
pub fn open() -> Result<Box<dyn crate::tv::AudioSession>, String> {
    Err("not a television".into())
}

#[cfg(all(not(feature = "hostsim"), not(any(test, feature = "test-support"))))]
pub fn open() -> Result<Box<dyn crate::tv::AudioSession>, String> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEQ: AtomicU32 = AtomicU32::new(0);
    // Unique per session: the previous title's session may still be closing on its worker.
    let name = format!("com.webos.avconnector.nativejelly-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
    let registration = super::ls2::register_named(&name).map_err(|e| format!("bus name {name} refused: {e}"))?;
    Ok(Box::new(Session(registration)))
}

#[cfg(all(not(feature = "hostsim"), not(any(test, feature = "test-support"))))]
struct Session(super::ls2::Registration);

// SAFETY: the registration owns its bus handle and glib context; a session is used by one thread at
// a time (the bypass's streaming thread for the connect, then one worker for the removal), and
// luna-service2 handles may move between threads that do not use them concurrently.
#[cfg(all(not(feature = "hostsim"), not(any(test, feature = "test-support"))))]
unsafe impl Send for Session {}

#[cfg(all(not(feature = "hostsim"), not(any(test, feature = "test-support"))))]
impl Session {
    /// Each `(method, payload)` in order, with its answer.
    fn run(&self, calls: &[(&'static str, String)]) -> Vec<crate::tv::AudioAnswer> {
        const BUDGET: std::time::Duration = std::time::Duration::from_secs(2);
        calls
            .iter()
            .map(|(method, payload)| {
                let answer = self.0.call(&format!("{SERVICE}{method}"), payload, BUDGET)
                    .map_err(|_| format!("{method}: no answer"))
                    .and_then(|reply| parse(&reply));
                (*method, answer)
            })
            .collect()
    }
}

#[cfg(all(not(feature = "hostsim"), not(any(test, feature = "test-support"))))]
impl crate::tv::AudioSession for Session {
    fn connect(&self, stream: &crate::tv::AudioStream) -> Vec<crate::tv::AudioAnswer> {
        self.run(&connect_calls(stream))
    }
    fn disconnect(&self, pipeline_id: &str) -> Vec<crate::tv::AudioAnswer> {
        self.run(&disconnect_calls(pipeline_id))
    }
}

#[cfg(test)]
mod tests {
    use super::{connect_calls, disconnect_calls, parse};
    use crate::tv::AudioStream;

    #[test]
    fn an_answer_is_its_return_value() {
        assert!(parse(r#"{"returnValue":true}"#).is_ok());
        assert_eq!(parse(r#"{"returnValue":false,"errorText":"Invalid pipelineId"}"#), Err("Invalid pipelineId".into()));
        assert!(parse("not json").is_err());
    }

    #[test]
    fn the_connect_calls_carry_the_streams_own_pipeline_id() {
        let stream = AudioStream { pipeline_id: "_abc".into(), truehd: true, atmos: true, channels: 8 };
        let calls = connect_calls(&stream);
        let methods: Vec<&str> = calls.iter().map(|(m, _)| *m).collect();
        assert_eq!(methods, ["UMI/register", "tv/setQualityAttribute", "UMI/connect"]);
        for (method, payload) in &calls {
            let v: serde_json::Value = serde_json::from_str(payload).unwrap_or_else(|e| panic!("{method}: {e}: {payload}"));
            let id = v.get("pipelineId").or_else(|| v.pointer("/pipelineInfo/pipelineId"));
            assert_eq!(id.and_then(|v| v.as_str()), Some("_abc"), "{method}");
        }
        let quality: serde_json::Value = serde_json::from_str(&calls[1].1).unwrap();
        assert_eq!(quality["categoryInfo"]["codec"], "truehd");
        assert_eq!(quality["categoryInfo"]["immersive"], "atmos");
        assert_eq!(quality["categoryInfo"]["channel"], "8");
        assert_eq!(quality["pipelineInfo"]["resource"], "AMIXER4");
        let connect: serde_json::Value = serde_json::from_str(&calls[2].1).unwrap();
        assert_eq!((connect["sourcePort"].as_i64(), connect["activate"].as_bool()), (Some(4), Some(true)));
    }

    #[test]
    fn dts_hd_is_reported_as_kodi_reports_it_and_never_as_atmos() {
        let stream = AudioStream { pipeline_id: "_x".into(), truehd: false, atmos: true, channels: 8 };
        let quality: serde_json::Value = serde_json::from_str(&connect_calls(&stream)[1].1).unwrap();
        assert_eq!((quality["categoryInfo"]["codec"].as_str(), quality["categoryInfo"]["immersive"].as_str()), (Some("pcm"), Some("none")));
    }

    #[test]
    fn the_removal_disconnects_then_unregisters_the_same_pipeline() {
        let calls = disconnect_calls("_abc");
        assert_eq!(calls.iter().map(|(m, _)| *m).collect::<Vec<_>>(), ["UMI/disconnect", "UMI/unregister"]);
        for (method, payload) in &calls {
            let v: serde_json::Value = serde_json::from_str(payload).unwrap_or_else(|e| panic!("{method}: {e}: {payload}"));
            assert_eq!(v["pipelineId"], "_abc", "{method}");
        }
    }
}
