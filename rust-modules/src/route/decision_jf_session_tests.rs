//! The session contract a playback keeps with Jellyfin across encoder replacements: what the wire
//! `PlayMethod` says, which media source a re-negotiation names, and what retiring a superseded
//! encoder does — and must not do — to the user's resume point and play count.
//!
//! A seek, a track switch, a quality change and every resumed conversion replace the encoder under
//! a new `PlaySessionId`. The official web client does the same (`changeStream`): it re-asks
//! PlaybackInfo for the CURRENT media source, ends the old job with
//! `DELETE /Videos/ActiveEncodings`, and goes on reporting `/Progress` — the playback never
//! restarts in the server's eyes.

use super::*;
use super::test_support::*;

const HEVC_EAC3: &str = r#"{"Type":"Video","Codec":"hevc","Index":0},{"Type":"Audio","Codec":"eac3","Index":1,"Channels":6}"#;

fn video_transcode_info() -> String {
    let url = format!(
        "/videos/{JF_GUID}/stream.mkv?VideoCodec=h264&AudioCodec=aac&TranscodeReasons=VideoCodecNotSupported&PlaySessionId=ps-loopback"
    );
    playback_info(false, "mkv", HEVC_EAC3, Some(&url))
}

fn remux_info() -> String {
    let url = format!(
        "/videos/{JF_GUID}/stream.mkv?VideoCodec=hevc&AudioCodec=eac3&TranscodeReasons=ContainerNotSupported&PlaySessionId=ps-loopback"
    );
    playback_info(false, "avi", HEVC_EAC3, Some(&url))
}

fn loopback(info: String) -> JfLoopback {
    assert!(nj_net::net::global_init() && crate::curlio::available());
    JfLoopback::start(info, user_config(None, true, None, "Default"))
}

fn encode(lb: &JfLoopback, session: &str, continues: &str, offset_secs: i64, contract: crate::catalog::EncodeContract) {
    let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
    let rk = jf_rk();
    let spec = transcode_spec(
        &rk,
        session,
        session,
        continues,
        crate::catalog::TranscodeOffset::from_seconds(offset_secs),
        2,
        0,
        contract,
        nj_platform::devcaps::caps(),
    );
    assert!(
        matches!(client.transcode(&spec), crate::catalog::Negotiation::Playable(_)),
        "the loopback negotiates {session}"
    );
}

fn report(lb: &JfLoopback, session: &str, state: crate::catalog::TimelineState, time_ms: i64) {
    let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
    let rk = jf_rk();
    assert!(client.timeline(&crate::catalog::TimelineReport {
        rating_key: &rk,
        state,
        time_ms,
        duration_ms: 7_200_000,
        session,
        play_queue_id: "",
        play_queue_item_id: "",
        audio_stream_id: 2,
        subtitle_stream_id: 0,
        presented: true,
    }));
}

fn posts<'a>(requests: &'a [JfRequest], path: &str) -> Vec<&'a JfRequest> {
    let line = format!("POST {path} ");
    let query = format!("POST {path}?");
    requests.iter().filter(|r| r.line.starts_with(&line) || r.line.starts_with(&query)).collect()
}

/// A remux is ffmpeg copying streams into a new container from the `TranscodingUrl`. The server
/// itself marks every TranscodingUrl playback `Transcode` (`MediaInfoHelper`), the web client
/// reports it so, and the dashboard derives "Remux" from `TranscodingInfo` — which the server
/// CLEARS on every report whose method is not `Transcode`.
#[test]
fn a_remux_reports_transcode_on_the_wire() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(remux_info());
    let contract = crate::catalog::EncodeContract { remux: true, ..Default::default() };
    encode(&lb, "jf-remux", "", 0, contract);
    report(&lb, "jf-remux", crate::catalog::TimelineState::Playing, 1_000);
    let seen = lb.finish();
    let playing = posts(&seen, "/Sessions/Playing");
    assert_eq!(playing.len(), 1, "{seen:?}");
    assert_eq!(playing[0].json()["PlayMethod"], "Transcode");
}

/// Retiring the encoder a seek replaced must end ITS job and nothing else. A `Stopped` report is
/// the wrong tool: the server writes its `PositionTicks` into the user's resume point, so the old
/// zero-position stop rewound "Continue Watching" to the start on every resumed conversion, and it
/// told every plugin the film had ended.
#[test]
fn retiring_a_replaced_encoder_ends_its_job_without_reporting_the_item_stopped() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(video_transcode_info());
    let contract = crate::catalog::EncodeContract { no_video_copy: true, ..Default::default() };
    encode(&lb, "jf-seek-abr-1", "", 0, contract);
    report(&lb, "jf-seek-abr-1", crate::catalog::TimelineState::Playing, 600_000);
    encode(&lb, "jf-seek-abr-2", "jf-seek-abr-1", 1_200, contract);

    let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
    assert!(client.transcode_stop("jf-seek-abr-1"));
    let seen = lb.finish();

    assert!(posts(&seen, "/Sessions/Playing/Stopped").is_empty(), "no stop for a playback still running: {seen:?}");
    let delete = seen
        .iter()
        .find(|r| r.line.starts_with("DELETE /Videos/ActiveEncodings?"))
        .unwrap_or_else(|| panic!("the old job was never ended: {seen:?}"));
    assert_eq!(query_param(&delete.line, "playSessionId"), Some("ps-loopback"), "{}", delete.line);
    assert!(query_param(&delete.line, "deviceId").is_some_and(|d| !d.is_empty()), "{}", delete.line);
}

