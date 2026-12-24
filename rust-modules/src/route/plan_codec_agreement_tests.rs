//! The three places that each say "this television can play codec X" must agree, because only the
//! first is the server's answer and the other two are what runs when it is not:
//!
//! 1. the DeviceProfile sent to Jellyfin (`catalog::capabilities::Capabilities::video_codecs`, the
//!    list its `DirectPlayProfiles` `VideoCodec` is built from),
//! 2. the local direct-play gate (`video_direct_plays`, which decides whether a direct play is asked
//!    for at all and whether "Original" is offered),
//! 3. the Load refusal (`engine::load_video_refused`, the guard against a server that ignored the
//!    profile).
//!
//! Checked over every combination of the table-gated capabilities, at a size that clears every bound.
use super::*;
use crate::player::engine::{load_audio_codec, load_video_refused, LoadVideo};

const CODECS: [&str; 4] = ["h264", "hevc", "vp9", "av1"];

fn caps(hevc: bool, vp9: bool, av1: bool) -> nj_platform::devcaps::Caps {
    nj_platform::devcaps::Caps { hevc, vp9, av1, ..nj_platform::devcaps::Caps::assumed() }
}

#[test]
fn the_profile_and_the_local_gate_name_the_same_codecs_for_every_capability_set() {
    let dp = crate::metadata::DvPresentation::NotDv;
    for bits in 0..8u8 {
        let c = caps(bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
        let listed = crate::catalog::capabilities::Capabilities::of(&c, nj_platform::devcaps::dv::DvCapability::Unknown).video_codecs();
        for codec in CODECS {
            assert_eq!(
                listed.contains(&codec),
                video_direct_plays(codec, 1280, 720, dp, &c),
                "{codec} under hevc={} vp9={} av1={}: profile list {listed:?} vs the local gate",
                c.hevc, c.vp9, c.av1,
            );
        }
    }
}

#[test]
fn a_refused_load_is_never_a_codec_the_profile_asked_for() {
    for bits in 0..8u8 {
        let c = caps(bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
        let listed = crate::catalog::capabilities::Capabilities::of(&c, nj_platform::devcaps::dv::DvCapability::Unknown).video_codecs();
        for codec in CODECS {
            let lv = LoadVideo::of_stream(codec).expect("a fed codec");
            if load_video_refused(lv, &c) {
                assert!(
                    !listed.contains(&codec),
                    "{codec} is refused at Load but listed in the profile (hevc={} vp9={} av1={})",
                    c.hevc, c.vp9, c.av1,
                );
            }
        }
    }
}

#[test]
fn forced_mode_feeds_exactly_what_the_load_does_not_refuse() {
    let dp = crate::metadata::DvPresentation::NotDv;
    for bits in 0..8u8 {
        let c = caps(bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
        for codec in CODECS {
            let lv = LoadVideo::of_stream(codec).unwrap();
            if video_feed_supported(codec, dp, &c) {
                assert!(!load_video_refused(lv, &c), "{codec}: forced mode feeds it but the Load refuses it");
            }
        }
    }
}

/// **One capability source for what a conversion may send** (`Capabilities::conversion_audio_codecs`):
/// the progressive and the HLS `TranscodingProfiles` name the same list, which is the E-AC-3, AC-3,
/// AAC, DTS, TrueHD and FLAC this television plays under the attempt's caps (`audio_codecs`), the
/// first three leading in that order; every codec listed has a Load declaration; and a row
/// Settings → Audio output sends to the server (#86) takes its codec off the list.
#[test]
fn both_conversion_profiles_list_what_the_tv_plays_eac3_ac3_aac_first() {
    use nj_platform::devcaps::{AudioRoute, AudioRow, Caps};
    let table = |audio: &str, converter: bool| Caps { audio: audio.into(), audio_converter: converter, ..Caps::assumed() };
    let to_server = |rows: &[AudioRow]| {
        let mut routes = AudioRow::ALL.map(AudioRow::default_route);
        for row in rows {
            routes[row.index()] = AudioRoute::ServerTranscode;
        }
        routes
    };
    let ask = |hls| crate::jf::playback::ProfileAsk {
        direct: true, forced: false, ceiling: None, burn: false, hls, embed_bitmap: true, live: false,
    };
    let sets = [
        ("assumed", Caps::assumed()),
        ("aac only", table("aac", false)),
        ("ac3 before aac in the table", table("ac3,aac", false)),
        ("dts", table("aac,ac3,eac3,dts", false)),
        ("converter", table("aac,ac3,eac3", true)),
        ("converter, TrueHD to the server", table("aac,ac3,eac3", true).without_server_formats(&to_server(&[AudioRow::Truehd]))),
        ("dts to the server", table("aac,ac3,eac3,dts", false).without_server_formats(&to_server(&[AudioRow::Dts, AudioRow::Dtshd]))),
    ];
    let mut lists = std::collections::HashMap::new();
    for (name, c) in &sets {
        let caps = crate::catalog::capabilities::Capabilities::of(c, nj_platform::devcaps::dv::DvCapability::Unknown);
        let audio = |hls| crate::jf::playback::device_profile(&caps, &ask(hls))["TranscodingProfiles"][0]["AudioCodec"]
            .as_str().expect("an AudioCodec list").to_owned();
        let progressive = audio(None);
        assert_eq!(audio(Some(2)), progressive, "{name}: the HLS and progressive lists differ");
        let listed: Vec<&str> = progressive.split(',').collect();
        let mut sorted = listed.clone();
        sorted.sort_unstable();
        let mut playable = caps.audio_codecs();
        playable.retain(|c| ["eac3", "ac3", "aac", "dts", "truehd", "flac"].contains(c));
        sorted.dedup();
        assert_eq!(sorted.len(), listed.len(), "{name}: {listed:?} names a codec twice");
        playable.sort_unstable();
        assert_eq!(sorted, playable, "{name}: the list is not what the television plays of these");
        let lead: Vec<&str> = ["eac3", "ac3", "aac"].into_iter().filter(|c| listed.contains(c)).collect();
        assert_eq!(&listed[..lead.len()], lead.as_slice(), "{name}: E-AC-3, AC-3 and AAC lead");
        for codec in &listed {
            assert!(load_audio_codec(codec, c).is_some(), "{name}: {codec} is listed and has no Load declaration");
        }
        lists.insert(*name, listed.iter().map(|c| c.to_string()).collect::<Vec<_>>());
    }
    assert!(lists["converter"].iter().any(|c| c == "truehd"), "the converter takes TrueHD: {:?}", lists["converter"]);
    assert!(!lists["converter, TrueHD to the server"].iter().any(|c| c == "truehd"));
    assert!(lists["dts"].iter().any(|c| c == "dts"));
    assert!(!lists["dts to the server"].iter().any(|c| c == "dts"));
}

/// **A conversion's lists fit the stream endpoint's query parameters.** Jellyfin copies the
/// `TranscodingProfiles` lists into the `TranscodingUrl`, and `GET /Videos/{itemId}/stream.{container}`
/// refuses (HTTP 400) a `container`, `videoCodec` or `audioCodec` outside the pattern
/// `^[a-zA-Z0-9\-\._,|]{0,40}$` (`docs/jf-api/jellyfin-openapi-12.0.json`). Checked over every set of
/// audio rows, the converter and every table-gated video codec; a refusal or a row sent to the
/// server only shortens a list.
#[test]
fn every_conversion_profile_list_fits_the_stream_endpoints_query_pattern() {
    use nj_platform::devcaps::{Caps, DP_AUDIO_CODECS};
    let rows: Vec<&str> = DP_AUDIO_CODECS.split(',').collect();
    for audio_bits in 0..1u32 << rows.len() {
        let audio = rows.iter().enumerate().filter(|(i, _)| audio_bits & (1 << i) != 0).map(|(_, c)| *c)
            .collect::<Vec<_>>().join(",");
        for bits in 0..16u8 {
            let c = Caps {
                audio: audio.clone(),
                hevc: bits & 1 != 0,
                vp9: bits & 2 != 0,
                av1: bits & 4 != 0,
                audio_converter: bits & 8 != 0,
                ..Caps::assumed()
            };
            let caps = crate::catalog::capabilities::Capabilities::of(&c, nj_platform::devcaps::dv::DvCapability::Unknown);
            for (hls, live) in [(None, false), (None, true), (Some(2), false)] {
                let profile = crate::jf::playback::device_profile(&caps, &crate::jf::playback::ProfileAsk {
                    direct: true, forced: false, ceiling: None, burn: false, hls, embed_bitmap: true, live,
                });
                for name in ["Container", "VideoCodec", "AudioCodec"] {
                    let list = profile["TranscodingProfiles"][0][name].as_str().expect("a list");
                    assert!(
                        list.len() <= 40 && list.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._,|".contains(&b)),
                        "{name} is {} characters under audio={audio:?} bits={bits:#06b} hls={hls:?} live={live}: {list}",
                        list.len(),
                    );
                }
            }
        }
    }
}
