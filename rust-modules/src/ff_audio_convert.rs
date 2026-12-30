//! Audio the television cannot decode — TrueHD, FLAC, ALAC, Vorbis, LPCM — decoded here with the
//! bundled libavcodec and re-encoded to AC-3, which every webOS decoder plays. A track in one of
//! those formats (`devcaps::CONVERTED_AUDIO_CODECS`) then direct-plays: the server sends the file's
//! own bytes and converts nothing. The idea is SchulzCode/WebOS-Jellyfin-Native's (0BSD).
//!
//! **Output.** Mono, stereo or 5.1 AC-3 at the source's own rate (AC-3 takes 48, 44.1 and 32 kHz
//! only; any other rate is refused): 640 kb/s for 5.1, 256 kb/s for stereo, 192 kb/s for mono. 7.1
//! folds into 5.1 (each back channel joins its side channel at -3 dB). Measured on the webOS
//! 6.5.3 set, 2026-11-17: TrueHD 7.1 -> AC-3 5.1 costs ~14 % of one Cortex-A55 core, FLAC 5.1
//! ~4 %, at 10x and 32x real time.
//!
//! **Refusal is a route decision, not a silence.** A track this module cannot open (an unsupported
//! rate or channel layout, no decoder) is refused before the first audio access unit, through the
//! same `Shared::native_audio_header_refused` door an unfeedable Opus header uses: the open
//! recovery converts that audio on the server instead (`route::open_recovery`).
//!
//! **Timing.** Output time is counted in samples from an anchor: the first decoded audio after an
//! open or a seek takes its packet's timestamp, and every AC-3 frame after it is
//! `anchor + samples emitted / rate`. A packet that lands more than [`REANCHOR_NS`] away from that
//! count (a gap or overlap in the source) re-anchors on it and drops the partial frame in hand.
//!
//! The mixing, sample conversion and framing below are pure and host-tested; only [`Converter`]
//! touches FFmpeg.
use super::*;

/// The source rates AC-3 can carry.
const AC3_RATES: [i32; 3] = [48_000, 44_100, 32_000];

/// How far a packet's timestamp may stray from the sample count before the count is re-anchored.
pub(super) const REANCHOR_NS: i64 = 100_000_000;

/// `av_opt_set`'s `search_flags`: look in the object's children (where `dca`'s `core_only` lives).
const AV_OPT_SEARCH_CHILDREN: c_int = 1;

/// FFmpeg `dca` decoder option selecting the core stream instead of XLL/XBR/X96 extensions.
pub(super) const DTS_CORE_ONLY_OPT: &[u8] = b"core_only\0";

/// Consecutive packets rejected before the first decoded frame before giving up on the converter
/// (e.g. coreless DTS Express / LBR with `core_only=1`), so the demuxer sets
/// `native_audio_header_refused` and falls back to server transcoding instead of playing silent.
const MAX_INITIAL_BAD_PACKETS: u32 = 32;

fn initial_bad_packet_limit_reached(encoder_opened: bool, bad_packets: u32) -> bool {
    !encoder_opened && bad_packets >= MAX_INITIAL_BAD_PACKETS
}

// FFmpeg's `AV_CH_*` channel bits (libavutil/channel_layout.h), stable across majors.
const FL: u64 = 1 << 0;
const FR: u64 = 1 << 1;
const FC: u64 = 1 << 2;
const LFE: u64 = 1 << 3;
const BL: u64 = 1 << 4;
const BR: u64 = 1 << 5;
const FLC: u64 = 1 << 6;
const FRC: u64 = 1 << 7;
const BC: u64 = 1 << 8;
const SL: u64 = 1 << 9;
const SR: u64 = 1 << 10;
/// `AV_CH_LAYOUT_5POINT1` (side surrounds): the AC-3 output's 5.1, in native order FL FR FC LFE SL SR.
const OUT_5_1: u64 = FL | FR | FC | LFE | SL | SR;

