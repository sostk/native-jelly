//! The facts of an opened stream that the Starfish Load is declared from (`player::load_facts`):
//! read from the container's codec parameters, and — for E-AC-3, whose Atmos signal lives only in
//! the bitstream — from the selected track's first frame.

use super::*;
use crate::player::load_facts::{LoadFacts, StreamFacts};
use nj_platform::devcaps;

/// How far the demuxer reads ahead of the Load for the selected E-AC-3 track's first frame: the
/// 5 MB libavformat's own probe reads (`probesize`'s default) to describe the track, so in an
/// ordinary file the frame is already within what the probe fetched. A track stored further away
/// is declared without Atmos.
const READ_AHEAD_BYTES: usize = 5_000_000;

/// The facts of the opened stream: its video `vst` and the selected audio track `ast`, if any.
/// `first_audio` is that track's first frame, read ahead for an E-AC-3 track
/// ([`read_ahead_to_audio`]). `playlist_fps` is an HLS variant's `FRAME-RATE`, 0 without one (and
/// for a progressive stream).
pub(super) unsafe fn stream_facts(
    vst: *mut AVStream,
    ast: Option<*mut AVStream>,
    first_audio: Option<&[u8]>,
    playlist_fps: f64,
) -> StreamFacts {
    let name = |id: c_int| std::ffi::CStr::from_ptr(avcodec_get_name(id)).to_string_lossy().into_owned();
    let vcp = stream_codecpar(vst);
    let fps = load_fps((*vcp).framerate, playlist_fps, stream_avg_frame_rate(vst));
    let dovi = dovi_conf(vcp).map_or(crate::metadata::Dovi::NONE, |d| crate::metadata::Dovi {
        present: true,
        profile: i64::from(d.dv_profile),
        bl_compat: i64::from(d.dv_bl_signal_compatibility_id),
        el_present: d.el_present_flag != 0,
        level: i64::from(d.dv_level),
        version: (i64::from(d.dv_version_major), i64::from(d.dv_version_minor)),
        bl_present: d.bl_present_flag != 0,
        rpu_present: d.rpu_present_flag != 0,
    });
    let mut facts = StreamFacts {
        load: LoadFacts { vcodec: name((*vcp).codec_id), fps, dovi, ..LoadFacts::default() },
        width: (*vcp).width,
        height: (*vcp).height,
        audio_bit_rate: 0,
    };
    if let Some(ast) = ast {
        let acp = stream_codecpar(ast);
        let acodec = name((*acp).codec_id);
        // The track's format and what it signals come from the format table.
        let format = devcaps::audio_format_by_id(&acodec, (*acp).profile);
        facts.load.atmos = match format.and_then(|f| f.atmos) {
            Some(devcaps::Atmos::Joc) => first_audio.is_some_and(eac3_joc),
            Some(devcaps::Atmos::Profile(id)) => (*acp).profile == id,
            None => false,
        };
        facts.load.dts_hd = format.is_some_and(|f| f.row == Some(devcaps::AudioRow::Dtshd));
        (facts.load.channels, facts.load.rate) = layout(acp, format, first_audio);
        facts.load.acodec = acodec;
        facts.audio_bit_rate = (*acp).bit_rate.max(0);
    }
    facts
}

/// The audio layout `(channels, sample rate)` the Load declares for track `acp` in `format`, given
/// one of its frames: an ADTS header's where the format is ADTS-framed AAC (MPEG-TS), else the
/// codec parameters'. FFmpeg's AAC parser never reports a layout (n9.0.2
/// `libavcodec/aac_ac3_parser.c:93-98`) and the bundled FFmpeg has no AAC decoder, so an MPEG-TS AAC
/// track's codec parameters hold none — or a stale one, after its PID changed codec in place — and
/// every frame's header states its own. Other parsers (AC-3, E-AC-3) write theirs into the codec
/// parameters with every packet (`libavformat/demux.c:1511-1513`).
unsafe fn layout(acp: *const AVCodecParameters, format: Option<&devcaps::AudioFormat>, frame: Option<&[u8]>) -> (i64, i64) {
    let params = (i64::from((*acp).ch_layout.nb_channels.max(0)), i64::from((*acp).sample_rate.max(0)));
    let adts = format.is_some_and(|f| f.adts);
    frame.and_then(|f| frame_layout(adts, f, params)).unwrap_or(params)
}

