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

/// `rbsp` with the CRC of its content, as an RPU NAL unit with emulation prevention.
fn sealed(mut rbsp: Vec<u8>) -> Vec<u8> {
    let end = rbsp.len() - 1;
    let right = crc(&rbsp[1..end - 4]).to_be_bytes();
    rbsp[end - 4..end].copy_from_slice(&right);
    let mut nal = vec![0x7c, 0x01];
    let mut zeros = 0;
    for byte in rbsp {
        if zeros >= 2 && byte <= 3 {
            nal.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        nal.push(byte);
    }
    nal
}

fn bits(bytes: &[u8]) -> Vec<bool> {
    bytes.iter().flat_map(|byte| (0..8).rev().map(move |i| byte >> i & 1 == 1)).collect()
}

fn bytes(bits: &[bool]) -> Vec<u8> {
    bits.chunks(8).map(|byte| (0..8).fold(0, |v, i| v << 1 | u8::from(byte.get(i) == Some(&true)))).collect()
}

/// `width` bits of `value`, most significant first.
fn field(value: u64, width: u32) -> impl Iterator<Item = bool> {
    (0..width).rev().map(move |i| value >> i & 1 == 1)
}

/// An RPU with a level 8 block of a length the parser does not know, and a right CRC.
fn unknown_to_the_parser() -> Vec<u8> {
    let mut rbsp = sei_rbsp(&cm_v4()[2..]);
    rbsp[1225 / 8] ^= 0x80 >> (1225 % 8);
    assert!(!crc_is_right(&rbsp));
    let nal = sealed(rbsp);
    assert!(crc_is_right(&sei_rbsp(&nal[2..])));
    nal
}

/// The parser refuses a level 8 block of a length it does not know. The film goes on as it did without
/// the parser, and the rest of it is not tried.
#[test]
fn a_block_the_parser_does_not_know_leaves_the_film_as_it_was() {
    let unknown = unknown_to_the_parser();
    let error = DoviRpu::parse_unspec62_nalu(&unknown).map(|_| ()).unwrap_err();
    assert!(format!("{error:#}").contains("level 8"), "what the test is about: {error:#}");
    let mut conversion = DvP7Conversion::default();
    assert_eq!(fed_with(SPS_3840X1604, &unknown, &mut conversion), unknown);
    assert_eq!(fed_with(SPS_3840X1604, &cm_v4(), &mut conversion), cm_v4());
}

/// A damaged RPU says nothing about the ones after it.
#[test]
fn a_damaged_rpu_costs_only_its_own_frame() {
    let mut damaged = cm_v4();
    let middle = damaged.len() / 2;
    damaged[middle] ^= 0x10;
    let mut conversion = DvP7Conversion::default();
    assert_eq!(fed_with(SPS_3840X1604, &damaged, &mut conversion), damaged);
    assert_eq!(offsets(&fed_with(SPS_3840X1604, &cm_v4(), &mut conversion)), Some((0, 0, 0, 0)));
}

/// `rpu` with a second piece in its first curve, mapped the other way (MMR) than the first (polynomial).
/// The parser takes it and the writer cannot: no writer of ours or of the crate can make one.
fn with_mixed_mapping(rpu: &[u8]) -> Vec<u8> {
    let mut rpu = parse(rpu);
    let curve = &mut rpu.rpu_data_mapping.as_mut().unwrap().curves[0];
    curve.num_pivots_minus2 = 1;
    curve.pivots = vec![0, 512, 1023];
    let poly = curve.polynomial.as_mut().unwrap();
    poly.poly_order_minus1.push(0);
    poly.linear_interp_flag.push(false);
    poly.poly_coef_int.push([0, 1].into_iter().collect());
    poly.poly_coef.push([0x2a_aaaa, 0x55_5555].into_iter().collect());
    rpu.modified = true;
    let written = sei_rbsp(&rpu.write_hevc_unspec62_nalu().unwrap()[2..]);
    // The second piece: mapping_idc 0, order 1, no interpolation, and the two coefficients above.
    let piece: Vec<bool> = [true, true, false, true].into_iter().chain(field(0x2a_aaaa, 23))
        .chain([false, true, false]).chain(field(0x55_5555, 23)).collect();
    // mapping_idc 1, order 1, a constant and seven coefficients, all zero: 18 bytes longer.
    let zero = || std::iter::once(true).chain(field(0, 23));
    let mmr: Vec<bool> = [false, true, false, false, false].into_iter().chain((0..8).flat_map(|_| zero())).collect();
    let mut content = bits(&written);
    let at = content.windows(piece.len()).position(|window| window == piece).unwrap();
    content.splice(at..at + piece.len(), mmr);
    let nal = sealed(bytes(&content));
    let curve = &parse(&nal).rpu_data_mapping.unwrap().curves[0];
    assert!(curve.polynomial.is_some() && curve.mmr.is_some(), "what the test is about");
    nal
}

#[test]
fn what_the_writer_cannot_take_is_not_written() {
    let p8 = with_mixed_mapping(&p81((0, 0, 276, 277)));
    assert_eq!(fed(SPS_3840X1604, &p8), p8);
    // A Profile 7 RPU with a minimal enhancement layer keeps its curves in 8.1, so it is dropped.
    let mel = with_mixed_mapping(&rpu_fixture_nal(include_bytes!("../../tests/fixtures/dovi-p7-mel-rpu.bin")));
    assert_eq!(rewrite_dv_rpu_p7_to_p81(&mel, &mut ActiveArea::default()), None);
    // The same with data behind the metadata, which the conversion writes back first to see where it lands.
    let rbsp = sei_rbsp(&mel[2..]);
    let end = rbsp.iter().rposition(|byte| *byte == 0x80).unwrap();
    let extended = sealed([&rbsp[..end - 4], &[0xff, 0, 0, 0, 0, 0x80]].concat());
    let rpu = parse(&extended);
    assert!(rpu.dovi_profile == 7 && rpu.remaining.is_some() && rpu.vdr_dm_data.is_some(), "what the test is about");
    assert_eq!(rewrite_dv_rpu_p7_to_p81(&extended, &mut ActiveArea::default()), None);
    // Data behind the metadata that the writer would put elsewhere: the conversion would leave it unreadable.
    // One damaged byte of the header makes the rest of a real RPU such data.
    let rbsp = sei_rbsp(&p7()[2..]);
    let trailing = (1..12)
        .flat_map(|at| (0..=255).map(move |byte| (at, byte)))
        .map(|(at, byte)| sealed([&rbsp[..at], &[byte], &rbsp[at + 1..]].concat()))
        .find(|nal| DoviRpu::parse_unspec62_nalu(nal).is_ok_and(|rpu| rpu.dovi_profile == 7 && rpu.remaining.is_some() && rpu.write_rpu().is_err()))
        .expect("what the test is about");
    assert_eq!(rewrite_dv_rpu_p7_to_p81(&trailing, &mut ActiveArea::default()), None);
    // The largest number there is, which a release build reads out of 64 zeros, a one and 64 ones.
    let largest: [fn(&mut DoviRpu); 9] = [
        |rpu| rpu.header.prev_vdr_rpu_id = u64::MAX,
        |rpu| rpu.rpu_data_mapping.as_mut().unwrap().vdr_rpu_id = u64::MAX,
        |rpu| rpu.rpu_data_mapping.as_mut().unwrap().num_x_partitions_minus1 = u64::MAX,
        |rpu| rpu.rpu_data_mapping.as_mut().unwrap().num_y_partitions_minus1 = u64::MAX,
        |rpu| rpu.rpu_data_mapping.as_mut().unwrap().nlq.as_mut().unwrap().vdr_in_max_int[2] = u64::MAX,
        |rpu| rpu.rpu_data_mapping.as_mut().unwrap().nlq.as_mut().unwrap().linear_deadzone_slope_int[2] = u64::MAX,
        |rpu| rpu.rpu_data_mapping.as_mut().unwrap().nlq.as_mut().unwrap().linear_deadzone_threshold_int[2] = u64::MAX,
        |rpu| rpu.vdr_dm_data.as_mut().unwrap().current_dm_metadata_id = u64::MAX,
        |rpu| rpu.vdr_dm_data.as_mut().unwrap().scene_refresh_flag = u64::MAX,
    ];
    for set in largest {
        let mut rpu = parse(&p7());
        assert!(can_be_written(&rpu));
        set(&mut rpu);
        assert!(!can_be_written(&rpu));
    }
}

/// Real RPUs, damaged, and each with a CRC that is right, so that the parser reads them: every byte changed,
/// cut after every byte, and a huge number where a small one may have stood.
fn damaged(rpu: &[u8], mut feed: impl FnMut(&[u8])) {
    let mut feed = |rbsp: Vec<u8>| feed(&sealed(rbsp));
    let rbsp = sei_rbsp(&rpu[2..]);
    let end = rbsp.iter().rposition(|byte| *byte == 0x80).unwrap();
    let (content, tail) = (&rbsp[..end - 4], [0, 0, 0, 0, 0x80]);
    for at in 1..content.len() {
        feed([&content[..at], &[content[at] ^ 0xff], &content[at + 1..], &tail].concat());
        feed([&content[..at], &tail].concat());
    }
    let content = bits(content);
    for at in (8..content.len()).filter(|at| content[*at]).step_by(6) {
        // ue(v) of 2^41 - 2.
        let huge = field(0, 40).chain([true]).chain(field(u64::MAX, 40));
        let spliced: Vec<bool> = content[..at].iter().copied().chain(huge).chain(content[at + 1..].iter().copied()).collect();
        feed([&bytes(&spliced)[..], &tail].concat());
    }
}

/// Whether `run` ends without a panic. One is allowed: the bit reader overflows on a number that starts
/// with 64 zeros, which a build with overflow checks, as this one is, turns into a panic and the
/// television's release build does not.
fn no_panic(run: impl FnOnce()) -> bool {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(()) => true,
        Err(panic) => {
            assert_eq!(panic.downcast_ref::<&str>(), Some(&"attempt to shift left with overflow"));
            false
        }
    }
}

/// Nothing panics, and what is rewritten can be read back.
#[test]
fn damaged_metadata_neither_panics_nor_is_rewritten_into_something_unreadable() {
    let mel = rpu_fixture_nal(include_bytes!("../../tests/fixtures/dovi-p7-mel-rpu.bin"));
    let (mut fed, mut overflowed) = (0, 0);
    for rpu in [cm_v4(), p7(), mel] {
        damaged(&rpu, |nal| {
            fed += 1;
            overflowed += u32::from(!no_panic(|| {
                let mut area = ActiveArea { cropped: Some((3840, 1604)), ..Default::default() };
                for out in [area.rewrite(nal), rewrite_dv_rpu_p7_to_p81(nal, &mut area)].into_iter().flatten() {
                    parse(&out);
                }
            }));
        });
    }
    assert!(overflowed * 20 < fed, "the reader's overflow is the rare one: {overflowed} of {fed}");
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