/// The replacement is the SAME playback: it reports `/Progress`, not a second `/Sessions/Playing`
/// (which the server counts as another play), and it carries the start stamp of the first.
#[test]
fn a_replacement_encoder_continues_the_playback_it_replaced() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(video_transcode_info());
    let contract = crate::catalog::EncodeContract { no_video_copy: true, ..Default::default() };
    encode(&lb, "jf-cont-abr-1", "", 0, contract);
    report(&lb, "jf-cont-abr-1", crate::catalog::TimelineState::Playing, 600_000);
    encode(&lb, "jf-cont-abr-2", "jf-cont-abr-1", 1_200, contract);
    let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
    let _ = client.transcode_stop("jf-cont-abr-1");
    report(&lb, "jf-cont-abr-2", crate::catalog::TimelineState::Playing, 1_210_000);
    let seen = lb.finish();

    let playing = posts(&seen, "/Sessions/Playing");
    assert_eq!(playing.len(), 1, "one playback, one start: {seen:?}");
    let progress = posts(&seen, "/Sessions/Playing/Progress");
    assert_eq!(progress.len(), 1, "{seen:?}");
    assert_eq!(
        progress[0].json()["PlaybackStartTimeTicks"],
        playing[0].json()["PlaybackStartTimeTicks"],
        "the start stamp belongs to the playback, not to the encoder"
    );
}

/// A re-negotiation names the media source the playback is on. Without `MediaSourceId` the
/// server applies `AudioStreamIndex`/`SubtitleStreamIndex` to no source at all
/// (`MediaInfoHelper.SetDeviceSpecificData` matches them by source id), so a track switch on a
/// conversion played the default track.
#[test]
fn a_replacement_names_the_media_source_of_the_playback_it_replaces() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(video_transcode_info());
    let contract = crate::catalog::EncodeContract { no_video_copy: true, ..Default::default() };
    encode(&lb, "jf-src-abr-1", "", 0, contract);
    encode(&lb, "jf-src-abr-2", "jf-src-abr-1", 30, contract);
    let seen = lb.finish();
    let asks: Vec<_> = seen.iter().filter(|r| r.line.contains("/PlaybackInfo")).map(|r| r.json()).collect();
    assert_eq!(asks.len(), 2);
    assert_eq!(asks[1]["MediaSourceId"], JF_GUID, "{}", asks[1]);
    assert_eq!(asks[1]["AudioStreamIndex"], 1);
}

/// Without `MediaSourceId` the server applies neither track index (`SetDeviceSpecificData`), so
/// "subtitles off" went unheard: it embedded the item's default subtitle, a PGS track its ffmpeg
/// then failed to encode (live 12.0, 2026-10-08). A conversion that continues no known playback
/// names the item's own source, whose id is the item's.
#[test]
fn a_conversion_that_continues_nothing_still_names_the_items_source() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(video_transcode_info());
    let contract = crate::catalog::EncodeContract { no_video_copy: true, ..Default::default() };
    encode(&lb, "jf-fresh", "", 30, contract);
    let seen = lb.finish();
    let ask = seen.iter().find(|r| r.line.contains("/PlaybackInfo")).map(|r| r.json()).expect("asked");
    assert_eq!(ask["MediaSourceId"], JF_GUID, "{ask}");
    assert_eq!(ask["SubtitleStreamIndex"], -1, "{ask}");
}

/// An HLS contract (Auto's rungs) asks for an HLS conversion and plays the server's master as it
/// is. Jellyfin's master lists every segment from zero and has no `StartTimeTicks` — the player
/// starts at the segment covering the offset — and a segment request carrying `StartTimeTicks`
/// is refused by the server, so the offset is never appended. The video is re-encoded: a copy is
/// cut at the source's keyframes, which the playlist's durations follow only when the server could
/// extract them, and the player's timeline is built from those durations.
#[test]
fn an_hls_contract_asks_for_hls_and_keeps_the_masters_own_url() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let url = format!(
        "/videos/{JF_GUID}/master.m3u8?VideoCodec=h264&AudioCodec=aac&SegmentContainer=ts&SegmentLength=2&MinSegments=1&TranscodeReasons=ContainerBitrateExceedsLimit&PlaySessionId=ps-loopback"
    );
    let lb = loopback(playback_info(false, "mkv", HEVC_EAC3, Some(&url)));
    let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
    let rk = jf_rk();
    let contract = crate::catalog::EncodeContract {
        delivery: crate::catalog::TranscodeDelivery::FixedHls { seconds_per_segment: 2 },
        ceiling: Some(crate::catalog::Ceiling { max_kbps: 4000, max_w: 1280, max_h: 720 }),
        ..Default::default()
    };
    let spec = transcode_spec(&rk, "jf-hls", "jf-hls", "", crate::catalog::TranscodeOffset::from_seconds(600), 2, 0, contract, nj_platform::devcaps::caps());
    let n = match client.transcode(&spec) {
        crate::catalog::Negotiation::Playable(n) => n,
        _ => panic!("the loopback negotiates"),
    };
    let seen = lb.finish();

    assert!(n.url.contains("/master.m3u8?"), "{}", n.url);
    assert!(query_param(&n.url, "StartTimeTicks").is_none(), "{}", n.url);
    let ask = seen.iter().find(|r| r.line.contains("/PlaybackInfo")).map(|r| r.json()).expect("asked");
    assert_eq!(ask["StartTimeTicks"], 6_000_000_000i64, "the server still learns where playback is");
    assert_eq!(ask["AllowVideoStreamCopy"], false, "{ask}");
    assert_eq!(ask["EnableDirectStream"], false, "{ask}");
    let t = &ask["DeviceProfile"]["TranscodingProfiles"][0];
    assert_eq!((t["Protocol"].as_str(), t["Container"].as_str()), (Some("hls"), Some("ts")), "{t}");
    assert_eq!(t["SegmentLength"], 2, "{t}");
    assert_eq!(t["MinSegments"], 1, "{t}");
}