/// The layout one frame of a track states, given the track's codec parameters' `params`: an ADTS
/// header's where the track is ADTS-framed (`adts`), `None` when such a packet carries no readable
/// header (a leading fragment after TS packet loss), else `params`.
fn frame_layout(adts: bool, frame: &[u8], params: (i64, i64)) -> Option<(i64, i64)> {
    if adts {
        adts_layout(frame)
    } else {
        Some(params)
    }
}

/// [`frame_layout`] of one packet of track `acp`, for the read loop's per-packet check
/// (`ff::format_change_suspected`). `None` when an ADTS-framed packet lacks a readable header.
/// Tracks carrying an AudioSpecificConfig (`extradata`, >= 2 bytes) hold raw AAC frames (MP4/MKV)
/// rather than ADTS headers, so their layout comes from `params`.
pub(super) unsafe fn packet_layout(acp: *const AVCodecParameters, frame: &[u8]) -> Option<(i64, i64)> {
    let name = std::ffi::CStr::from_ptr(avcodec_get_name((*acp).codec_id)).to_string_lossy();
    let params = (i64::from((*acp).ch_layout.nb_channels.max(0)), i64::from((*acp).sample_rate.max(0)));
    let has_asc = !(*acp).extradata.is_null() && (*acp).extradata_size >= 2;
    let adts = devcaps::audio_format_by_id(&name, (*acp).profile).is_some_and(|f| f.adts) && !has_asc;
    frame_layout(adts, frame, params)
}

/// Whether the selected audio track's facts need its first frame ([`devcaps::AudioFormat`]): an
/// E-AC-3 track's Atmos is in its frames only ([`devcaps::Atmos::Joc`]), and an AAC track the probe
/// could not decode (MPEG-TS) states its layout only in its ADTS headers (`adts`).
pub(super) unsafe fn needs_first_frame(acp: *const AVCodecParameters) -> bool {
    let name = std::ffi::CStr::from_ptr(avcodec_get_name((*acp).codec_id)).to_string_lossy();
    let Some(format) = devcaps::audio_format_by_id(&name, (*acp).profile) else { return false };
    format.atmos == Some(devcaps::Atmos::Joc)
        || (format.adts && ((*acp).ch_layout.nb_channels <= 0 || (*acp).sample_rate <= 0))
}

/// `(channels, sample rate)` from an ADTS header: the AAC core rate, which is what the Load
/// declares for HE-AAC too; channel configuration 7 is 7.1.
fn adts_layout(frame: &[u8]) -> Option<(i64, i64)> {
    const RATES: [i64; 13] = [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350,
    ];
    if !packet_has_adts(frame) {
        return None;
    }
    let rate = *RATES.get(((frame[2] >> 2) & 0x0f) as usize)?;
    let channels = match ((frame[2] & 0x01) << 2) | (frame[3] >> 6) {
        0 => return None,
        7 => 8,
        n => i64::from(n),
    };
    Some((channels, rate))
}

/// The frame rate the Load declares, from the first source that states one:
/// 1. `codecpar.framerate`, the bitstream's own timing — the parser sets it from the SPS/VPS VUI
///    (FFmpeg `demux.c` copies the parser's `framerate` into the codec parameters), so it does not
///    depend on how many frames a probe saw;
/// 2. an HLS variant's `FRAME-RATE`, a gap filler only: RFC 8216 makes it optional and the
///    variant's maximum;
/// 3. `avg_frame_rate`, the container's own (Matroska's `DefaultDuration`, MP4's sample table) or
///    what `avformat_find_stream_info` measured — over an HLS segment, from that segment's frames
///    alone, so a one-frame tail measures twice the rate. HLS therefore takes the rate once per
///    variant, at its first segment (`ff::VariantFps`).
///
/// 0 when none says. Each is taken as the Load declares it ([`declared_fps`]).
fn load_fps(vui: AVRational, playlist: f64, avg: AVRational) -> f64 {
    [rate(vui), playlist, rate(avg)].into_iter().map(declared_fps).find(|fps| *fps > 0.0).unwrap_or(0.0)
}

/// A rational frame rate as a number, 0 when it is unset.
fn rate(rate: AVRational) -> f64 {
    if rate.num > 0 && rate.den > 0 { f64::from(rate.num) / f64::from(rate.den) } else { 0.0 }
}

/// The frame rate as the Load declares it (`engine::fps_rational`), 0 for unknown. Two measurements
/// of 23.976 need not be the same fraction, and the playlist writes it to three decimals; what the
/// Load declares, and so what a variant is compared by, is the rate they all map to.
fn declared_fps(fps: f64) -> f64 {
    crate::player::engine::fps_rational(fps).map_or(0.0, |(num, den)| num as f64 / den as f64)
}

