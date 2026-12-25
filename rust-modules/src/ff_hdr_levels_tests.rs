//! What an HEVC keyframe is fed with ([`hdr_levels`]), film by film. The messages are x265's own
//! NAL units, so an added one has to equal what an encoder that repeats them writes.

use super::hdr_levels::HdrLevels;
use super::test_support::{avcc, rpu_fixture_nal};
use super::*;

/// Mastered on a display of 1000 nits; MaxCLL 1000, MaxFALL 400.
const MASTERING: &str = "4e01891833c286c41d4c0bb884d03e803d13404200989680000003000180";
const LIGHT: &str = "4e01900403e8019080";
/// Parameter sets, as the container's record has them.
const PARAM: &[u8] = &[0, 0, 0, 1, 0x40, 1, 0xaa, 0, 0, 0, 1, 0x42, 1, 0xbb];
/// A buffering period, a picture timing, an IDR in two slices, a later picture's slice, a message that
/// says HLG, and an HDR10+ message.
const BUFFERING: &str = "4e01000180";
const TIMING: &str = "4e01010180";
const IDR: &str = "2801af11";
const IDR_SECOND_SLICE: &str = "28012f22";
const SLICE: &str = "0201d033";
const HLG: &str = "4e0193011280";
const HDR10_PLUS: &str = "4e010407b5003c0001040180";

fn hex(nal: &str) -> Vec<u8> {
    (0..nal.len()).step_by(2).map(|i| u8::from_str_radix(&nal[i..i + 2], 16).unwrap()).collect()
}

fn unit(nals: &[&str]) -> Vec<u8> {
    let nals: Vec<Vec<u8>> = nals.iter().map(|n| hex(n)).collect();
    avcc(&nals.iter().map(Vec::as_slice).collect::<Vec<_>>())
}

/// The parameter sets, then `nals`, as they go to the television.
fn fed(nals: &[&str]) -> Vec<u8> {
    nals.iter().fold(PARAM.to_vec(), |mut out, nal| {
        out.extend([0, 0, 0, 1]);
        out.extend(hex(nal));
        out
    })
}

fn feed(levels: &mut HdrLevels, au: &[u8], p7: bool) -> Vec<u8> {
    let mut out = Vec::new();
    unsafe { packet_to_annexb(au.as_ptr(), au.len(), NalFraming::Length(4), true, &mut DvP7Conversion::new(p7), Some(levels), false, PARAM, &mut out) };
    out
}

/// What the keyframe `later` is fed with, in a film whose first access unit was `first`.
fn after(first: &[&str], later: &[&str]) -> Vec<u8> {
    let mut levels = HdrLevels::default();
    levels.note(&unit(first), NalFraming::Length(4));
    feed(&mut levels, &unit(later), false)
}

const HEAD: &[&str] = &[LIGHT, MASTERING, IDR];

/// After every message of the keyframe's own, which may have to come first (H.265 D.3.1), and before
/// the first slice, once.
#[test]
fn a_keyframe_without_the_levels_is_given_them_before_its_first_slice() {
    assert_eq!(
        after(HEAD, &[BUFFERING, TIMING, IDR, IDR_SECOND_SLICE]),
        fed(&[BUFFERING, TIMING, MASTERING, LIGHT, IDR, IDR_SECOND_SLICE])
    );
}

#[test]
fn only_what_a_keyframe_lacks_is_added() {
    for own in [&[MASTERING, LIGHT, IDR][..], &[LIGHT, MASTERING, IDR]] {
        assert_eq!(after(HEAD, own), fed(own), "it states both");
    }
    assert_eq!(after(HEAD, &[LIGHT, IDR]), fed(&[LIGHT, MASTERING, IDR]));
    assert_eq!(after(&[LIGHT, IDR], &[IDR]), fed(&[LIGHT, IDR]), "the film never states the display");
}

/// Messages within one coded video sequence must not differ (D.3.28), so once the film states another
/// level, the keyframes after it repeat that one.
#[test]
fn a_later_statement_replaces_the_first() {
    let brighter = LIGHT.replace("03e8", "0fa0");
    let mut levels = HdrLevels::default();
    feed(&mut levels, &unit(HEAD), false);
    assert_eq!(feed(&mut levels, &unit(&[&brighter, IDR]), false), fed(&[&brighter, MASTERING, IDR]));
    assert_eq!(feed(&mut levels, &unit(&[IDR]), false), fed(&[MASTERING, &brighter, IDR]));
}

/// The film from the start, frame by frame: the pictures between the keyframes stay as they are.
#[test]
fn a_picture_that_is_no_keyframe_is_fed_unchanged() {
    let mut levels = HdrLevels::default();
    assert_eq!(feed(&mut levels, &unit(HEAD), false), fed(HEAD));
    assert_eq!(feed(&mut levels, &unit(&[SLICE]), false), fed(&[SLICE])[PARAM.len()..]);
}