/// `info` with the media source's `RunTimeTicks` — the measured 2 h 16 min film (`jf/ticks.rs`).
fn with_runtime(info: String) -> String {
    info.replacen(r#""Protocol":"File""#, r#""Protocol":"File","RunTimeTicks":81772160000"#, 1)
}

/// **Regression: a transcode showed no total length.** The progressive conversion cannot carry its
/// own Segment Duration (Matroska written to a pipe), so the negotiation is the only place the
/// item's length is known. It rides out on `Negotiated` for a conversion and a direct play alike,
/// and an answer that does not state it says 0, never a guess.
#[test]
fn the_negotiation_carries_the_sources_runtime() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);

    let converted = transcode_at(with_runtime(video_transcode_info()), 600);
    assert_eq!(converted.method, crate::catalog::PlayMethod::Transcode);
    assert_eq!(converted.runtime_ns, 8_177_216_000_000, "the whole film, though the encode starts at 600 s");

    let lb = loopback(with_runtime(playback_info(true, "mkv", HEVC_EAC3, None)));
    let direct = negotiate_direct(&lb);
    let _ = lb.finish();
    assert_eq!(direct.method, crate::catalog::PlayMethod::DirectPlay);
    assert_eq!(direct.runtime_ns, 8_177_216_000_000);

    assert_eq!(transcode_at(video_transcode_info(), 0).runtime_ns, 0, "no RunTimeTicks, no runtime");
}

/// One video conversion of the loopback item against `info`, starting `offset_secs` in.
fn transcode_at(info: String, offset_secs: i64) -> crate::catalog::Negotiated {
    let lb = loopback(info);
    let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
    let rk = jf_rk();
    let contract = crate::catalog::EncodeContract { no_video_copy: true, ..Default::default() };
    let spec = transcode_spec(
        &rk,
        "jf-runtime",
        "jf-runtime",
        "",
        crate::catalog::TranscodeOffset::from_seconds(offset_secs),
        2,
        0,
        contract,
        nj_platform::devcaps::caps(),
    );
    let n = client.transcode(&spec).playable().expect("the loopback negotiates");
    let _ = lb.finish();
    n
}

/// `info` for a remote Http source whose fetch needs `headers` (`RequiredHttpHeaders`).
fn remote_info(headers: &str, direct: bool, url: Option<&str>) -> String {
    playback_info(direct, "mkv", HEVC_EAC3, url).replacen(
        r#""Protocol":"File""#,
        &format!(r#""Protocol":"Http","IsRemote":true,"Path":"https://media.invalid/a.mkv","RequiredHttpHeaders":{headers}"#),
        1,
    )
}

fn negotiate_direct(lb: &JfLoopback) -> crate::catalog::Negotiated {
    match ask_with(lb, true, false) {
        crate::catalog::Negotiation::Playable(n) => n,
        _ => panic!("the loopback negotiates"),
    }
}

/// The ask for a Live TV channel, under `session`.
fn channel(lb: &JfLoopback, session: &str, direct_play: bool) -> crate::catalog::Negotiated {
    match ask_for(lb, session, direct_play, true, false) {
        crate::catalog::Negotiation::Playable(n) => n,
        _ => panic!("the loopback negotiates"),
    }
}

fn ask_with(lb: &JfLoopback, direct_play: bool, direct_unproven: bool) -> crate::catalog::Negotiation {
    ask_for(lb, "jf-remote", direct_play, false, direct_unproven)
}

fn ask_for(lb: &JfLoopback, session: &str, direct_play: bool, live: bool, direct_unproven: bool) -> crate::catalog::Negotiation {
    let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
    let rk = jf_rk();
    client.negotiate(&crate::catalog::PlaybackAsk {
        rk: &rk,
        session,
        media_source_id: None,
        audio_index: None,
        subtitle_index: None,
        start_ticks: 0,
        ceiling: None,
        direct_play,
        live,
        direct_unproven,
        video_copy: true,
        forced: false,
        burn: false,
        hls_segment_secs: None,
        caps: nj_platform::devcaps::caps(),
    })
}

fn negotiate_asking(lb: &JfLoopback, direct_play: bool, direct_unproven: bool) -> crate::catalog::Negotiated {
    match ask_with(lb, direct_play, direct_unproven) {
        crate::catalog::Negotiation::Playable(n) => n,
        _ => panic!("the loopback negotiates"),
    }
}

/// The server fetches a remote source itself, and its static proxy forwards only `User-Agent` of
/// the source's `RequiredHttpHeaders` (`FileStreamResponseHelpers.GetStaticRemoteStreamResult`);
/// ffmpeg is given `User-Agent` and `Referer`. A source that needs a `Referer` is therefore asked
/// again without direct play, and played from the server's conversion — never from its own `Path`.
#[test]
fn a_remote_source_needing_a_header_the_static_proxy_drops_plays_through_ffmpeg() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let headers = r#"{"User-Agent":"ua","Referer":"https://ref.invalid/"}"#;
    let lb = loopback(remote_info(headers, true, None));
    let url = format!("/videos/{JF_GUID}/stream.mkv?VideoCodec=hevc&AudioCodec=eac3&TranscodeReasons=DirectPlayError&PlaySessionId=ps-loopback");
    lb.answer_converted(&remote_info(headers, false, Some(&url)));
    let n = negotiate_direct(&lb);
    let seen = lb.finish();

    assert_eq!(n.method, crate::catalog::PlayMethod::Transcode, "{}", n.url);
    assert!(n.url.contains("/videos/") && !n.url.contains("static=true"), "{}", n.url);
    assert!(!n.url.contains("media.invalid"), "{}", n.url);
    let asks: Vec<_> = seen.iter().filter(|r| r.line.contains("/PlaybackInfo")).map(|r| r.json()).collect();
    assert_eq!(asks.len(), 2, "{seen:?}");
    assert_eq!(asks[1]["EnableDirectPlay"], false, "{}", asks[1]);
}

