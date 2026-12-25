//! **What the picture is, read by the demuxer**: the codec profile, the dynamic range, and the
//! brightness the film was graded for. Three readers: the on-screen diagnostics (`app::diagnostics`), the
//! Info card (`appkit::info_panel`), and `pump`, which tells the television about a VP9 stream's PQ
//! (`vp9_hdr`).
//!
//! The container is asked first (`ff::container_hdr`). It often says nothing: a Matroska file has no
//! colour element unless the program that wrote it copied one there. An HEVC stream then says it
//! itself, so [`Picture::read_keyframe`] reads the sequence parameter set and the HDR10 SEI messages of
//! the first keyframe that is played, once per open and never again while the film plays. An encode
//! that does not repeat its headers at every keyframe has the two messages in the file's first access
//! unit alone, so a film that is resumed has that one read too, before the seek that leaves it behind
//! (`ff::demux`).
//!
//! Numbers and names: transfer functions are H.273 code points; the mastering display and the light
//! levels are HEVC SEI messages 137 and 144 (H.265 D.2.28 and D.2.35), which carry SMPTE ST 2086 and
//! CTA-861.3's MaxCLL and MaxFALL. A light level of 0 means "not stated" in both. Message 147 is how
//! broadcasts carry HLG.
use super::engine::LoadVideo;
use super::vp9_hdr::{ContainerHdr, TRC_PQ};
use crate::ff::{nal_units, sei_rbsp, NalFraming};
use crate::metadata::{Dovi, DvDecision};

/// `AVCOL_TRC_ARIB_STD_B67`: Hybrid Log-Gamma.
const TRC_HLG: i32 = 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Range {
    Sdr,
    Hdr10,
    /// HDR10 whose HEVC stream also carries HDR10+ metadata, which `ff` strips because LG's decoder
    /// stalls on it. The television gets HDR10.
    Hdr10Plus,
    Hlg,
    DolbyVision,
}

impl Range {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Sdr => "SDR",
            Self::Hdr10 => "HDR10",
            Self::Hdr10Plus => "HDR10+",
            Self::Hlg => "HLG",
            Self::DolbyVision => "Dolby Vision",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Picture {
    pub(crate) codec: LoadVideo,
    /// As the codec's standard names it (`Main 10`), `""` where nothing stated it.
    pub(crate) profile: &'static str,
    pub(crate) colour: ContainerHdr,
    pub(crate) light: LightLevels,
    pub(crate) hdr10_plus: bool,
    pub(crate) dovi: Option<DoviRecord>,
}

/// The container's own Dolby Vision record, as far as naming the profile goes.
/// `metadata::Dovi` is no source for the name: it holds none for a record that the server calls invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DoviRecord {
    pub(crate) profile: u8,
    pub(crate) bl_compat: u8,
    /// The feed turns the stream into Profile 8.1 on its way (`ff`'s Profile 7 conversion).
    pub(crate) converted: bool,
}

/// Peak luminance of the mastering display, MaxCLL and MaxFALL, in cd/m² (nits).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LightLevels {
    pub(crate) peak: Option<u32>,
    pub(crate) max_cll: Option<u32>,
    pub(crate) max_fall: Option<u32>,
}

impl Picture {
    /// `profile_idc` is `AVCodecParameters.profile`, `av1c` the AV1 configuration record.
    pub(crate) fn of_container(codec: LoadVideo, profile_idc: i32, av1c: &[u8], colour: ContainerHdr) -> Self {
        let profile = match codec {
            LoadVideo::H264 => h264_profile(profile_idc),
            LoadVideo::H265 => hevc_profile(profile_idc),
            LoadVideo::Av1 => av1_profile(av1c),
            LoadVideo::Vp9 => vp9_profile(profile_idc),
        };
        let mastering = colour.mastering.filter(|m| m.has_luminance && m.max_luminance.1 > 0);
        let (max_cll, max_fall) = colour.cll.unwrap_or_default();
        let light = LightLevels {
            peak: mastering.and_then(|m| stated((f64::from(m.max_luminance.0) / f64::from(m.max_luminance.1)).round() as u32)),
            max_cll: stated(max_cll),
            max_fall: stated(max_fall),
        };
        Self { codec, profile, colour, light, hdr10_plus: false, dovi: None }
    }