/// Read packets until the first frame of stream `ai`, keeping every packet read in `ahead` for the
/// read loop to take before it reads on, and return that frame's bytes. A packet the per-packet check
/// reads no layout from ([`packet_layout`]: an ADTS-framed track's leading fragment after TS packet
/// loss) is not a frame to declare from. `None` past [`READ_AHEAD_BYTES`] or when a read fails — the
/// read loop then meets the same end of stream, teardown or I/O failure itself.
pub(super) unsafe fn read_ahead_to_audio(
    fmt: *mut AVFormatContext,
    ai: c_int,
    ahead: &mut std::collections::VecDeque<*mut AVPacket>,
) -> Option<Vec<u8>> {
    let mut bytes = 0usize;
    while bytes <= READ_AHEAD_BYTES {
        let mut pkt = av_packet_alloc();
        if pkt.is_null() {
            return None;
        }
        if av_read_frame(fmt, pkt) < 0 {
            av_packet_free(&mut pkt);
            return None;
        }
        bytes += (*pkt).size.max(0) as usize;
        ahead.push_back(pkt);
        if (*pkt).stream_index == ai {
            let data = packet_bytes(pkt);
            if packet_layout(stream_codecpar(stream_at(fmt, ai)), data).is_some() {
                return Some(data.to_vec());
            }
        }
    }
    None
}

/// Free the packets [`read_ahead_to_audio`] kept and the read loop did not take.
pub(super) unsafe fn drop_read_ahead(ahead: &mut std::collections::VecDeque<*mut AVPacket>) {
    for mut pkt in ahead.drain(..) {
        av_packet_free(&mut pkt);
    }
}

/// MSB-first bit reader over one frame; every read past the end is `None`.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn read(&mut self, n: usize) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            let byte = *self.data.get(self.pos / 8)?;
            v = (v << 1) | u32::from((byte >> (7 - self.pos % 8)) & 1);
            self.pos += 1;
        }
        Some(v)
    }

    fn flag(&mut self) -> Option<bool> {
        self.read(1).map(|b| b == 1)
    }
}

/// Whether an E-AC-3 frame carries Dolby Atmos: the `flag_ec3_extension_type_a` bit (Joint Object
/// Coding) in its independent substream's additional bitstream information. ETSI TS 102 366
/// Annex E's `bsi()` up to `addbsi`, in the order FFmpeg's `ac3_parser.c` reads it (the parser that
/// computes the same bit and does not export it). A frame that is not an independent E-AC-3
/// substream 0, or that ends early, is no Atmos.
pub(super) fn eac3_joc(frame: &[u8]) -> bool {
    joc_bit(frame).unwrap_or(false)
}

fn joc_bit(frame: &[u8]) -> Option<bool> {
    let mut b = Bits { data: frame, pos: 0 };
    if b.read(16)? != 0x0B77 {
        return None;
    }
    let frame_type = b.read(2)?;
    let substream = b.read(3)?;
    if frame_type == 3 || substream != 0 {
        return None;
    }
    b.read(11)?; // frmsiz
    let fscod = b.read(2)?;
    let blocks = if fscod == 3 {
        b.read(2)?; // fscod2
        6
    } else {
        [1, 2, 3, 6][b.read(2)? as usize]
    };
    let acmod = b.read(3)?;
    let lfe = b.flag()?;
    if b.read(5)? <= 10 {
        return None; // bsid: AC-3, which has no JOC
    }
    let programs = if acmod == 0 { 2 } else { 1 };
    for _ in 0..programs {
        b.read(5)?; // dialnorm
        if b.flag()? {
            b.read(8)?; // compr
        }
    }
    if frame_type == 1 && b.flag()? {
        b.read(16)?; // chanmap
    }
    if b.flag()? {
        // mixmdate
        if acmod > 2 {
            b.read(2)?; // dmixmod
            if acmod & 1 != 0 {
                b.read(6)?; // ltrtcmixlev, lorocmixlev
            }
            if acmod & 4 != 0 {
                b.read(6)?; // ltrtsurmixlev, lorosurmixlev
            }
        }
        if lfe && b.flag()? {
            b.read(5)?; // lfemixlevcod
        }
        if frame_type == 0 {
            for _ in 0..programs {
                if b.flag()? {
                    b.read(6)?; // pgmscl
                }
            }
            if b.flag()? {
                b.read(6)?; // extpgmscl
            }
            match b.read(2)? {
                1 => drop(b.read(5)?),
                2 => drop(b.read(12)?),
                3 => {
                    let len = (b.read(5)? as usize + 2) * 8;
                    for _ in 0..len {
                        b.read(1)?;
                    }
                }
                _ => {}
            }
            if acmod < 2 {
                for _ in 0..programs {
                    if b.flag()? {
                        b.read(14)?; // panmean, paninfo
                    }
                }
            }
            if b.flag()? {
                // frmmixcfginfoe
                for _ in 0..blocks {
                    if blocks == 1 || b.flag()? {
                        b.read(5)?;
                    }
                }
            }
        }
    }
    if b.flag()? {
        // infomdate
        b.read(5)?; // bsmod, copyrightb, origbs
        if acmod == 2 {
            b.read(4)?; // dsurmod, dheadphonmod
        }
        if acmod >= 6 {
            b.read(2)?; // dsurexmod
        }
        for _ in 0..programs {
            if b.flag()? {
                b.read(8)?; // mixlevel, roomtyp, adconvtyp
            }
        }
        if fscod != 3 {
            b.read(1)?; // sourcefscod
        }
    }
    if frame_type == 0 && blocks != 6 {
        b.read(1)?; // convsync
    }
    if frame_type == 2 && (blocks == 6 || b.flag()?) {
        b.read(6)?; // frmsizecod
    }
    if !b.flag()? {
        return Some(false); // no addbsi
    }
    b.read(6)?; // addbsil
    b.read(7)?;
    b.flag()
}

