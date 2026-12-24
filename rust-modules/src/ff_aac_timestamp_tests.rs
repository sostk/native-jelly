//! MPEG-TS/AAC timestamp handling: ADTS frame-clock backfill when the container timestamp is
//! missing or unreliable.

use super::*;
#[allow(unused_imports)]
use super::test_support::*;

#[test]
fn a_leading_missing_aac_timestamp_is_backfilled_from_frame_duration() {
    let mut stamps = [
        AudioStamp {
            au: 3,
            raw_ns: None,
            duration_ns: Some(21_333_333),
        },
        AudioStamp {
            au: 4,
            raw_ns: Some(900_000_000),
            duration_ns: Some(21_333_333),
        },
        AudioStamp {
            au: 5,
            raw_ns: None,
            duration_ns: Some(21_333_333),
        },
    ];
    assert_eq!(resolve_audio_stamps(&mut stamps), Ok(2));
    assert_eq!(stamps[0].raw_ns, Some(878_666_667));
    assert_eq!(stamps[2].raw_ns, Some(921_333_333));
}

#[test]
fn a_timestamp_free_aac_segment_uses_only_its_frame_clock() {
    let mut stamps = [
        AudioStamp {
            au: 0,
            raw_ns: None,
            duration_ns: Some(20_000_000),
        },
        AudioStamp {
            au: 1,
            raw_ns: None,
            duration_ns: Some(20_000_000),
        },
        AudioStamp {
            au: 2,
            raw_ns: None,
            duration_ns: Some(20_000_000),
        },
    ];
    assert_eq!(resolve_audio_stamps(&mut stamps), Ok(3));
    assert_eq!(
        stamps.iter().map(|stamp| stamp.raw_ns).collect::<Vec<_>>(),
        [Some(0), Some(20_000_000), Some(40_000_000)]
    );
}

#[test]
fn an_unanchored_aac_timestamp_hole_fails_closed() {
    let mut stamps = [
        AudioStamp {
            au: 0,
            raw_ns: Some(0),
            duration_ns: None,
        },
        AudioStamp {
            au: 1,
            raw_ns: None,
            duration_ns: None,
        },
    ];
    assert_eq!(
        resolve_audio_stamps(&mut stamps),
        Err("audio timestamp hole has no duration anchor")
    );
}

#[test]
fn adts_detection_accepts_a_real_header_but_not_arbitrary_ff_bytes() {
    let mut frame = adts_header(3, 2, 11).to_vec();
    frame.extend_from_slice(&[0; 11]);
    assert!(packet_has_adts(&frame));
    assert!(!packet_has_adts(&[0xff, 0x00, 0, 0, 0, 0, 0]));
    assert_eq!(adts_duration_ns(&frame), Some(21_333_333));
    assert_eq!(adts_duration_ns(&[0xff, 0x00, 0, 0, 0, 0, 0]), None);
}

/// The ADTS (freq_idx, channel configuration) `adts_params` derives from an AudioSpecificConfig
/// (AAC-LC, 48 kHz) stating `asc_chan`, on a track `width` channels wide.
fn adts_for(asc_chan: u8, width: i32) -> Option<(u8, u8)> {
    // aot(5)=2 freqIdx(4)=3 chanCfg(4) ...: 00010 011|0 cccc 000
    let mut asc = [0x11u8, 0x80 | (asc_chan << 3)];
    let mut acp: AVCodecParameters = unsafe { std::mem::zeroed() };
    acp.extradata = asc.as_mut_ptr();
    acp.extradata_size = 2;
    acp.sample_rate = 48_000;
    acp.ch_layout.nb_channels = width;
    unsafe { adts_params(&acp) }
}

/// A 7.1 AAC track is framed with all eight channels (ADTS configuration 7, SCE + three CPEs +
/// LFE), whatever its own configuration says: FFmpeg's encoder writes 12 (7.1 with rear
/// surrounds) and a PCE-described 7.1 states 0. Both used to fall back to stereo, so the decoder
/// took two of eight channels. Upstream PlxNative #1600.
#[test]
fn a_7_1_aac_track_is_framed_with_eight_channels() {
    assert_eq!(adts_for(7, 8), Some((3, 7)), "a 7.1 that states 7 itself");
    assert_eq!(adts_for(12, 8), Some((3, 7)), "FFmpeg's 7.1 AAC-LC states 12");
    assert_eq!(adts_for(0, 8), Some((3, 7)), "a PCE-described 7.1");
    assert_eq!(adts_for(2, 2), Some((3, 2)));
    assert_eq!(adts_for(6, 6), Some((3, 6)));
    assert_eq!(adts_for(0, 6), Some((3, 6)), "a PCE-described 5.1 keeps its width");
    assert_eq!(adts_for(0, 0), Some((3, 2)), "nothing known stays stereo");
    assert_eq!(adts_for(0, 12), Some((3, 2)), "wider than 7.1 has no ADTS configuration");
}

/// One ADTS frame header (AAC-LC, 48 kHz, stereo, one raw block) plus a payload byte.
fn adts48k() -> Vec<u8> {
    let mut f = adts_header(3, 2, 1).to_vec();
    f.push(0);
    f
}

/// **MPEG-TS stamps only the first ADTS frame of each PES** (a live channel: 505 of 577 audio AUs
/// in 12 s came out with no timestamp). The rest follow it at 1024 samples per frame.
#[test]
fn ts_aac_frames_the_pes_did_not_stamp_follow_the_frame_clock() {
    let mut clock = AdtsClock::default();
    let f = adts48k();
    assert_eq!(clock.stamp(Some(1_400_000_000), &f), Some(1_400_000_000));
    assert_eq!(clock.stamp(None, &f), Some(1_421_333_333));
    assert_eq!(clock.stamp(None, &f), Some(1_442_666_666));
    assert_eq!(clock.stamp(Some(1_464_000_000), &f), Some(1_464_000_000), "the next PES re-anchors");
    assert_eq!(clock.stamp(None, &f), Some(1_485_333_333));
}

/// A frame before any timestamp (a live stream joined mid-PES, or the first frames after a seek)
/// cannot be placed: dropped, never stamped 0. A non-ADTS frame never borrows the clock.
#[test]
fn an_unanchored_or_non_adts_frame_is_never_stamped_zero() {
    let mut clock = AdtsClock::default();
    let f = adts48k();
    assert_eq!(clock.stamp(None, &f), None, "nothing to count from");
    assert_eq!(clock.stamp(Some(2_000_000_000), &f), Some(2_000_000_000));
    assert_eq!(clock.stamp(None, &[0x0b, 0x77, 0, 0, 0, 0, 0]), None, "not ADTS");
    clock.stamp(Some(3_000_000_000), &f);
    clock.reset();
    assert_eq!(clock.stamp(None, &f), None, "a seek drops the old anchor");
}