    /// Fill in what is still open from a keyframe. What the container, or an earlier keyframe,
    /// stated stays.
    pub(crate) fn read_keyframe(&mut self, au: &[u8], framing: NalFraming) {
        match self.codec {
            LoadVideo::H265 => {
                let kind = |nal: &[u8]| (nal[0] >> 1) & 0x3f;
                // Both stand before the first slice, the types under 32.
                for nal in nal_units(au, framing).take_while(|nal| kind(nal) >= 32) {
                    match (kind(nal), nal.get(2..)) {
                        (33, Some(sps)) => self.read_sps(&sei_rbsp(sps)),
                        (39, Some(sei)) => self.read_sei(&sei_rbsp(sei)),
                        _ => {}
                    }
                }
            }
            // The uncompressed header opens with the frame marker `10` and the profile, low bit first.
            LoadVideo::Vp9 => {
                if let Some(b) = au.first().filter(|b| *b >> 6 == 0b10) {
                    self.profile = vp9_profile(i32::from((b >> 5) & 1 | ((b >> 4) & 1) << 1));
                }
            }
            LoadVideo::H264 | LoadVideo::Av1 => {}
        }
    }

    fn read_sps(&mut self, rbsp: &[u8]) {
        let Some(sps) = read_hevc_sps(rbsp) else { return };
        self.profile = hevc_profile(i32::from(sps.profile_idc));
        if unspecified(self.colour.trc) {
            if let Some((pri, trc, mc)) = sps.colour {
                (self.colour.pri, self.colour.trc, self.colour.mc) = (pri.into(), trc.into(), mc.into());
            }
        }
    }

    fn read_sei(&mut self, rbsp: &[u8]) {
        for (kind, payload) in sei_messages(rbsp) {
            let level = |at: usize| stated(u32::from(u16::from_be_bytes([payload[at], payload[at + 1]])));
            match (kind, payload.len()) {
                // Eight chromaticities, then the display's highest luminance in 1/10000 cd/m².
                (137, 24..) => {
                    let peak = u32::from_be_bytes([payload[16], payload[17], payload[18], payload[19]]);
                    self.light.peak = self.light.peak.or(stated(peak.saturating_add(5_000) / 10_000));
                }
                (144, 4..) => {
                    self.light.max_cll = self.light.max_cll.or(level(0));
                    self.light.max_fall = self.light.max_fall.or(level(2));
                }
                // The transfer to use instead of the one stated: a broadcast in HLG states BT.2020's 14
                // for old receivers and 18 here. FFmpeg applies it in its decoder, which this app does
                // not bundle.
                (147, 1..) if !unspecified(payload[0].into()) => self.colour.trc = payload[0].into(),
                _ => {}
            }
        }
    }

    /// The file's dynamic range, Dolby Vision aside (that is the route's record, `metadata::Dovi`).
    /// `None` where nothing that was read states it. A stream whose own header leaves the transfer
    /// unspecified is SDR, which is how every player shows it; AV1's header is not read here, so there
    /// it stays unknown.
    pub(crate) fn range(&self) -> Option<Range> {
        match self.colour.trc {
            TRC_PQ if self.hdr10_plus => Some(Range::Hdr10Plus),
            TRC_PQ => Some(Range::Hdr10),
            TRC_HLG => Some(Range::Hlg),
            trc if unspecified(trc) && self.codec == LoadVideo::Av1 => None,
            _ => Some(Range::Sdr),
        }
    }
}

/// A level of 0 is how both the SEI messages and the container say "unknown".
fn stated(nits: u32) -> Option<u32> {
    (nits > 0).then_some(nits)
}

/// **How the interface writes a range**, the same for every film and on both sides of an arrow: its full
/// name, and for Dolby Vision the profile after it (`metadata::dovi_profile`), `?` where no record states one.
fn range_label(range: Range, dovi_profile: Option<&str>) -> String {
    match range {
        Range::DolbyVision => format!("{} P{}", range.name(), dovi_profile.unwrap_or("?")),
        _ => range.name().to_string(),
    }
}