/// A `User-Agent` alone is one the static proxy does send, so such a source still plays directly.
#[test]
fn a_remote_source_needing_only_a_user_agent_still_plays_directly() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(remote_info(r#"{"User-Agent":"ua"}"#, true, None));
    let n = negotiate_direct(&lb);
    let seen = lb.finish();

    assert_eq!(n.method, crate::catalog::PlayMethod::DirectPlay, "{}", n.url);
    assert!(n.url.contains("static=true") && !n.url.contains("media.invalid"), "{}", n.url);
    assert_eq!(seen.iter().filter(|r| r.line.contains("/PlaybackInfo")).count(), 1, "{seen:?}");
}

/// A server that converts nothing (AIOStreams: remote files, `SupportsTranscoding:false`, no
/// `TranscodingUrl`) answering an item whose audio tracks state no codec. AIOStreams guesses its
/// stream metadata from the file name, and here it guessed none.
fn no_conversion_info() -> String {
    let streams = r#"{"Type":"Video","Codec":"hevc","Index":0},{"Type":"Audio","Index":1,"DisplayTitle":"Audio 1"}"#;
    playback_info(true, "mkv", streams, None)
        .replace(r#""SupportsTranscoding":true"#, r#""SupportsTranscoding":false"#)
}

/// When the route declined direct play ONLY for want of facts (`direct_unproven`), a server with
/// nothing else to give plays the file rather than ending `NoDeliveryMethod` — the refusal that
/// kept every AIOStreams title, and every Continue Watching card, from playing.
#[test]
fn a_server_that_converts_nothing_plays_a_source_declined_only_for_want_of_facts() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(no_conversion_info());
    let n = negotiate_asking(&lb, false, true);
    let seen = lb.finish();

    assert_eq!(n.method, crate::catalog::PlayMethod::DirectPlay, "{}", n.url);
    assert!(n.url.contains("static=true"), "{}", n.url);
    assert_eq!(seen.iter().filter(|r| r.line.contains("/PlaybackInfo")).count(), 1, "{seen:?}");
}

/// A REAL decline — the user's Disabled setting, a relay, a codec the panel cannot decode — is
/// not overridden because the server converts nothing. The same answer a Jellyfin account with
/// transcoding disabled sends; it ends in the server's honest refusal, as before.
#[test]
fn a_server_that_converts_nothing_still_refuses_a_source_the_route_declined() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(no_conversion_info());
    let n = ask_with(&lb, false, false);
    let _ = lb.finish();

    assert!(
        matches!(n, crate::catalog::Negotiation::Refused(crate::catalog::Refusal::NoDeliveryMethod)),
        "{n:?}"
    );
}

/// A server that DOES offer a conversion keeps it, even for a decline made for want of facts —
/// the fallback is for a server with nothing else to give, not a way around the local gate.
#[test]
fn a_conversion_the_server_offers_is_still_taken_when_direct_play_was_not_asked() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let url = format!("/videos/{JF_GUID}/stream.mkv?VideoCodec=h264&AudioCodec=aac&TranscodeReasons=VideoCodecNotSupported&PlaySessionId=ps-loopback");
    let lb = loopback(playback_info(true, "mkv", HEVC_EAC3, Some(&url)));
    let n = negotiate_asking(&lb, false, true);
    let _ = lb.finish();

    assert_eq!(n.method, crate::catalog::PlayMethod::Transcode, "{}", n.url);
}

// ---- subtitles on a conversion (W1) ---------------------------------------------------------

const HEVC_EAC3_SRT: &str = r#"{"Type":"Video","Codec":"hevc","Index":0},{"Type":"Audio","Codec":"eac3","Index":1,"Channels":6},{"Type":"Subtitle","Codec":"subrip","Index":2,"Language":"eng","DeliveryMethod":"External","DeliveryUrl":"/Videos/0123456789abcdef0123456789abcdef/0123456789abcdef0123456789abcdef/Subtitles/2/0/Stream.srt?api_key=jf-token"}"#;

/// A remux whose text subtitle the server delivers as its own extracted file.
fn remux_with_external_subtitle_info() -> String {
    let url = format!(
        "/videos/{JF_GUID}/stream.mkv?VideoCodec=hevc&AudioCodec=eac3&TranscodeReasons=ContainerNotSupported&PlaySessionId=ps-loopback"
    );
    playback_info(false, "avi", HEVC_EAC3_SRT, Some(&url))
}

/// Picking a subtitle during a conversion re-negotiates WITHOUT forcing a burn: the server
/// delivers the text track as a file, the video stays copied, the new encoder replaces the old,
/// and the client draws the server's file.
#[test]
fn a_subtitle_picked_during_a_conversion_is_delivered_softly_not_burned() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    crate::player::reset_subtitle();
    let lb = loopback(remux_with_external_subtitle_info());
    let rk = jf_rk();
    let contract = crate::catalog::EncodeContract { remux: true, ..Default::default() };
    negotiate_jf_session(lb.sid, &rk, "jf-subs-old", contract);
    super::test_support::apply_plan(&mut ps,
        Plan {
            sid: lb.sid,
            sess: "jf-subs-logical".into(),
            tsession: "jf-subs-old".into(),
            url: format!("http://127.0.0.1/videos/{JF_GUID}/stream.mkv?PlaySessionId=ps-loopback"),
            contract,
            vcodec: "hevc".into(),
            acodec: "eac3".into(),
            ..Default::default()
        },
        &rk,
    );
    assert_eq!(cur_sub_sid(&ps), 0);

    // The viewer picks the embedded English text track (stream index 2, app id 3).
    commit_subtitle_selection(&mut ps, 0, 3, true);
    let expected = worker_ticket();
    assert!(retranscode_for(&mut ps, &expected, 90).is_some(), "the pick re-negotiates");
    let seen = lb.finish();

    let ask = seen.iter().filter(|r| r.line.contains("/PlaybackInfo")).last().expect("asked").json();
    assert_eq!(ask["SubtitleStreamIndex"], 2);
    assert_eq!(ask["AlwaysBurnInSubtitleWhenTranscoding"], false, "a pick is not a burn");
    assert_eq!(ask["AllowVideoStreamCopy"], true, "a soft subtitle keeps the video copyable");
    assert_ne!(transcode_session(&ps), "jf-subs-old", "the new encoder replaces the old");
    assert_eq!(
        ps.cur_sub_delivery,
        Some(crate::catalog::SubtitleDelivery::External {
            path: format!("/Videos/{JF_GUID}/{JF_GUID}/Subtitles/2/0/Stream.srt"),
            codec: "srt".into(),
        }),
    );
    assert!(client_renders_subtitle(&ps));
    assert!(crate::player::sidecar::selected());

    crate::player::reset_subtitle();
    reset_session(&mut ps);
    install_active_encoder("");
}