/// `AVChannelOrder`: `AV_CHANNEL_ORDER_UNSPEC` and `AV_CHANNEL_ORDER_NATIVE`.
const ORDER_UNSPEC: c_int = 0;
const ORDER_NATIVE: c_int = 1;

/// `AVSampleFormat`, a plain sequential enum unchanged since FFmpeg 1.x.
mod fmt {
    pub const U8: i32 = 0;
    pub const S16: i32 = 1;
    pub const S32: i32 = 2;
    pub const FLT: i32 = 3;
    pub const DBL: i32 = 4;
    pub const U8P: i32 = 5;
    pub const S16P: i32 = 6;
    pub const S32P: i32 = 7;
    pub const FLTP: i32 = 8;
    pub const DBLP: i32 = 9;
    pub const S64: i32 = 10;
    pub const S64P: i32 = 11;
}

/// How each source channel reaches the AC-3 output.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Mix {
    /// Output channels: 1, 2 or 6.
    pub out_channels: usize,
    /// The output layout's mask, in the same bits.
    pub out_mask: u64,
    /// FFmpeg's name for the output layout, for the encoder's `ch_layout` option.
    pub out_name: &'static str,
    /// Per source channel, in source order: (output channel, gain).
    pub routes: Vec<Vec<(usize, f32)>>,
}

/// The default layout FFmpeg gives a channel count it was told nothing else about.
fn default_mask(channels: i32) -> Option<u64> {
    match channels {
        1 => Some(FC),
        2 => Some(FL | FR),
        6 => Some(OUT_5_1),
        8 => Some(OUT_5_1 | BL | BR),
        _ => None,
    }
}

/// The mix for a source layout: `order`/`channels`/`mask` as `AVChannelLayout` carries them.
/// `None` for a layout the AC-3 output cannot represent without losing a channel (heights, wides,
/// custom maps), and for more than 7.1.
pub(super) fn plan_mix(order: c_int, channels: i32, mask: u64) -> Option<Mix> {
    let mask = match order {
        ORDER_NATIVE if mask.count_ones() as i32 == channels => mask,
        ORDER_UNSPEC => default_mask(channels)?,
        _ => return None,
    };
    if channels < 1 || channels > nj_platform::devcaps::CONVERTED_AUDIO_MAX_CHANNELS as i32 {
        return None;
    }
    if mask & !(FL | FR | FC | LFE | BL | BR | FLC | FRC | BC | SL | SR) != 0 {
        return None;
    }
    if mask == FC {
        return Some(Mix { out_channels: 1, out_mask: FC, out_name: "mono", routes: vec![vec![(0, 1.0)]] });
    }
    if mask == FL | FR {
        return Some(Mix {
            out_channels: 2,
            out_mask: FL | FR,
            out_name: "stereo",
            routes: vec![vec![(0, 1.0)], vec![(1, 1.0)]],
        });
    }
    // Everything else becomes 5.1: fronts to fronts, every surround pair to the side pair.
    let target = |bit: u64| -> &'static [usize] {
        match bit {
            FL | FLC => &[0],
            FR | FRC => &[1],
            FC => &[2],
            LFE => &[3],
            SL | BL => &[4],
            SR | BR => &[5],
            BC => &[4, 5],
            _ => &[],
        }
    };
    let bits: Vec<u64> = (0..64).map(|i| 1u64 << i).filter(|b| mask & b != 0).collect();
    let mut sources = [0u32; 6];
    for b in &bits {
        for &o in target(*b) {
            sources[o] += 1;
        }
    }
    let routes = bits
        .iter()
        .map(|b| {
            let outs = target(*b);
            outs.iter()
                .map(|&o| {
                    // A channel shared out (the back centre) or joining another goes in at -3 dB, so
                    // two full-scale sources summed stay near full scale; the clamp catches the rest.
                    let gain = if outs.len() > 1 || sources[o] > 1 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
                    (o, gain)
                })
                .collect()
        })
        .collect();
    Some(Mix { out_channels: 6, out_mask: OUT_5_1, out_name: "5.1", routes })
}