/// **The dynamic range of the picture that goes to the television now**, `None` while nothing states it.
///
/// It is read from the stream itself, so it holds after a server's conversion too, where the server's
/// `hdr` still describes the source. Dolby Vision is the route's decision, because only a declared
/// stream is shown as such; undeclared, the television is given its base layer. The pipeline's own
/// `hdrType` is no answer: a webOS 26 set reports `none` for an HDR10 film that it does show in HDR.
pub(crate) fn sent_range(picture: Option<Picture>, dv: &Dovi, decision: &DvDecision) -> Option<Range> {
    if dv.present && decision.presentation.declared().is_some() {
        return Some(Range::DolbyVision);
    }
    match picture.and_then(|p| p.range()) {
        Some(Range::Hdr10Plus) => Some(Range::Hdr10),
        // The compatibility number names a base layer whose colour nothing else stated.
        None if dv.present => match dv.bl_compat {
            1 | 6 => Some(Range::Hdr10),
            2 => Some(Range::Sdr),
            4 => Some(Range::Hlg),
            _ => None,
        },
        range => range,
    }
}

/// The range in the stream that was opened, and the one that is sent of it ([`sent_range`]), both as the
/// interface writes them ([`range_label`]); `None` for one that is not known. They differ where the app
/// itself hands on another one: HDR10+ is stripped, Dolby Vision Profile 7 is converted, and a television
/// without Dolby Vision gets the base layer.
pub(crate) fn range_labels(picture: Picture, dv: &Dovi, decision: &DvDecision) -> (Option<String>, Option<String>) {
    let sent = sent_range(Some(picture), dv, decision);
    let opened = if picture.dovi.is_some() || sent == Some(Range::DolbyVision) { Some(Range::DolbyVision) } else { picture.range() };
    let profile = picture.dovi.and_then(|r| crate::metadata::dovi_profile(r.profile.into(), r.bl_compat.into()));
    let sent_profile = if picture.dovi.is_some_and(|r| r.converted) { Some("8.1") } else { profile.as_deref() };
    (opened.map(|range| range_label(range, profile.as_deref())), sent.map(|range| range_label(range, sent_profile)))
}

/// H.273: 2 is "unspecified", 0 and 3 are reserved.
fn unspecified(trc: i32) -> bool {
    matches!(trc, 0 | 2 | 3)
}

fn h264_profile(idc: i32) -> &'static str {
    match idc {
        66 => "Baseline",
        // FFmpeg marks constraint_set1 with bit 9.
        578 => "Constrained Baseline",
        77 => "Main",
        88 => "Extended",
        100 => "High",
        110 => "High 10",
        122 => "High 4:2:2",
        244 => "High 4:4:4",
        _ => "",
    }
}

fn hevc_profile(idc: i32) -> &'static str {
    match idc {
        1 => "Main",
        2 => "Main 10",
        4 => "RExt",
        _ => "",
    }
}

fn vp9_profile(idc: i32) -> &'static str {
    match idc {
        0 => "Profile 0",
        1 => "Profile 1",
        2 => "Profile 2",
        3 => "Profile 3",
        _ => "",
    }
}

/// AV1's Main profile covers 8 and 10 bits, so its name alone does not say the depth. The record's
/// second byte opens with `seq_profile`, its third carries `high_bitdepth` in bit 6.
fn av1_profile(av1c: &[u8]) -> &'static str {
    match av1c {
        [0x81, b1, b2, ..] => match (b1 >> 5, b2 >> 6 & 1) {
            (0, 0) => "Main",
            (0, _) => "Main 10-bit",
            (1, 0) => "High",
            (1, _) => "High 10-bit",
            (2, _) => "Professional",
            _ => "",
        },
        _ => "",
    }
}

/// The messages of an SEI payload as (type, payload). Ends at the first one that does not fit.
fn sei_messages(rbsp: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let mut p = 0;
    std::iter::from_fn(move || {
        // 0x80 ends the list. A type or a size is a run of 0xFF and one more byte, added up.
        if *rbsp.get(p)? == 0x80 {
            return None;
        }
        let mut number = || {
            let mut v = 0;
            loop {
                let b = *rbsp.get(p)?;
                p += 1;
                v += usize::from(b);
                if b != 0xff {
                    return Some(v);
                }
            }
        };
        let (kind, size) = (number()?, number()?);
        let payload = rbsp.get(p..p.checked_add(size)?)?;
        p += size;
        Some((kind, payload))
    })
}