/// An external delivery the client cannot fetch through the server (a remote source's own
/// subtitle URL) is asked again as a burn, rather than selected and never drawn.
#[test]
fn an_external_subtitle_outside_the_server_is_asked_again_as_a_burn() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let streams = r#"{"Type":"Video","Codec":"hevc","Index":0},{"Type":"Audio","Codec":"eac3","Index":1,"Channels":6},{"Type":"Subtitle","Codec":"subrip","Index":2,"IsExternal":true,"DeliveryMethod":"External","DeliveryUrl":"https://subs.example.invalid/film.srt","IsExternalUrl":true}"#;
    let url = format!("/videos/{JF_GUID}/stream.mkv?VideoCodec=hevc&AudioCodec=eac3&TranscodeReasons=ContainerNotSupported&PlaySessionId=ps-loopback");
    let lb = loopback(playback_info(false, "avi", streams, Some(&url)));
    let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
    let rk = jf_rk();
    let contract = crate::catalog::EncodeContract { remux: true, ..Default::default() };
    let spec = transcode_spec(&rk, "jf-remote-sub", "jf-remote-sub", "", crate::catalog::TranscodeOffset::from_seconds(0), 0, 3, contract, nj_platform::devcaps::caps());
    let n = client.transcode(&spec).playable().expect("playable");
    let seen = lb.finish();

    let asks: Vec<_> = seen.iter().filter(|r| r.line.contains("/PlaybackInfo")).map(|r| r.json()).collect();
    assert_eq!(asks.len(), 2, "{seen:?}");
    assert_eq!(asks[0]["AlwaysBurnInSubtitleWhenTranscoding"], false);
    assert_eq!(asks[1]["AlwaysBurnInSubtitleWhenTranscoding"], true);
    assert_eq!(n.subtitle, Some(crate::catalog::SubtitleDelivery::Burned));
}

/// Jellyfin 12.0 as measured on 2026-10-18: offered a bitmap `Embed` profile, it delivers a SubRip
/// track of a conversion as `pgssub` (`-codec:s:0 pgssub`, which ffmpeg cannot encode — the stream
/// answered 500 for two such titles on the dev set); offered the sidecars alone,
/// it answers `External`.
fn jellyfin_subtitle_answer(ask: &serde_json::Value) -> String {
    let bitmap_embed = ask["DeviceProfile"]["SubtitleProfiles"]
        .as_array()
        .is_some_and(|p| p.iter().any(|s| s["Format"] == "pgssub" && s["Method"] == "Embed"));
    let base = format!("/videos/{JF_GUID}/stream.mkv?VideoCodec=h264,hevc&AudioCodec=ac3,eac3,aac&TranscodeReasons=AudioCodecNotSupported,DirectPlayError&PlaySessionId=ps-loopback");
    let (delivery, url) = if bitmap_embed {
        (r#""DeliveryMethod":"Embed""#.to_string(), format!("{base}&SubtitleStreamIndex=2&SubtitleMethod=Embed&SubtitleCodec=pgssub"))
    } else {
        (format!(r#""DeliveryMethod":"External","DeliveryUrl":"/Videos/{JF_GUID}/{JF_GUID}/Subtitles/2/0/Stream.subrip""#), base)
    };
    let streams = format!(
        r#"{{"Type":"Video","Codec":"hevc","Index":0}},{{"Type":"Audio","Codec":"truehd","Index":1,"Channels":8}},{{"Type":"Subtitle","Codec":"subrip","Index":2,"IsForced":true,"IsTextSubtitleStream":true,{delivery}}}"#
    );
    playback_info(false, "mkv", &streams, Some(&url))
}

/// A text track the server answers as an embedded bitmap is asked for again without the bitmap
/// formats, and lands as the server's sidecar — not embedded (a stream the server cannot produce)
/// and not burned.
#[test]
fn a_text_subtitle_the_server_would_encode_as_pgs_is_asked_again_as_a_sidecar() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(String::new());
    lb.answer_by(jellyfin_subtitle_answer);
    let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
    let rk = jf_rk();
    let contract = crate::catalog::EncodeContract { no_video_copy: true, ..Default::default() };
    let spec = transcode_spec(&rk, "jf-text-as-pgs", "jf-text-as-pgs", "", crate::catalog::TranscodeOffset::from_seconds(0), 0, 3, contract, nj_platform::devcaps::caps());
    let n = client.transcode(&spec).playable().expect("playable");
    let seen = lb.finish();

    let asks: Vec<_> = seen.iter().filter(|r| r.line.contains("/PlaybackInfo")).map(|r| r.json()).collect();
    assert_eq!(asks.len(), 2, "{seen:?}");
    let embeds = |a: &serde_json::Value| {
        a["DeviceProfile"]["SubtitleProfiles"].as_array().unwrap().iter().filter(|s| s["Method"] == "Embed").count()
    };
    assert!(embeds(&asks[0]) > 0, "the first ask offers the bitmap formats");
    assert_eq!(embeds(&asks[1]), 0, "the second withdraws them");
    assert!(asks.iter().all(|a| a["AlwaysBurnInSubtitleWhenTranscoding"] == false), "never a burn");
    assert_eq!(
        n.subtitle,
        Some(crate::catalog::SubtitleDelivery::External {
            path: format!("/Videos/{JF_GUID}/{JF_GUID}/Subtitles/2/0/Stream.subrip"),
            codec: "srt".into(),
        }),
    );
}

// ---- start and stop ordering (W2) -----------------------------------------------------------

/// The final stop of `session`, as `ScrobbleWork` sends it.
fn stop(lb: &JfLoopback, session: &str, time_ms: i64, presented: bool) {
    let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
    let rk = jf_rk();
    let _ = client.timeline(&crate::catalog::TimelineReport {
        rating_key: &rk,
        state: crate::catalog::TimelineState::Stopped,
        time_ms,
        duration_ms: 7_200_000,
        session,
        play_queue_id: "",
        play_queue_item_id: "",
        audio_stream_id: 2,
        subtitle_stream_id: 0,
        presented,
    });
}

/// A playback stopped before the reporter's first report is still a playback the server has to
/// hear START: a `Stopped` for a session it never saw begin leaves no "now playing" entry and no
/// activity record, only a position. Start, then stop, in that order.
#[test]
fn a_short_playback_reports_its_start_before_its_stop() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(remux_info());
    let contract = crate::catalog::EncodeContract { remux: true, ..Default::default() };
    encode(&lb, "jf-short", "", 0, contract);
    stop(&lb, "jf-short", 3_000, true);
    let seen = lb.finish();

    let reports: Vec<&str> = seen
        .iter()
        .filter(|r| r.line.starts_with("POST /Sessions/Playing"))
        .map(|r| r.line.split_whitespace().nth(1).unwrap_or(""))
        .collect();
    assert_eq!(reports, ["/Sessions/Playing", "/Sessions/Playing/Stopped"], "{seen:?}");
    let stopped = posts(&seen, "/Sessions/Playing/Stopped")[0].json();
    assert_eq!(stopped["PositionTicks"], 30_000_000_i64);
}

/// A playback that never put a picture on the panel (a load that failed, a BACK during loading)
/// is no playback: it reports neither a start nor a stop — whose position would overwrite the
/// resume point — and only its encoder is ended.
#[test]
fn a_playback_that_never_showed_a_picture_reports_nothing_and_ends_its_encoder() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(video_transcode_info());
    let contract = crate::catalog::EncodeContract { no_video_copy: true, ..Default::default() };
    encode(&lb, "jf-unseen", "", 0, contract);
    stop(&lb, "jf-unseen", 0, false);
    let seen = lb.finish();

    assert!(!seen.iter().any(|r| r.line.starts_with("POST /Sessions/Playing")), "{seen:?}");
    let delete = seen.iter().find(|r| r.line.starts_with("DELETE /Videos/ActiveEncodings?")).expect("encoder ended");
    assert_eq!(query_param(&delete.line, "playSessionId"), Some("ps-loopback"));
}

