//! The rule itself, the picture's size, and what a keyframe with its RPU is fed as. The RPUs are the
//! repository's dovi_tool fixtures; the sequence parameter sets are x265's.

use super::super::test_support::{avcc, rpu_fixture_nal};
use super::super::{packet_to_annexb, rewrite_dv_rpu_p7_to_p81, DvP7Conversion, NalFraming};
use super::*;
use dolby_vision::rpu::{extension_metadata::blocks::ExtMetadataBlockLevel5, generate::GenerateConfig};

/// Main 10. 1604 is no multiple of the smallest coding block, so x265 codes 1608 rows and cuts 4.
const SPS_3840X1604: &str = "420101022000000300900000030000030096a001e0200651f3b6595952930bc05a020000030002000003003010";
const SPS_3840X2160: &str = "420101022000000300900000030000030096a001e020021c4d965654a4c2f0168080000003008000000c04";
const SPS_3200X2160: &str = "420101022000000300900000030000030096a0019020021c4d965654a4c2f0168080000003008000000c04";
const SPS_1920X804: &str = "420101022000000300900000030000030078a003c080331f3b6595952930bc05a02000000300200000030301";
/// The same size with three temporal layers, in 4:2:2, and in 4:4:4.
const SPS_LAYERS: &str = "4201040220000003009000000300000300780000a003c080331f3b659594aca5654a4c2f016808000003000800000300c040";
const SPS_422: &str = "4201010408000003009d08000003000078b003c080331f1ad965654a4c2f016808000003000800000300c040";
const SPS_444: &str = "4201010408000003009c08000003000078900078100663e35b2caca94985e02d010000030001000003001808";
const IDR: &[u8] = &[0x28, 0x01, 0xaf, 0x11];
const SLICE: &[u8] = &[0x02, 0x01, 0xd0, 0x33];

fn hex(nal: &str) -> Vec<u8> {
    (0..nal.len()).step_by(2).map(|i| u8::from_str_radix(&nal[i..i + 2], 16).unwrap()).collect()
}

/// A Profile 7 RPU of a cinemascope film on disc: level 5 states 276 rows at the top and 277 below.
fn p7() -> Vec<u8> {
    rpu_fixture_nal(include_bytes!("../../tests/fixtures/dovi-p7-fel-rpu.bin"))
}

/// Profile 8.1 with CM v4.0 metadata, written by another program than the one under test: 280 rows of
/// bars above and below.
fn cm_v4() -> Vec<u8> {
    rpu_fixture_nal(include_bytes!("../../tests/fixtures/dovi-p81-cmv40-rpu.bin"))
}

/// Parsing checks the CRC.
fn parse(nal: &[u8]) -> DoviRpu {
    DoviRpu::parse_unspec62_nalu(nal).expect("an RPU with a right CRC")
}

/// [`p7`] as a Profile 8.1 encode carries it, with these offsets.
fn p81(offsets: (u16, u16, u16, u16)) -> Vec<u8> {
    let mut rpu = parse(&rewrite_dv_rpu_p7_to_p81(&p7(), &mut ActiveArea::default()).unwrap());
    rpu.set_active_area_offsets(offsets.0, offsets.1, offsets.2, offsets.3).unwrap();
    rpu.write_hevc_unspec62_nalu().unwrap()
}

fn offsets(nal: &[u8]) -> Option<(u16, u16, u16, u16)> {
    match parse(nal).vdr_dm_data?.get_block(5)? {
        ExtMetadataBlock::Level5(area) => Some(area.get_offsets()),
        _ => None,
    }
}

/// The RPU that follows a keyframe of the picture `sps` describes, as it is fed.
fn fed_with(sps: &str, rpu: &[u8], conversion: &mut DvP7Conversion) -> Vec<u8> {
    let mut param = vec![0, 0, 0, 1];
    param.extend(hex(sps));
    let mut fed = param.clone();
    fed.extend([&[0, 0, 0, 1], IDR, &[0, 0, 0, 1]].concat());
    let au = avcc(&[IDR, rpu]);
    let mut out = Vec::new();
    unsafe { packet_to_annexb(au.as_ptr(), au.len(), NalFraming::Length(4), true, conversion, true, &param, &mut out) };
    assert_eq!(out[..fed.len()], fed, "the parameter sets and the picture are untouched");
    out.split_off(fed.len())
}

fn fed(sps: &str, rpu: &[u8]) -> Vec<u8> {
    fed_with(sps, rpu, &mut DvP7Conversion::default())
}