/// Bytes per sample of a sample format, planar or not; `None` for one this module does not read.
pub(super) fn bytes_per_sample(format: i32) -> Option<usize> {
    match format {
        fmt::U8 | fmt::U8P => Some(1),
        fmt::S16 | fmt::S16P => Some(2),
        fmt::S32 | fmt::S32P | fmt::FLT | fmt::FLTP => Some(4),
        fmt::DBL | fmt::DBLP | fmt::S64 | fmt::S64P => Some(8),
        _ => None,
    }
}

fn is_planar(format: i32) -> bool {
    (fmt::U8P..=fmt::DBLP).contains(&format) || format == fmt::S64P
}

/// One sample as a float in [-1, 1].
fn sample(format: i32, b: &[u8]) -> f32 {
    match format {
        fmt::U8 | fmt::U8P => (f32::from(b[0]) - 128.0) / 128.0,
        fmt::S16 | fmt::S16P => f32::from(i16::from_ne_bytes([b[0], b[1]])) / 32_768.0,
        fmt::S32 | fmt::S32P => i32::from_ne_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
        fmt::FLT | fmt::FLTP => f32::from_ne_bytes([b[0], b[1], b[2], b[3]]),
        fmt::DBL | fmt::DBLP => f64::from_ne_bytes(b[..8].try_into().unwrap()) as f32,
        fmt::S64 | fmt::S64P => (i64::from_ne_bytes(b[..8].try_into().unwrap()) as f64 / 9_223_372_036_854_775_808.0) as f32,
        _ => 0.0,
    }
}

/// Convert `samples` frames of decoded audio (`planes` as the decoder left them: one plane per
/// channel when planar, else one interleaved plane) through `mix`, appending to `out`, one `Vec`
/// per output channel. False when the planes are shorter than the frame says.
pub(super) fn mix_into(format: i32, planes: &[&[u8]], channels: usize, samples: usize, mix: &Mix, out: &mut [Vec<f32>]) -> bool {
    let Some(bps) = bytes_per_sample(format) else { return false };
    let planar = is_planar(format);
    let need = if planar { samples * bps } else { samples * channels * bps };
    let wanted_planes = if planar { channels } else { 1 };
    if planes.len() < wanted_planes || planes[..wanted_planes].iter().any(|p| p.len() < need) || mix.routes.len() != channels {
        return false;
    }
    let base: Vec<usize> = out.iter().map(Vec::len).collect();
    for o in out.iter_mut() {
        o.resize(o.len() + samples, 0.0);
    }
    for (ch, routes) in mix.routes.iter().enumerate() {
        for i in 0..samples {
            let at = if planar { &planes[ch][i * bps..] } else { &planes[0][(i * channels + ch) * bps..] };
            let v = sample(format, at);
            for &(o, gain) in routes {
                out[o][base[o] + i] += v * gain;
            }
        }
    }
    for (o, start) in out.iter_mut().zip(base) {
        for v in &mut o[start..] {
            *v = v.clamp(-1.0, 1.0);
        }
    }
    true
}

/// Mixed samples waiting for a whole AC-3 frame, and the clock that stamps each frame.
#[derive(Debug)]
pub(super) struct Fifo {
    pub chans: Vec<Vec<f32>>,
    rate: i64,
    /// Content time of the first sample counted by `emitted`.
    base_ns: Option<i64>,
    /// Samples handed out since `base_ns`.
    emitted: i64,
}

impl Fifo {
    pub(super) fn new(channels: usize, rate: i32) -> Self {
        Self { chans: vec![Vec::new(); channels], rate: i64::from(rate), base_ns: None, emitted: 0 }
    }

    fn pending(&self) -> i64 {
        self.chans[0].len() as i64
    }

    fn at(&self, samples: i64) -> i64 {
        let base = self.base_ns.unwrap_or(0);
        base + (i128::from(samples) * 1_000_000_000 / i128::from(self.rate)) as i64
    }