// ---- Live TV ---------------------------------------------------------------------------------

fn channel_request(lb: &JfLoopback, preview: bool) -> PlaybackRequest {
    PlaybackRequest { item: PlayItem { sid: lb.sid, rk: jf_rk(), ..PlayItem::channel_for_test(lb.sid, "ch1") }.into(), preview, ..Default::default() }
}

fn live_closes(seen: &[JfRequest]) -> Vec<&JfRequest> {
    posts(seen, "/LiveStreams/Close")
}

/// **A channel is opened by the PlaybackInfo ask and played from its live stream.** Jellyfin opens
/// a tuner only when asked to (`AutoOpenLiveStream`; a source that does not `RequiresOpening`, any
/// file, ignores it), and the static stream of a live source must name the `LiveStreamId` it is
/// reading, or the server has no open stream to serve it from.
#[test]
fn a_live_channel_is_opened_and_played_from_its_live_stream() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(live_info());
    let n = negotiate_direct(&lb);
    let seen = lb.finish();

    let ask = seen.iter().find(|r| r.line.contains("/PlaybackInfo")).expect("asked").json();
    assert_eq!(ask["AutoOpenLiveStream"], true, "{ask}");
    assert_eq!(n.method, crate::catalog::PlayMethod::DirectPlay, "{}", n.url);
    assert!(n.url.contains("static=true"), "{}", n.url);
    assert!(n.url.contains(&format!("LiveStreamId={LIVE_STREAM_ID}")), "{}", n.url);
    assert_eq!(n.runtime_ns, 0);
}

/// **Every open is closed, once.** The server counts a live stream's consumers and holds the tuner
/// while any remain, so a playback that ends without `POST /LiveStreams/Close` keeps the tuner
/// busy for everyone in the house. The server closes the one that the stop's report names. Viewers
/// of one channel share its stream, so a second close would count for another of them and take the
/// picture away there.
#[test]
fn stopping_a_live_channel_closes_its_live_stream_once() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(live_info());
    negotiate_direct(&lb);
    report(&lb, "jf-remote", crate::catalog::TimelineState::Playing, 1_000);
    stop(&lb, "jf-remote", 5_000, true);
    let seen = lb.finish();

    let stopped = posts(&seen, "/Sessions/Playing/Stopped");
    assert_eq!(stopped.len(), 1, "{seen:?}");
    assert_eq!(stopped[0].json()["LiveStreamId"], LIVE_STREAM_ID);
    assert!(live_closes(&seen).is_empty(), "{seen:?}");
}

/// A channel that the server converts reports the same way, and goes on doing so when the conversion
/// is replaced: no second start, and the position counts on.
#[test]
fn a_converted_channel_reports_through_a_replacement() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = converting_channel();
    let contract = crate::catalog::EncodeContract { no_video_copy: true, ..Default::default() };
    channel(&lb, "jf-live-1", false);
    report(&lb, "jf-live-1", crate::catalog::TimelineState::Playing, 95_443_000);
    encode(&lb, "jf-live-2", "jf-live-1", 0, contract);
    report(&lb, "jf-live-2", crate::catalog::TimelineState::Playing, 95_463_000);
    stop(&lb, "jf-live-2", 95_473_000, true);
    let seen = lb.finish();

    let sent: Vec<_> = seen.iter().filter(|r| r.line.starts_with("POST /Sessions/Playing")).map(|r| {
        let body = r.json();
        assert_eq!((&body["PlayMethod"], &body["CanSeek"], &body["LiveStreamId"]), (&"Transcode".into(), &false.into(), &LIVE_STREAM_ID.into()));
        (r.line.split(' ').nth(1).unwrap(), body["PositionTicks"].as_i64().unwrap() / 10_000_000)
    }).collect();
    assert_eq!(sent, [("/Sessions/Playing", 0), ("/Sessions/Playing/Progress", 20), ("/Sessions/Playing/Stopped", 30)]);
    assert!(live_closes(&seen).is_empty(), "{seen:?}");
}