#[cfg(test)]
mod tests {
    use super::eac3_joc;

    /// Two measurements of one rate are one Load; a different rate is not.
    #[test]
    fn an_adts_header_states_the_layout_the_probe_could_not() {
        // 48 kHz (index 3), channel configuration 2; then 44.1 kHz (index 4), configuration 7.
        let stereo = [0xff, 0xf1, 0x4c, 0x80, 0x00, 0x1f, 0xfc];
        assert_eq!(super::adts_layout(&stereo), Some((2, 48_000)));
        let wide = [0xff, 0xf1, 0x51, 0xc0, 0x00, 0x1f, 0xfc];
        assert_eq!(super::adts_layout(&wide), Some((8, 44_100)));
        assert_eq!(super::adts_layout(&[0u8; 7]), None, "no ADTS sync word");
        let pce = [0xff, 0xf1, 0x4c, 0x00, 0x00, 0x1f, 0xfc];
        assert_eq!(super::adts_layout(&pce), None, "configuration 0 defers to a PCE");
    }

    /// **A packet without an ADTS header has no layout.** After TS packet loss FFmpeg's AAC parser
    /// can emit a leading fragment (`aac_ac3_parser.c:49-85`); the codec parameters of an MPEG-TS
    /// AAC track hold none or a stale layout, so reading them would show a format change that is
    /// not one.
    #[test]
    fn a_packet_without_an_adts_header_has_no_layout() {
        let stereo = [0xff, 0xf1, 0x4c, 0x80, 0x00, 0x1f, 0xfc];
        assert_eq!(super::frame_layout(true, &stereo, (0, 0)), Some((2, 48_000)));
        let fragment = [0x21, 0x10, 0x05, 0x00, 0xa5, 0x1b, 0x00, 0x00];
        assert_eq!(super::frame_layout(true, &fragment, (0, 0)), None);
        assert_eq!(super::frame_layout(true, &fragment, (2, 44_100)), None, "stale parameters are no layout either");
        assert_eq!(super::frame_layout(false, &fragment, (6, 48_000)), Some((6, 48_000)), "other formats state theirs in the parameters");
    }

    #[test]
    fn measured_frame_rates_are_compared_as_the_load_declares_them() {
        use super::{load_fps, AVRational};
        let none = AVRational { num: 0, den: 0 };
        let fps = |num, den| load_fps(none, 0.0, AVRational { num, den });
        assert_eq!(fps(24000, 1001), fps(2997, 125), "two fractions of 23.976");
        assert_eq!(fps(24000, 1001), 24000.0 / 1001.0);
        assert_ne!(fps(24000, 1001), fps(24, 1));
        assert_eq!(fps(25, 1), 25.0);
        assert_eq!(fps(0, 0), 0.0, "unknown stays unknown");
        assert_eq!(load_fps(none, 23.976, none), 24000.0 / 1001.0, "the playlist's three decimals");
    }