    /// Before appending decoded audio whose packet said `pts_ns`. False while there is no anchor
    /// to count from yet (no timestamp seen since the reset): the caller drops that audio.
    pub(super) fn anchor(&mut self, pts_ns: Option<i64>) -> bool {
        match (self.base_ns, pts_ns) {
            (None, None) => false,
            (None, Some(pts)) => {
                self.base_ns = Some(pts);
                self.emitted = 0;
                true
            }
            (Some(_), None) => true,
            (Some(_), Some(pts)) => {
                let expected = self.at(self.emitted + self.pending());
                if (pts - expected).abs() > REANCHOR_NS {
                    for c in &mut self.chans {
                        c.clear();
                    }
                    self.base_ns = Some(pts);
                    self.emitted = 0;
                }
                true
            }
        }
    }

    /// Take one frame of `n` samples per channel, if there is one: its content time and samples.
    pub(super) fn pop(&mut self, n: usize) -> Option<(i64, Vec<Vec<f32>>)> {
        if n == 0 || self.chans[0].len() < n {
            return None;
        }
        let pts = self.at(self.emitted);
        self.emitted += n as i64;
        Some((pts, self.chans.iter_mut().map(|c| c.drain(..n).collect()).collect()))
    }

    /// Forget everything: a seek or a reopen.
    pub(super) fn reset(&mut self) {
        for c in &mut self.chans {
            c.clear();
        }
        self.base_ns = None;
        self.emitted = 0;
    }
}

/// The AC-3 bit rate for an output width.
pub(super) fn ac3_bitrate(channels: usize) -> i64 {
    match channels {
        1 => 192_000,
        2 => 256_000,
        _ => 640_000,
    }
}

#[inline]
unsafe fn peek_i32(base: *const c_void, off: usize) -> i32 {
    *((base as *const u8).add(off) as *const i32)
}

#[inline]
unsafe fn peek_u64(base: *const c_void, off: usize) -> u64 {
    *((base as *const u8).add(off) as *const u64)
}

#[inline]
unsafe fn frame_plane(frame: *const c_void, i: usize) -> *mut u8 {
    *((frame as *const u8).add(OFF_FRAME_DATA + i * std::mem::size_of::<*mut u8>()) as *const *mut u8)
}

/// The opened AC-3 encoder, mix, and framing state — created lazily from the first decoded frame
/// so decoders whose `core_only` output differs from `AVCodecParameters` (e.g. DTS-HD MA 7.1 at
/// 96 kHz decoding as a 5.1 / 48 kHz core) are configured from the real output shape.
struct Encoder {
    enc: *mut AVCodecContext,
    mix: Mix,
    fifo: Fifo,
    frame_size: usize,
    rate: i32,
    in_channels: i32,
}

/// The decoder, and the lazily opened AC-3 encoder + mix behind it, for one opened track.
pub(super) struct Converter {
    dec: *mut AVCodecContext,
    dec_frame: *mut c_void,
    enc_frame: *mut c_void,
    pkt: *mut AVPacket,
    encoder: Option<Encoder>,
    source_name: String,
    /// Packets the decoder rejected, for one log line per run of them.
    bad_packets: u32,
    /// "TRUEHD 8ch -> AC3 5.1 640k", once the first frame has decoded.
    pub desc: String,
}

// The contexts are only ever touched by the demux thread that owns the Converter.
unsafe impl Send for Converter {}