/// **What was asked for says that a channel plays, not the server's answer.** A source that is not
/// marked endless, or that names no live stream, is a channel's all the same: it can not be sought, its
/// position counts from where it started, and a conversion of it names no media source.
#[test]
fn a_channel_stays_one_whatever_its_source_says() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let info = live_info_answering(false, Some(&format!("/videos/{JF_GUID}/stream.ts?VideoCodec=h264&AudioCodec=aac&PlaySessionId=ps-loopback")))
        .replace(r#""IsInfiniteStream":true"#, r#""IsInfiniteStream":false"#)
        .replace(&format!(r#""LiveStreamId":"{LIVE_STREAM_ID}","#), "");
    assert!(!info.contains("LiveStreamId") && info.contains(r#""IsInfiniteStream":false"#), "{info}");
    let lb = loopback(info);
    channel(&lb, "jf-live-1", false);
    report(&lb, "jf-live-1", crate::catalog::TimelineState::Playing, 95_443_000);
    encode(&lb, "jf-live-2", "jf-live-1", 0, crate::catalog::EncodeContract { no_video_copy: true, ..Default::default() });
    report(&lb, "jf-live-2", crate::catalog::TimelineState::Playing, 95_463_000);
    let seen = lb.finish();

    let asked: Vec<_> = seen.iter().filter(|r| r.line.contains("/PlaybackInfo")).map(|r| r.json()["MediaSourceId"].clone()).collect();
    assert_eq!(asked, [serde_json::Value::Null, serde_json::Value::Null], "a channel names no media source");
    let sent: Vec<_> = seen.iter().filter(|r| r.line.starts_with("POST /Sessions/Playing")).map(|r| {
        let body = r.json();
        (body["CanSeek"].as_bool().unwrap(), body["PositionTicks"].as_i64().unwrap() / 10_000_000)
    }).collect();
    assert_eq!(sent, [(false, 0), (false, 20)]);
}

/// A server that did not take the stop has closed nothing: the client closes the stream itself.
#[test]
fn a_live_channel_whose_stop_is_refused_closes_its_live_stream_itself() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(live_info());
    negotiate_direct(&lb);
    report(&lb, "jf-remote", crate::catalog::TimelineState::Playing, 1_000);
    lb.refuse_stops();
    stop(&lb, "jf-remote", 5_000, true);
    let seen = lb.finish();

    let closes = live_closes(&seen);
    assert_eq!(closes.len(), 1, "{seen:?}");
    assert_eq!(query_param(&closes[0].line, "liveStreamId"), Some(LIVE_STREAM_ID), "{}", closes[0].line);
}

/// A channel stopped before its first picture opened the tuner all the same: it reports nothing
/// (as any such playback), and still closes the stream.
#[test]
fn a_live_channel_that_never_showed_a_picture_still_closes_its_live_stream() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(live_info());
    negotiate_direct(&lb);
    stop(&lb, "jf-remote", 0, false);
    let seen = lb.finish();

    assert!(posts(&seen, "/Sessions/Playing/Stopped").is_empty(), "{seen:?}");
    assert_eq!(live_closes(&seen).len(), 1, "{seen:?}");
}

/// A server that converts the channel, whatever it is asked for.
fn converting_channel() -> JfLoopback {
    loopback(live_info_answering(false, Some(&format!(
        "/videos/{JF_GUID}/stream.ts?VideoCodec=h264&AudioCodec=aac&LiveStreamId={LIVE_STREAM_ID}&TranscodeReasons=VideoCodecNotSupported&PlaySessionId=ps-loopback"
    ))))
}

/// **One playback of a channel has one stream on the server**, however often its conversion is replaced. A
/// change of quality, audio or subtitle names the open stream and opens nothing, as in the web client's
/// `changeStream`. When the server no longer has the stream, because it closed it by itself meanwhile, the
/// channel is opened as at the start, in the same go. Leaving it closes what is open, once, whether the new
/// conversion was taken, given up, or came after the viewer had left.
///
/// Not in the table: the server closing it by itself while somebody else watches. That takes this app's share
/// of a stream that stays open, and no answer says so.
#[test]
fn a_channel_that_goes_on_keeps_its_one_live_stream() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Then { Taken, GivenUp, LeftBefore }
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let contract = crate::catalog::EncodeContract { no_video_copy: true, ..Default::default() };
    let playing = crate::catalog::TimelineState::Playing;
    for (others, before_10_11, gone) in [(0, false, false), (0, false, true), (0, true, false), (0, true, true), (1, false, false), (1, true, false)] {
        for then in [Then::Taken, Then::GivenUp, Then::LeftBefore] {
            let case = format!("{others} others, before 10.11 {before_10_11}, gone {gone}, {then:?}");
            let lb = converting_channel();
            *lb.live.lock().unwrap() = crate::jf::live_stream_fixture::LiveStream::watched_by(others, before_10_11);
            let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
            let left_open = || lb.live.lock().unwrap().left_open();
            channel(&lb, "a", true);
            report(&lb, "a", playing, 1_000);
            if gone { lb.live.lock().unwrap().closed_by_the_server(); }
            match then {
                Then::Taken => {
                    for (next, before) in [("b", "a"), ("c", "b")] {
                        encode(&lb, next, before, 0, contract);
                        assert!(client.transcode_stop(before));
                        assert_eq!(left_open(), 1, "{case}: {next} plays");
                        report(&lb, next, playing, 2_000);
                    }
                    stop(&lb, "c", 5_000, true);
                }
                Then::GivenUp => {
                    encode(&lb, "b", "a", 0, contract);
                    assert!(client.transcode_stop("b"));
                    assert_eq!(left_open(), 1, "{case}: a plays on");
                    stop(&lb, "a", 5_000, true);
                }
                Then::LeftBefore => {
                    stop(&lb, "a", 5_000, true);
                    encode(&lb, "b", "a", 0, contract);
                    assert!(client.transcode_stop("b"));
                }
            }
            assert_eq!(left_open(), 0, "{case}: the channel was left");
            let seen = lb.finish();
            let asks: Vec<_> = seen.iter().filter(|r| r.line.contains("/PlaybackInfo")).map(JfRequest::json).collect();
            let named = |ask: &serde_json::Value| (ask["LiveStreamId"].as_str().map(str::to_owned), ask["MediaSourceId"].as_str().map(str::to_owned));
            let open = (Some(LIVE_STREAM_ID.to_owned()), Some(JF_GUID.to_owned()));
            if then != Then::LeftBefore {
                // its media source goes with the stream: the server hears the choice of tracks only for the one that is named
                assert_eq!((named(&asks[0]), named(&asks[1])), ((None, None), open), "{case}");
            }
            if then == Then::Taken {
                assert_eq!(asks.len(), if gone { 4 } else { 3 }, "{case}: {asks:?}");
            }
        }
    }
}

/// The muted preview has a stream of its own beside the playback it turns into: each closes one, in either order.
#[test]
fn a_preview_and_its_playback_each_close_their_own_live_stream() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    for preview_first in [true, false] {
        let lb = converting_channel();
        let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
        channel(&lb, "preview", true);
        if preview_first { client.release("preview"); }
        channel(&lb, "a", true);
        if !preview_first { client.release("preview"); }
        assert_eq!(lb.live.lock().unwrap().left_open(), 1, "preview first: {preview_first}");
        report(&lb, "a", crate::catalog::TimelineState::Playing, 1_000);
        stop(&lb, "a", 5_000, true);
        assert_eq!(lb.live.lock().unwrap().left_open(), 0, "preview first: {preview_first}");
        lb.finish();
    }
}