#[test]
fn only_offsets_that_are_the_cropped_bars_are_cleared() {
    let none = (0, 0, 0, 0);
    for (what, size, stated, right) in [
        ("cropped height", (3840, 1604), (0, 0, 276, 277), none),
        ("all of it on one side", (3840, 1604), (0, 0, 0, 556), none),
        ("cropped width", (2880, 2160), (480, 480, 0, 0), none),
        ("both axes", (2880, 1604), (480, 480, 276, 277), none),
        ("one axis cropped, real bars on the other", (3840, 1604), (480, 480, 276, 277), (480, 480, 0, 0)),
        ("1080p", (1920, 804), (0, 0, 138, 138), none),
        ("a UHD master's offsets in 1080p", (1920, 804), (0, 0, 276, 277), (0, 0, 276, 277)),
        ("uncropped with real bars", (3840, 2160), (0, 0, 276, 277), (0, 0, 276, 277)),
        ("uncropped 1080p with real bars", (1920, 1080), (0, 0, 138, 138), (0, 0, 138, 138)),
        ("cropped, with bars left inside the picture", (3840, 1800), (0, 0, 98, 98), (0, 0, 98, 98)),
        ("8 rows off", (3840, 1604), (0, 0, 274, 274), none),
        ("9 rows off", (3840, 1604), (0, 0, 274, 273), (0, 0, 274, 273)),
        ("nothing stated", (3840, 1604), none, none),
        ("nothing stated, 8 rows short", (3840, 2152), none, none),
        ("the largest offsets", (3840, 1604), (8191, 8191, 8191, 8191), (8191, 8191, 8191, 8191)),
    ] {
        assert_eq!(offsets_in(size, stated), right, "{what}");
    }
}

#[test]
fn the_size_is_the_picture_that_the_cropping_window_leaves() {
    for (sps, size) in [(SPS_3840X1604, (3840, 1604)), (SPS_3840X2160, (3840, 2160)), (SPS_3200X2160, (3200, 2160)), (SPS_1920X804, (1920, 804)), (SPS_LAYERS, (1920, 804)), (SPS_422, (1920, 804)), (SPS_444, (1920, 804))] {
        let rbsp = sei_rbsp(&hex(sps)[2..]);
        assert_eq!(sps_picture_size(&rbsp), Some(size));
        for n in 0..rbsp.len() {
            sps_picture_size(&rbsp[..n]);
            let mut damaged = rbsp.clone();
            damaged[n] ^= 0xff;
            sps_picture_size(&damaged);
        }
    }
}

/// The bits of the four numbers are cleared and the CRC follows them. Nothing else changes.
#[test]
fn a_cropped_film_is_fed_without_the_bars_in_its_metadata() {
    let out = fed(SPS_3840X1604, &cm_v4());
    assert_eq!((offsets(&cm_v4()), offsets(&out)), (Some((0, 0, 280, 280)), Some((0, 0, 0, 0))));
    let (before, after) = (sei_rbsp(&cm_v4()), sei_rbsp(&out));
    assert_eq!(before.len(), after.len());
    let bit = |bytes: &[u8], at: usize| bytes[at / 8] >> (7 - at % 8) & 1;
    let content = (before.len() - 5) * 8;
    let changed: Vec<usize> = (0..content).filter(|at| bit(&before, *at) != bit(&after, *at)).collect();
    // 280 has three bits set. Its two fields of 13 bits stand side by side.
    let first = changed[0];
    assert_eq!(changed.iter().map(|at| at - first).collect::<Vec<_>>(), [0, 4, 5, 13, 17, 18]);
    assert!(changed.iter().all(|at| bit(&after, *at) == 0));

    assert_eq!(offsets(&fed(SPS_3840X1604, &p81((0, 0, 276, 277)))), Some((0, 0, 0, 0)), "CM v2.9");
    assert_eq!(offsets(&fed(SPS_3200X2160, &p81((320, 320, 0, 0)))), Some((0, 0, 0, 0)), "cropped width");
    let header_of_a_sub_layer = [&[0x7c, 0x02], &cm_v4()[2..]].concat();
    assert_eq!(fed(SPS_3840X1604, &header_of_a_sub_layer)[..2], [0x7c, 0x02]);
}

#[test]
fn profile_5_is_corrected_too() {
    let config = GenerateConfig { level5: ExtMetadataBlockLevel5::from_offsets(0, 0, 276, 276), ..Default::default() };
    let stated = DoviRpu::profile5_config(&config).unwrap().write_hevc_unspec62_nalu().unwrap();
    let out = fed(SPS_3840X1604, &stated);
    assert_eq!((parse(&stated).dovi_profile, offsets(&stated)), (5, Some((0, 0, 276, 276))));
    assert_eq!((parse(&out).dovi_profile, offsets(&out)), (5, Some((0, 0, 0, 0))));
}