impl Converter {
    /// Open a converter decoder for the stream `cp` describes, or say why not. The AC-3 encoder and
    /// mix are opened on the first decoded frame so `core_only` DTS-HD tracks configure from the
    /// core's actual sample rate and channel layout rather than the container's extension metadata.
    pub(super) unsafe fn open(cp: *const AVCodecParameters) -> Result<Converter, String> {
        let name = std::ffi::CStr::from_ptr(avcodec_get_name((*cp).codec_id)).to_string_lossy().into_owned();
        let codec = avcodec_find_decoder((*cp).codec_id);
        if codec.is_null() {
            return Err(format!("no {name} decoder in this build"));
        }
        if avcodec_find_encoder_by_name(b"ac3\0".as_ptr() as *const c_char).is_null() {
            return Err("no AC-3 encoder in this build".into());
        }
        let c = Converter {
            dec: avcodec_alloc_context3(codec),
            dec_frame: av_frame_alloc(),
            enc_frame: av_frame_alloc(),
            pkt: av_packet_alloc(),
            encoder: None,
            bad_packets: 0,
            desc: format!("{} (pending first frame)", name.to_uppercase()),
            source_name: name,
        };
        if c.dec.is_null() || c.dec_frame.is_null() || c.enc_frame.is_null() || c.pkt.is_null() {
            return Err("allocation failed".into());
        }
        if c.source_name == "dts" {
            // Decode only the DTS core (skipping costly XLL/XBR/X96 extensions); best-effort.
            let rv = av_opt_set(
                c.dec as *mut c_void,
                DTS_CORE_ONLY_OPT.as_ptr() as *const c_char,
                b"1\0".as_ptr() as *const c_char,
                AV_OPT_SEARCH_CHILDREN,
            );
            crate::player::log(&format!(
                "ff: audio convert: dts core_only=1 {}",
                if rv >= 0 { "enabled" } else { "unavailable" }
            ));
        }
        if avcodec_parameters_to_context(c.dec, cp) < 0 || avcodec_open2(c.dec, codec, std::ptr::null_mut()) < 0 {
            return Err(format!("{} decoder would not open", c.source_name));
        }
        Ok(c)
    }