    /// The bitstream's timing first, the playlist's FRAME-RATE where it states none, the container's
    /// or measured average last.
    #[test]
    fn the_frame_rate_comes_from_the_bitstream_then_the_playlist_then_the_average() {
        use super::{load_fps, AVRational};
        let r = |num, den| AVRational { num, den };
        let none = r(0, 0);
        assert_eq!(load_fps(r(25, 1), 50.0, r(50, 1)), 25.0, "the VUI timing wins");
        assert_eq!(load_fps(none, 30.0, r(25, 1)), 30.0, "FRAME-RATE fills the gap");
        assert_eq!(load_fps(none, 0.0, r(25, 1)), 25.0, "else the average");
        assert_eq!(load_fps(r(0, 1), 0.0, r(25, 1)), 25.0, "a zero VUI rate is no rate");
        assert_eq!(load_fps(none, 0.0, none), 0.0);
    }

    /// MSB-first bit writer for hand-built frame headers.
    #[derive(Default)]
    struct Writer {
        bytes: Vec<u8>,
        bits: usize,
    }

    impl Writer {
        fn put(&mut self, n: usize, v: u32) -> &mut Self {
            for i in (0..n).rev() {
                if self.bits % 8 == 0 {
                    self.bytes.push(0);
                }
                let bit = ((v >> i) & 1) as u8;
                *self.bytes.last_mut().unwrap() |= bit << (7 - self.bits % 8);
                self.bits += 1;
            }
            self
        }
    }

    /// An independent 5.1 E-AC-3 substream 0 header up to `addbsi`, with optional mixing and
    /// informational metadata, carrying `joc` in `flag_ec3_extension_type_a` when `addbsi` is set.
    fn frame(mixing: bool, info: bool, addbsi: Option<bool>) -> Vec<u8> {
        let mut w = Writer::default();
        w.put(16, 0x0B77).put(2, 0).put(3, 0).put(11, 767).put(2, 0).put(2, 3); // 48 kHz, 6 blocks
        w.put(3, 7).put(1, 1).put(5, 16); // 3/2 + LFE, bsid 16
        w.put(5, 27).put(1, 1).put(8, 0xAA); // dialnorm, compr
        w.put(1, mixing as u32);
        if mixing {
            w.put(2, 1).put(6, 0b100_100).put(6, 0b101_101); // dmixmod, centre and surround levels
            w.put(1, 1).put(5, 10); // lfemixlevcod
            w.put(1, 1).put(6, 33); // pgmscl
            w.put(1, 0); // extpgmscl
            w.put(2, 3).put(5, 1).put(24, 0xABCDEF); // mixdef 3: (1 + 2) * 8 bits
            w.put(1, 1).put(1, 1).put(5, 3).put(1, 0).put(1, 1).put(5, 4).put(1, 0).put(1, 0).put(1, 0); // frmmixcfginfoe, per block
        }
        w.put(1, info as u32);
        if info {
            w.put(5, 0b000_11).put(2, 0).put(1, 1).put(8, 0x5A).put(1, 1); // dsurexmod, audprodi, sourcefscod
        }
        match addbsi {
            None => {
                w.put(1, 0);
            }
            Some(joc) => {
                w.put(1, 1).put(6, 1).put(7, 0).put(1, joc as u32).put(8, 16);
            }
        }
        w.put(8, 0);
        w.bytes
    }

    #[test]
    fn the_joc_flag_in_addbsi_is_atmos_wherever_the_metadata_puts_it() {
        for (mixing, info) in [(false, false), (true, false), (false, true), (true, true)] {
            assert!(eac3_joc(&frame(mixing, info, Some(true))), "mixing={mixing} info={info}");
            assert!(!eac3_joc(&frame(mixing, info, Some(false))), "mixing={mixing} info={info}: flag clear");
            assert!(!eac3_joc(&frame(mixing, info, None)), "mixing={mixing} info={info}: no addbsi");
        }
    }

    #[test]
    fn anything_but_an_independent_eac3_substream_zero_is_no_atmos() {
        let joc = frame(true, true, Some(true));
        assert!(eac3_joc(&joc));
        let mut reserved = joc.clone();
        reserved[2] |= 0b1100_0000; // strmtyp 3
        assert!(!eac3_joc(&reserved));
        let mut substream = joc.clone();
        substream[2] |= 0b0000_1000; // substreamid 1
        assert!(!eac3_joc(&substream));
        let mut ac3 = joc.clone();
        ac3[5] = (ac3[5] & 0b0000_0111) | (8 << 3); // bsid is byte 5's top five bits
        assert!(!eac3_joc(&ac3), "AC-3 has no JOC");
        assert!(!eac3_joc(&joc[..joc.len() / 2]), "a frame that ends early");
        assert!(!eac3_joc(&[0x0B, 0x78, 0, 0, 0, 0, 0, 0]), "no syncword");
    }
}