/// SDR, HLG as broadcasts carry it, HDR10 and Dolby Vision Profile 5 that state no brightness.
#[test]
fn a_film_that_never_states_the_levels_is_fed_unchanged() {
    for film in [&[IDR][..], &[HLG, IDR], &[BUFFERING, TIMING, IDR], &[IDR, "7c010011"]] {
        assert_eq!(after(film, film), fed(film));
    }
}

/// HDR10+ is taken out, and nothing of it comes back with the message it shared a NAL unit with.
#[test]
fn an_hdr10_plus_film_gets_the_static_levels_only() {
    let shared = format!("{}{}", &HDR10_PLUS[..HDR10_PLUS.len() - 2], &LIGHT[4..]);
    assert_eq!(after(&[&shared, MASTERING, IDR], &[HDR10_PLUS, IDR]), fed(&[MASTERING, LIGHT, IDR]));
}

/// Profile 8: the RPU stays behind the slice it belongs to. Profile 7: the enhancement layer goes and
/// the RPU is rewritten, as without the levels.
#[test]
fn a_dolby_vision_film_keeps_its_rpu_behind_the_slice() {
    assert_eq!(after(HEAD, &[IDR, "7c010011"]), fed(&[MASTERING, LIGHT, IDR, "7c010011"]));

    let rpu = rpu_fixture_nal(include_bytes!("../../tests/fixtures/dovi-p7-mel-rpu.bin"));
    let converted = rpu_fixture_nal(include_bytes!("../../tests/fixtures/dovi-p7-mel-to-81-rpu.bin"));
    let mut levels = HdrLevels::default();
    levels.note(&unit(HEAD), NalFraming::Length(4));
    let au = avcc(&[&hex(IDR), &hex("7e012801af"), &rpu]);
    let mut want = fed(&[MASTERING, LIGHT, IDR]);
    want.extend([0, 0, 0, 1]);
    want.extend(converted);
    assert_eq!(feed(&mut levels, &au, true), want);
}

/// Annex-B in the file (MPEG-TS) reads the same, and a CRA is a keyframe like an IDR.
#[test]
fn the_framing_and_the_kind_of_keyframe_make_no_difference() {
    let cra = "2a01af11";
    let mut levels = HdrLevels::default();
    levels.note(&fed(HEAD), NalFraming::AnnexB);
    let au = fed(&[cra]);
    let mut out = Vec::new();
    let key = unsafe { packet_to_annexb(au.as_ptr(), au.len(), NalFraming::AnnexB, true, &mut DvP7Conversion::default(), Some(&mut levels), true, &[], &mut out) };
    assert_eq!((key, out), (Keyframe::HevcIrapNotIdr(21), fed(&[MASTERING, LIGHT, cra])));
}

/// Whatever the first access unit holds, what a keyframe is given is a whole message of the right
/// size or nothing, and never more than 64 bytes.
#[test]
fn a_damaged_first_unit_adds_whole_messages_or_none() {
    let whole = unit(HEAD);
    let damaged = (0..whole.len()).flat_map(|n| {
        let mut flipped = whole.clone();
        flipped[n] ^= 0xff;
        [whole[..n].to_vec(), flipped]
    });
    let zeros = format!("4e018918{}0180", "000003".repeat(12));
    let mut seen = 0;
    for first in damaged.chain([unit(&[&zeros, "4e0190040000030000030080", IDR]), unit(&["4e01900203e880", "4e018904000000ff80", IDR])]) {
        let mut levels = HdrLevels::default();
        levels.note(&first, NalFraming::Length(4));
        let out = feed(&mut levels, &unit(&[IDR]), false);
        assert!(out.len() <= fed(&[IDR]).len() + 64, "{} bytes", out.len());
        let nals: Vec<_> = nal_units(&out, NalFraming::AnnexB).collect();
        assert_eq!(nals.last(), Some(&&hex(IDR)[..]));
        for nal in &nals[2..nals.len() - 1] {
            let rbsp = sei_rbsp(nal);
            let size = match rbsp[2] {
                137 => 24,
                144 => 4,
                other => panic!("message {other}"),
            };
            assert_eq!((rbsp[..2].to_vec(), usize::from(rbsp[3]), rbsp.len(), rbsp.last()), (vec![0x4e, 1], size, size + 5, Some(&0x80)));
            assert!(!nal.windows(3).any(|w| w[..2] == [0, 0] && w[2] < 3), "a start code inside {nal:02x?}");
            seen += 1;
        }
    }
    assert!(seen > 0);
}