    unsafe fn open_encoder(&mut self, order: c_int, channels: i32, mask: u64, rate: i32) -> Result<(), String> {
        let name = self.source_name.as_str();
        if !AC3_RATES.contains(&rate) {
            return Err(format!("{name} at {rate} Hz: AC-3 carries 48, 44.1 and 32 kHz only"));
        }
        let Some(mix) = plan_mix(order, channels, mask) else {
            return Err(format!(
                "{name} layout order={order} channels={channels} mask={mask:#x} has no AC-3 mix"
            ));
        };
        let ac3 = avcodec_find_encoder_by_name(b"ac3\0".as_ptr() as *const c_char);
        if ac3.is_null() {
            return Err("no AC-3 encoder in this build".into());
        }
        let mut enc = avcodec_alloc_context3(ac3);
        if enc.is_null() {
            return Err("allocation failed".into());
        }
        let bitrate = ac3_bitrate(mix.out_channels);
        // Format, rate and layout go in through a library-allocated AVCodecParameters (its fields
        // are modelled and asserted; AVCodecContext's are not, and FFmpeg 9 has no `sample_fmt`
        // option): read the fresh context out, set the three, copy it back. The bit rate is an
        // ordinary option, set after, since the copy carries the parameters' own (zero) rate.
        let par = avcodec_parameters_alloc();
        if par.is_null() {
            avcodec_free_context(&mut enc);
            return Err("allocation failed".into());
        }
        let copied = avcodec_parameters_from_context(par, enc) >= 0 && {
            (*par).format = fmt::FLTP;
            (*par).sample_rate = rate;
            (*par).ch_layout = AVChannelLayout {
                order: ORDER_NATIVE,
                nb_channels: mix.out_channels as c_int,
                u_mask: mix.out_mask,
                opaque: std::ptr::null_mut(),
            };
            avcodec_parameters_to_context(enc, par) >= 0
        };
        avcodec_parameters_free(&mut { par });
        if !copied {
            avcodec_free_context(&mut enc);
            return Err("AC-3 encoder parameters would not copy".into());
        }
        let b = std::ffi::CString::new(bitrate.to_string()).unwrap();
        let r = av_opt_set(enc as *mut c_void, b"b\0".as_ptr() as *const c_char, b.as_ptr(), 0);
        if r < 0 {
            avcodec_free_context(&mut enc);
            return Err(format!("AC-3 encoder refused b={bitrate} ({r})"));
        }
        let r = avcodec_open2(enc, ac3, std::ptr::null_mut());
        if r < 0 {
            avcodec_free_context(&mut enc);
            return Err(format!("AC-3 encoder would not open ({r})"));
        }
        // Read the encoder's settings back through the library's own copy (sizes are its
        // problem): the rate, width, format and frame size it actually opened with.
        let par = avcodec_parameters_alloc();
        if par.is_null() {
            avcodec_free_context(&mut enc);
            return Err("allocation failed".into());
        }
        let ok = avcodec_parameters_from_context(par, enc) >= 0
            && (*par).sample_rate == rate
            && (*par).ch_layout.nb_channels as usize == mix.out_channels
            && (*par).format == fmt::FLTP
            && (*par).frame_size > 0;
        let frame_size = (*par).frame_size;
        avcodec_parameters_free(&mut { par });
        if !ok {
            avcodec_free_context(&mut enc);
            return Err("AC-3 encoder self-check failed".into());
        }
        let f = self.enc_frame;
        poke_i32(f, OFF_FRAME_NB_SAMPLES, frame_size);
        poke_i32(f, OFF_FRAME_FORMAT, fmt::FLTP);
        poke_i32(f, OFF_FRAME_SAMPLE_RATE, rate);
        *((f as *mut u8).add(OFF_FRAME_CH_LAYOUT) as *mut AVChannelLayout) = AVChannelLayout {
            order: ORDER_NATIVE,
            nb_channels: mix.out_channels as c_int,
            u_mask: mix.out_mask,
            opaque: std::ptr::null_mut(),
        };
        if av_frame_get_buffer(f, 0) < 0 {
            avcodec_free_context(&mut enc);
            return Err("AC-3 frame buffer allocation failed".into());
        }
        self.desc = format!(
            "{} {}ch -> AC3 {} {}k",
            self.source_name.to_uppercase(),
            channels,
            mix.out_name,
            bitrate / 1000
        );
        crate::player::log(&format!("ff: audio convert ready: {}", self.desc));
        let fifo = Fifo::new(mix.out_channels, rate);
        self.encoder = Some(Encoder {
            enc,
            mix,
            fifo,
            frame_size: frame_size as usize,
            rate,
            in_channels: channels,
        });
        Ok(())
    }