/// The parser panics on a level 8 block of a length it does not know. The film goes on as it did
/// without the parser, and the rest of it is not tried.
#[test]
fn a_block_the_parser_does_not_know_does_not_end_the_film() {
    let mut rbsp = sei_rbsp(&cm_v4()[2..]);
    rbsp[1225 / 8] ^= 0x80 >> (1225 % 8);
    let end = rbsp.len() - 1;
    assert!(!crc_is_right(&rbsp));
    let right = crc(&rbsp[1..end - 4]).to_be_bytes();
    rbsp[end - 4..end].copy_from_slice(&right);
    assert!(crc_is_right(&rbsp));
    let unknown = [vec![0x7c, 0x01], rbsp].concat();
    assert!(std::panic::catch_unwind(|| DoviRpu::parse_rpu(&unknown[2..]).is_ok()).is_err(), "what the test is about");
    let mut conversion = DvP7Conversion::default();
    assert_eq!(fed_with(SPS_3840X1604, &unknown, &mut conversion), unknown);
    assert_eq!(fed_with(SPS_3840X1604, &cm_v4(), &mut conversion), cm_v4());
}

/// Profile 7 on its way to 8.1: `dovi_tool`'s conversion, with the offsets cleared where the bars are gone.
#[test]
fn a_converted_profile_7_is_corrected_in_the_same_pass() {
    let cropped = fed_with(SPS_3840X1604, &p7(), &mut DvP7Conversion::new(true));
    assert_eq!((parse(&cropped).dovi_profile, offsets(&cropped)), (8, Some((0, 0, 0, 0))));
    let disc = fed_with(SPS_3840X2160, &p7(), &mut DvP7Conversion::new(true));
    assert_eq!((parse(&disc).dovi_profile, offsets(&disc)), (8, Some((0, 0, 276, 277))), "real bars");
    let already = fed_with(SPS_3840X1604, &p81((0, 0, 276, 277)), &mut DvP7Conversion::new(true));
    assert_eq!(already, p81((0, 0, 0, 0)), "a Profile 8 RPU in such a stream");
}

/// Everything the rule has no say in keeps its bytes.
#[test]
fn an_rpu_that_is_right_or_unreadable_is_fed_as_it_was() {
    let mut damaged = cm_v4();
    let middle = damaged.len() / 2;
    damaged[middle] ^= 0x10;
    let no_level_5 = rpu_fixture_nal(include_bytes!("../../tests/fixtures/dovi-p7-mel-to-81-rpu.bin"));
    assert_eq!(offsets(&no_level_5), None);
    for (what, sps, rpu) in [
        ("real bars in an uncropped picture", SPS_3840X2160, cm_v4()),
        ("another picture's bars", SPS_1920X804, cm_v4()),
        ("offsets that do not add up", SPS_3840X1604, p81((0, 0, 100, 100))),
        ("a cropped film with right offsets", SPS_3840X1604, p81((0, 0, 0, 0))),
        ("no level 5", SPS_3840X1604, no_level_5),
        ("a wrong CRC", SPS_3840X1604, damaged),
        ("no RPU at all", SPS_3840X1604, vec![0x7c, 0x01, 0x19, 0x08]),
    ] {
        assert_eq!(fed(sps, &rpu), rpu, "{what}");
    }
}

/// The size is known from the last keyframe on, and a stream that changes it is followed.
#[test]
fn the_pictures_between_the_keyframes_and_a_change_of_size_are_followed() {
    let mut conversion = DvP7Conversion::default();
    let stated = p81((0, 0, 276, 277));
    let between = |conversion: &mut DvP7Conversion| {
        let au = avcc(&[SLICE, &stated]);
        let mut out = Vec::new();
        unsafe { packet_to_annexb(au.as_ptr(), au.len(), NalFraming::Length(4), true, conversion, false, &[], &mut out) };
        offsets(&out[4 + SLICE.len() + 4..]).unwrap()
    };
    assert_eq!(between(&mut conversion), (0, 0, 276, 277), "no size read yet");
    fed_with(SPS_3840X1604, &stated, &mut conversion);
    assert_eq!(between(&mut conversion), (0, 0, 0, 0));
    fed_with(SPS_3840X2160, &stated, &mut conversion);
    assert_eq!(between(&mut conversion), (0, 0, 276, 277));
    // The same parameter set in the packet itself, after one the container states: the last one counts.
    let au = avcc(&[&hex(SPS_3840X1604), IDR, &stated]);
    let mut out = Vec::new();
    let param = [vec![0, 0, 0, 1], hex(SPS_3840X2160)].concat();
    unsafe { packet_to_annexb(au.as_ptr(), au.len(), NalFraming::Length(4), true, &mut conversion, true, &param, &mut out) };
    assert_eq!(between(&mut conversion), (0, 0, 0, 0));
}