/// Bits of an RBSP, most significant first. Every read past the end is `None`.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<bool> {
        let b = self.bytes.get(self.at / 8)? >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(b == 1)
    }
    fn u(&mut self, n: usize) -> Option<u32> {
        (0..n).try_fold(0, |v, _| Some(v << 1 | u32::from(self.bit()?)))
    }
    fn skip(&mut self, n: usize) -> Option<()> {
        self.at = self.at.checked_add(n).filter(|at| *at <= self.bytes.len() * 8)?;
        Some(())
    }
    /// Exp-Golomb, `ue(v)`. A signed one is as long, so it reads `se(v)` past as well.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.bit()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1 << zeros) - 1 + self.u(zeros)?)
    }
    fn skip_ue(&mut self, n: u32) -> Option<()> {
        (0..n).try_for_each(|_| self.ue().map(drop))
    }
}

struct HevcSps {
    profile_idc: u8,
    /// Colour primaries, transfer characteristics and matrix coefficients, when the VUI states them.
    colour: Option<(u8, u8, u8)>,
}

/// An HEVC sequence parameter set, without its NAL header, as far as the colour description in its VUI
/// (H.265 7.3.2.2 and E.2.1). Everything on the way there has to be walked, because the fields have no
/// fixed place.
fn read_hevc_sps(rbsp: &[u8]) -> Option<HevcSps> {
    let mut b = Bits { bytes: rbsp, at: 0 };
    b.skip(4)?;
    let sub_layers = b.u(3)?; // minus 1
    b.skip(1 + 2 + 1)?;
    let profile_idc = b.u(5)? as u8;
    b.skip(32 + 48 + 8)?; // compatibility flags, constraint flags, level
    let present: Vec<(bool, bool)> = (0..sub_layers).map(|_| Some((b.bit()?, b.bit()?))).collect::<Option<_>>()?;
    if sub_layers > 0 {
        b.skip(2 * (8 - sub_layers as usize))?;
    }
    for (profile, level) in present {
        b.skip(88 * usize::from(profile) + 8 * usize::from(level))?;
    }
    let colour = hevc_sps_colour(&mut b, sub_layers);
    Some(HevcSps { profile_idc, colour })
}

/// The rest of the set, from `sps_seq_parameter_set_id` to the colour description. `None` when it states
/// none, or does not parse.
fn hevc_sps_colour(b: &mut Bits, sub_layers: u32) -> Option<(u8, u8, u8)> {
    b.ue()?;
    if b.ue()? == 3 {
        b.skip(1)?;
    }
    b.skip_ue(2)?; // width, height
    if b.bit()? {
        b.skip_ue(4)?; // conformance window
    }
    b.skip_ue(2)?; // bit depths
    let poc_bits = b.ue()? as usize + 4;
    let all_layers = b.bit()?;
    b.skip_ue(3 * if all_layers { sub_layers + 1 } else { 1 })?;
    b.skip_ue(6)?; // block sizes and transform depths
    if b.bit()? && b.bit()? {
        skip_scaling_lists(b)?;
    }
    b.skip(2)?; // asymmetric partitions, sample adaptive offset
    if b.bit()? {
        b.skip(8)?; // PCM bit depths
        b.skip_ue(2)?;
        b.skip(1)?;
    }
    let sets = b.ue()?;
    if sets > 64 {
        return None;
    }
    let mut deltas = 0;
    for i in 0..sets {
        deltas = short_term_ref_pic_set(b, i > 0, deltas)?;
    }
    if b.bit()? {
        let long_term = b.ue()? as usize;
        b.skip(long_term.checked_mul(poc_bits + 1)?)?;
    }
    b.skip(2)?; // temporal motion vectors, strong intra smoothing
    if !b.bit()? {
        return None;
    }
    if b.bit()? && b.u(8)? == 255 {
        b.skip(32)?; // sample aspect ratio
    }
    if b.bit()? {
        b.skip(1)?; // overscan
    }
    if !b.bit()? {
        return None;
    }
    b.skip(3 + 1)?; // video format, full range
    b.bit()?.then_some(())?;
    Some((b.u(8)? as u8, b.u(8)? as u8, b.u(8)? as u8))
}

/// `scaling_list_data()` (7.3.4).
fn skip_scaling_lists(b: &mut Bits) -> Option<()> {
    for size in 0..4u32 {
        for _ in 0..if size == 3 { 2 } else { 6 } {
            if b.bit()? {
                b.skip_ue(64.min(1 << (4 + 2 * size)) + u32::from(size > 1))?;
            } else {
                b.ue()?;
            }
        }
    }
    Some(())
}