    /// Decode one demuxed packet and append the finished AC-3 frames to `out` as (content time ns,
    /// bytes). `pts_ns` is the packet's own timestamp. Occasional undecodable packets are skipped;
    /// `Err` is an unconvertible source, a persistent run of rejected packets before the first
    /// decoded frame (such as coreless DTS with `core_only=1`), or a stream that changed shape
    /// mid-play, which the caller treats as unfeedable.
    pub(super) unsafe fn push(&mut self, pkt: *mut AVPacket, pts_ns: Option<i64>, out: &mut Vec<(i64, Vec<u8>)>) -> Result<(), String> {
        if avcodec_send_packet(self.dec, pkt) < 0 {
            self.bad_packets = self.bad_packets.saturating_add(1);
            if self.bad_packets == 1 {
                crate::player::log("ff: audio convert: the decoder rejected a packet; skipping");
            }
            if initial_bad_packet_limit_reached(self.encoder.is_some(), self.bad_packets) {
                return Err(format!(
                    "{} decoder rejected {} consecutive packets before first frame",
                    self.source_name, self.bad_packets
                ));
            }
            return Ok(());
        }
        self.bad_packets = 0;
        let f = self.dec_frame;
        let mut first = true;
        while avcodec_receive_frame(self.dec, f) == 0 {
            let samples = peek_i32(f, OFF_FRAME_NB_SAMPLES).max(0) as usize;
            let format = peek_i32(f, OFF_FRAME_FORMAT);
            let rate = peek_i32(f, OFF_FRAME_SAMPLE_RATE);
            let order = peek_i32(f, OFF_FRAME_CH_LAYOUT);
            let channels = peek_i32(f, OFF_FRAME_CH_LAYOUT + 4);
            let mask = peek_u64(f, OFF_FRAME_CH_LAYOUT + 8);
            if self.encoder.is_none() {
                if let Err(e) = self.open_encoder(order, channels, mask, rate) {
                    av_frame_unref(f);
                    return Err(e);
                }
            }
            let st = self.encoder.as_mut().unwrap();
            if rate != st.rate || channels != st.in_channels {
                av_frame_unref(f);
                return Err(format!("source changed to {rate} Hz / {channels}ch mid-stream"));
            }
            // Only the packet's first frame carries its timestamp; the rest continue the count.
            let anchored = st.fifo.anchor(if first { pts_ns } else { None });
            first = false;
            if anchored {
                let Some(bps) = bytes_per_sample(format) else {
                    av_frame_unref(f);
                    return Err(format!("decoder sample format {format} is not one this converter reads"));
                };
                let ch = channels as usize;
                let (n_planes, len) = if is_planar(format) { (ch, samples * bps) } else { (1, samples * ch * bps) };
                let planes: Vec<&[u8]> = (0..n_planes)
                    .map(|i| {
                        let p = frame_plane(f, i);
                        if p.is_null() { &[][..] } else { std::slice::from_raw_parts(p, len) }
                    })
                    .collect();
                if !mix_into(format, &planes, ch, samples, &st.mix, &mut st.fifo.chans) {
                    av_frame_unref(f);
                    return Err("decoded frame is shorter than it says".into());
                }
            }
            av_frame_unref(f);
            self.encode(out)?;
        }
        Ok(())
    }

    unsafe fn encode(&mut self, out: &mut Vec<(i64, Vec<u8>)>) -> Result<(), String> {
        let Some(st) = self.encoder.as_mut() else { return Ok(()) };
        while let Some((pts, planes)) = st.fifo.pop(st.frame_size) {
            let f = self.enc_frame;
            if av_frame_make_writable(f) < 0 {
                return Err("AC-3 frame not writable".into());
            }
            for (c, plane) in planes.iter().enumerate() {
                std::ptr::copy_nonoverlapping(plane.as_ptr(), frame_plane(f, c) as *mut f32, st.frame_size);
            }
            poke_i64(f, OFF_FRAME_PTS, (i128::from(pts) * i128::from(st.rate) / 1_000_000_000) as i64);
            if avcodec_send_frame(st.enc, f) < 0 {
                return Err("AC-3 encoder refused a frame".into());
            }
            while avcodec_receive_packet(st.enc, self.pkt) == 0 {
                let p = self.pkt;
                if !(*p).data.is_null() && (*p).size > 0 {
                    out.push((pts, std::slice::from_raw_parts((*p).data, (*p).size as usize).to_vec()));
                }
                av_packet_unref(p);
            }
        }
        Ok(())
    }

    /// A seek: forget the decoder's state and the samples in hand; the next packet re-anchors.
    pub(super) unsafe fn reset(&mut self) {
        avcodec_flush_buffers(self.dec);
        self.bad_packets = 0;
        if let Some(st) = self.encoder.as_mut() {
            st.fifo.reset();
        }
    }
}

impl Drop for Converter {
    fn drop(&mut self) {
        unsafe {
            av_packet_free(&mut self.pkt);
            av_frame_free(&mut self.enc_frame);
            av_frame_free(&mut self.dec_frame);
            if let Some(mut st) = self.encoder.take() {
                if !st.enc.is_null() {
                    avcodec_free_context(&mut st.enc);
                }
            }
            if !self.dec.is_null() {
                avcodec_free_context(&mut self.dec);
            }
        }
    }
}

#[cfg(test)]
#[path = "ff_audio_convert_tests.rs"]
mod tests;