/// The server opens the stream before it says how the channel can be played. When that is not at all, for an
/// account that may not convert, nobody plays the stream, and no stop will close it. An ask that goes on with
/// a playing channel leaves that one's stream alone.
#[test]
fn a_channel_that_is_refused_leaves_no_live_stream_open() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(live_info_answering(false, None));
    assert!(matches!(ask_for(&lb, "refused", true, true, false), crate::catalog::Negotiation::Refused(_)));
    assert_eq!(lb.live.lock().unwrap().left_open(), 0);
    lb.answer_playback_info(&live_info());
    channel(&lb, "a", true);
    lb.answer_playback_info(&live_info_answering(false, None));
    let client = crate::catalog::client_for(lb.sid).expect("loopback registered");
    let rk = jf_rk();
    let spec = transcode_spec(&rk, "b", "b", "a", crate::catalog::TranscodeOffset::from_seconds(0), 0, 0, Default::default(), nj_platform::devcaps::caps());
    assert!(matches!(client.transcode(&spec), crate::catalog::Negotiation::Refused(_)));
    client.transcode_stop("b");
    assert_eq!(lb.live.lock().unwrap().left_open(), 1, "a plays on");
    lb.finish();
}

/// **A Live TV preview ends what it opened, and reports nothing.** The channel list's preview window
/// tunes the channel like a playback does, and a preview's stop writes nothing to the account — but
/// the tuner it opened and any conversion it played through are the server's, and they must end
/// with it, or every channel rested on keeps a consumer open.
#[test]
fn stopping_a_live_preview_closes_its_live_stream_and_reports_nothing() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = converting_channel();
    channel(&lb, "jf-live-1", true);
    encode(&lb, "jf-live-2", "jf-live-1", 0, Default::default()); // its sound was refused, say
    ps.cur_sid = lb.sid;
    ps.sess = "jf-live-1".into();
    install_active_encoder("jf-live-2");
    ps.preview = true;
    ps.request = Some(channel_request(&lb, true));
    scrobble_stop(&mut ps, None, None, false);
    assert!(lb.await_line("/LiveStreams/Close"), "the preview's stop closed nothing");
    assert_eq!(lb.live.lock().unwrap().left_open(), 0);
    let seen = lb.finish();

    assert_eq!(live_closes(&seen).len(), 1, "{seen:?}");
    assert_eq!(query_param(&live_closes(&seen)[0].line, "liveStreamId"), Some(LIVE_STREAM_ID));
    assert!(!seen.iter().any(|r| r.line.starts_with("POST /Sessions/Playing")), "{seen:?}");
}

/// A trailer preview opened nothing: its stop sends nothing at all.
#[test]
fn a_trailer_preview_releases_nothing() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(remote_info(r#"{"User-Agent":"ua"}"#, true, None));
    negotiate_direct(&lb);
    let asked = lb.seen().len();
    ps.cur_sid = lb.sid;
    install_active_encoder("jf-remote");
    ps.preview = true;
    ps.request = Some(PlaybackRequest { item: PlayItem::for_test(lb.sid, &jf_rk(), "part").into(), preview: true, ..Default::default() });
    scrobble_stop(&mut ps, None, None, false);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(lb.finish().len(), asked);
    install_active_encoder("");
}

/// A file is not live: no `LiveStreamId` on its URL, nothing to close at its stop.
#[test]
fn a_file_has_no_live_stream_to_name_or_close() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let lb = loopback(remote_info(r#"{"User-Agent":"ua"}"#, true, None));
    let n = negotiate_direct(&lb);
    report(&lb, "jf-remote", crate::catalog::TimelineState::Playing, 1_000);
    stop(&lb, "jf-remote", 5_000, true);
    let seen = lb.finish();

    assert!(!n.url.contains("LiveStreamId"), "{}", n.url);
    assert!(live_closes(&seen).is_empty(), "{seen:?}");
}