/// `st_ref_pic_set()` (7.3.7): the number of pictures in it, which the next set's length depends on.
fn short_term_ref_pic_set(b: &mut Bits, may_predict: bool, previous: u32) -> Option<u32> {
    if may_predict && b.bit()? {
        b.skip(1)?;
        b.ue()?;
        let mut kept = 0;
        for _ in 0..=previous {
            // used_by_curr_pic_flag, else use_delta_flag
            kept += u32::from(b.bit()? || b.bit()?);
        }
        return Some(kept);
    }
    let pictures = b.ue()?.checked_add(b.ue()?).filter(|n| *n <= 32)?;
    for _ in 0..pictures {
        b.ue()?;
        b.skip(1)?;
    }
    Some(pictures)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// NAL units x265 wrote for generated pictures: Main 10 with a BT.2020 PQ colour description, the
    /// same with scaling lists and three temporal layers, and 8-bit Main without a colour description.
    const SPS_PQ: &str = "42010102200000030090000003000003003fa005020169365959a4932bc05a84880482000007d20000bb8010";
    const SPS_PQ_LISTS: &str =
        "42010402200000030090000003000003003f0000a0050201693659594aca565924e5780b50910090400000fa4000177002";
    const SPS_SDR: &str = "42010101600000030090000003000003003fa00502016965959a4932bc05a02000007d20000bb801";
    /// Main 10 with BT.2020's transfer (14), and the message that says HLG in its place.
    const SPS_BT2020: &str = "42010102200000030090000003000003003fa005020169365959a4932bc05a848704820000030002000003003210";
    const SEI_HLG: &str = "4e0193011280";
    /// Mastered on a display of 1000 nits; MaxCLL 1000, MaxFALL 400.
    const SEI_MASTERING: &str = "4e01891833c286c41d4c0bb884d03e803d13404200989680000003000180";
    const SEI_LIGHT: &str = "4e01900403e8019080";
    const SEI_LIGHT_UNKNOWN: &str = "4e0190040000030000030080";

    fn keyframe(nals: &[&str]) -> Vec<u8> {
        let mut au = Vec::new();
        for nal in nals {
            au.extend([0, 0, 0, 1]);
            au.extend((0..nal.len()).step_by(2).map(|i| u8::from_str_radix(&nal[i..i + 2], 16).unwrap()));
        }
        au
    }

    /// `trc` is what the container states, 2 where it states nothing.
    fn colour(trc: i32) -> ContainerHdr {
        ContainerHdr { trc, pri: 2, mc: 2, mastering: None, cll: None }
    }

    fn hevc(trc: i32, nals: &[&str]) -> Picture {
        let mut p = Picture::of_container(LoadVideo::H265, -99, &[], colour(trc));
        p.read_keyframe(&keyframe(nals), NalFraming::AnnexB);
        p
    }

    /// Many Matroska files carry no colour element. The film's own header then says what it is, and
    /// calling it SDR would be wrong.
    #[test]
    fn an_hevc_stream_says_what_its_container_does_not() {
        for sps in [SPS_PQ, SPS_PQ_LISTS] {
            let p = hevc(2, &[sps, SEI_MASTERING, SEI_LIGHT]);
            assert_eq!((p.profile, p.range()), ("Main 10", Some(Range::Hdr10)));
            assert_eq!(p.light, LightLevels { peak: Some(1000), max_cll: Some(1000), max_fall: Some(400) });
        }
        let sdr = hevc(2, &[SPS_SDR]);
        assert_eq!((sdr.profile, sdr.range(), sdr.light), ("Main", Some(Range::Sdr), LightLevels::default()));
        assert_eq!(hevc(2, &[SPS_BT2020]).range(), Some(Range::Sdr));
        for container in [2, 14] {
            assert_eq!(hevc(container, &[SPS_BT2020, SEI_HLG]).range(), Some(Range::Hlg), "HLG as broadcasts carry it");
        }
    }

    #[test]
    fn what_the_container_states_is_kept() {
        let mut stated = colour(18);
        stated.cll = Some((600, 0));
        let mut p = Picture::of_container(LoadVideo::H265, 2, &[], stated);
        p.read_keyframe(&keyframe(&[SPS_PQ, SEI_LIGHT]), NalFraming::AnnexB);
        assert_eq!(p.range(), Some(Range::Hlg));
        assert_eq!((p.light.max_cll, p.light.max_fall), (Some(600), Some(400)), "only the level it left open is filled in");
    }

    /// CTA-861.3 writes 0 where nobody measured the level.
    #[test]
    fn a_level_of_zero_is_not_stated() {
        assert_eq!(hevc(16, &[SPS_PQ, SEI_LIGHT_UNKNOWN]).light, LightLevels::default());
    }

    #[test]
    fn a_damaged_header_reads_as_nothing_and_never_panics() {
        let whole = keyframe(&[SPS_PQ_LISTS, SEI_MASTERING, SEI_LIGHT, SEI_HLG]);
        for n in 0..whole.len() {
            let mut p = Picture::of_container(LoadVideo::H265, -99, &[], colour(2));
            p.read_keyframe(&whole[..n], NalFraming::AnnexB);
            let mut p = Picture::of_container(LoadVideo::H265, -99, &[], colour(2));
            let mut flipped = whole.clone();
            flipped[n] ^= 0xff;
            p.read_keyframe(&flipped, NalFraming::AnnexB);
        }
    }

    #[test]
    fn the_other_codecs_name_their_profile_too() {
        let of = |codec, idc, av1c: &[u8]| Picture::of_container(codec, idc, av1c, colour(2));
        assert_eq!(of(LoadVideo::H264, 100, &[]).profile, "High");
        assert_eq!(of(LoadVideo::Av1, -99, &[0x81, 0x0d, 0x4c, 0]).profile, "Main 10-bit");
        assert_eq!(of(LoadVideo::Av1, -99, &[0x81, 0x09, 0x0c, 0]).profile, "Main");
        let mut vp9 = of(LoadVideo::Vp9, -99, &[]);
        vp9.read_keyframe(&[0b1001_0010, 0x49, 0x83, 0x42], NalFraming::AnnexB);
        assert_eq!(vp9.profile, "Profile 2");
        assert_eq!(of(LoadVideo::H264, 100, &[]).range(), Some(Range::Sdr));
        assert_eq!(of(LoadVideo::Av1, -99, &[]).range(), None, "its own header states the transfer, and is not read");
    }

    /// The one answer to what goes to the television, for every kind of file.
    #[test]
    fn the_range_that_is_sent() {
        use crate::metadata::{DolbyHdrInfo, DvPresentation};
        let file = |trc| Some(Picture::of_container(LoadVideo::H265, 2, &[], colour(trc)));
        let mut plus = file(16);
        plus.as_mut().unwrap().hdr10_plus = true;
        let dv = |profile, bl_compat| Dovi { present: true, profile, bl_compat, ..Dovi::NONE };
        let declared = DvDecision {
            capability: nj_platform::devcaps::dv::DvCapability::Supported,
            presentation: DvPresentation::Declare(DolbyHdrInfo { profile_id: 8, track_type: "single", encryption_type: "clear" }),
        };
        for (what, picture, dovi, decision, sent) in [
            ("nothing opened", None, Dovi::NONE, DvDecision::NONE, None),
            ("SDR", file(1), Dovi::NONE, DvDecision::NONE, Some(Range::Sdr)),
            ("HDR10", file(16), Dovi::NONE, DvDecision::NONE, Some(Range::Hdr10)),
            ("HDR10+ is stripped", plus, Dovi::NONE, DvDecision::NONE, Some(Range::Hdr10)),
            ("HLG", file(18), Dovi::NONE, DvDecision::NONE, Some(Range::Hlg)),
            ("Dolby Vision, declared", file(16), dv(8, 1), declared, Some(Range::DolbyVision)),
            ("profile 5 has no ordinary transfer", file(2), dv(5, 0), declared, Some(Range::DolbyVision)),
            ("its base layer on another television", file(16), dv(8, 1), DvDecision::NONE, Some(Range::Hdr10)),
            ("an HLG base layer nothing else states", None, dv(8, 4), DvDecision::NONE, Some(Range::Hlg)),
        ] {
            assert_eq!(sent_range(picture, &dovi, &decision), sent, "{what}");
        }
    }
}
