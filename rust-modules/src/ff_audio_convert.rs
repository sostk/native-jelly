//! Audio the television cannot decode — TrueHD, FLAC, ALAC, Vorbis, LPCM — decoded here with the
//! bundled libavcodec and re-encoded to AC-3, which every webOS decoder plays. A track in one of
//! those formats (`devcaps::CONVERTED_AUDIO_CODECS`) then direct-plays: the server sends the file's
//! own bytes and converts nothing. The idea is SchulzCode/WebOS-Jellyfin-Native's (0BSD).
//!
//! **Output.** Mono, stereo or 5.1 AC-3 at the source's own rate when AC-3 takes it (48, 44.1 and
//! 32 kHz), else resampled by libswresample to the next of those up or to 48 kHz
//! (`route::audio_output::ac3_rate`; without libswresample such a track is refused): 640 kb/s for 5.1, 256 kb/s
//! for stereo, 192 kb/s for mono. 7.1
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


/// What the converter does for one playback, decided by the engine for the track
/// (`route::audio_output::audio_plan`) and handed to the demux thread with it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConvertPlan {
    /// Convert the track although its codec is not one converted by default: DTS, which the TV or a
    /// receiver would otherwise take, decoded by FFmpeg's dca for a DTS row's PCM and encoder routes.
    pub(crate) force: bool,
    /// Decode to PCM for the audio bypass (`player::bypass`, multichannel PCM through the app's own
    /// LG audiosink) instead of encoding AC-3.
    pub(crate) bypass_pcm: bool,
    /// Decode to PCM for the TV's own PCM input instead (`route::audio_output::tv_pcm`), interleaved
    /// at `bits`.
    pub(crate) tv_pcm: bool,
    /// The width of that PCM: 16, 24 (packed) or 32 bits, which the Load declares as `S16LE`,
    /// `S24LE` or `S32LE` ([`tv_pcm_bits`]).
    pub(crate) bits: u32,
    /// The rate PCM goes out at (`route::audio_output::gst_lpcm`, `tv_pcm`): the converter
    /// resamples to it when it is not the source's. 0 keeps the source's.
    pub(crate) rate: u32,
    /// The channels PCM goes out with: fewer than the track's layout fills means a downmix
    /// (stereo, or 7.1 into 5.1). 0 keeps the layout's.
    pub(crate) channels: u32,
    /// Encode E-AC-3 rather than AC-3 (Convert to E-AC-3).
    pub(crate) eac3: bool,
}

/// The PCM the converter opened for the bypass ([`ConvertPlan::bypass_pcm`]) gives: rate (Hz) and
/// channels, 0 before one opened.
pub(crate) static PCM_RATE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub(crate) static PCM_CHANNELS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The width PCM handed to the TV keeps for a source codec: 16 bits for 8- and 16-bit PCM, 24 for
/// 24-bit, 32 for 32-bit and floating point; 24 for a coded track (TrueHD, DTS, FLAC, ALAC), which
/// carries up to 24 bits.
pub(crate) fn tv_pcm_bits(codec: &str) -> u32 {
    let codec = codec.to_ascii_lowercase();
    if !codec.starts_with("pcm") || codec.contains("s24") || codec.contains("u24") {
        24
    } else if codec.contains("s32") || codec.contains("u32") || codec.contains("f32") || codec.contains("f64") || codec.contains("s64") {
        32
    } else {
        16
    }
}

/// A triangular-PDF dither step in [-1, 1) of one 16-bit LSB, from a small LCG.
fn uniform(seed: &mut u32) -> f64 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    f64::from(*seed >> 8) / f64::from(1u32 << 24)
}

/// One chunk as interleaved little-endian PCM of `bits`: 16 (TPDF-dithered when `dither`, for
/// samples the app changed), 24 packed in three bytes, or 32.
pub(super) fn interleave_bits(planes: &[Vec<f32>], bits: u32, dither: bool, seed: &mut u32, out: &mut Vec<u8>) {
    let n = planes.first().map_or(0, Vec::len);
    out.clear();
    match bits {
        32 => interleave_s32(planes, out),
        24 => {
            out.reserve(n * planes.len() * 3);
            for i in 0..n {
                for plane in planes {
                    let v = (f64::from(plane[i]) * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
                    out.extend_from_slice(&v.to_le_bytes()[..3]);
                }
            }
        }
        _ => {
            out.reserve(n * planes.len() * 2);
            for i in 0..n {
                for plane in planes {
                    let noise = if dither { uniform(seed) - uniform(seed) } else { 0.0 };
                    let v = (f64::from(plane[i]) * 32_768.0 + noise).round().clamp(-32_768.0, 32_767.0) as i16;
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
    }
}

/// One PCM chunk for the bypass: 32 ms, as the carrier's.
const PCM_CHUNK_MS: i32 = 32;

/// The mix for PCM out (the bypass's or the TV's input) at `target` channels, 0 for the layout's own
/// width: the layouts the outputs take as they are ([`plan_pcm`]), any other placed into them
/// ([`plan_pad`]), and a downmix where the output takes fewer ([`plan_downmix`], [`plan_mix`]).
pub(super) fn plan_pcm_out(order: c_int, channels: i32, mask: u64, target: usize) -> Option<Mix> {
    let mask = pcm_mask(order, channels, mask)?;
    let natural = plan_pcm(ORDER_NATIVE, channels, mask).or_else(|| plan_pad(ORDER_NATIVE, channels, mask))?;
    Some(within_full_scale(match target {
        2 if natural.out_channels > 2 => plan_downmix(ORDER_NATIVE, channels, mask)?,
        6 if natural.out_channels > 6 => plan_mix(ORDER_NATIVE, channels, mask)?,
        _ => natural,
    }))
}

/// `mix` with every gain divided by the largest sum of gains into one output channel, when that is
/// over 1, so that full-scale sources cannot clip an integer output: what libswresample does by
/// default there (FFmpeg 9.0.2, `libswresample/rematrix.c`: `auto_matrix`'s `maxval` of 1.0,
/// applied at the end of `build_matrix`).
fn within_full_scale(mut mix: Mix) -> Mix {
    let mut sums = vec![0.0f32; mix.out_channels];
    for &(out, gain) in mix.routes.iter().flatten() {
        sums[out] += gain.abs();
    }
    let most = sums.into_iter().fold(0.0, f32::max);
    if most > 1.0 {
        for (_, gain) in mix.routes.iter_mut().flatten() {
            *gain /= most;
        }
    }
    mix
}

/// The channel mask a PCM source's layout stands for. A track that names no layout (Matroska PCM)
/// takes FFmpeg's default for its count (`av_channel_layout_default`: 2.1, 4.0, 5.0, 6.1 where the
/// count is not a layout of its own), logged as the inference it is.
fn pcm_mask(order: c_int, channels: i32, mask: u64) -> Option<u64> {
    match order {
        ORDER_NATIVE if mask.count_ones() as i32 == channels => Some(mask),
        ORDER_UNSPEC => default_mask(channels).or_else(|| {
            let m = match channels {
                3 => FL | FR | LFE,
                4 => FL | FR | FC | BC,
                5 => FL | FR | FC | BL | BR,
                7 => FL | FR | FC | LFE | BC | SL | SR,
                _ => return None,
            };
            crate::player::log(&format!("ff: audio convert: {channels} ch with no layout, taken as {m:#x}"));
            Some(m)
        }),
        _ => None,
    }
}

/// The identity route for PCM to the bypass: every source channel to itself, in source order, for
/// the layouts LG's audiosink takes (stereo, 5.1 and 7.1, as Kodi's xbmc/xbmc#30556 sends them). The
/// sink is told 5.1 or 7.1 by the count, so six or eight channels at other positions (6.0,
/// 7.1(wide)) are not for here.
pub(super) fn plan_pcm(order: c_int, channels: i32, mask: u64) -> Option<Mix> {
    let mask = match order {
        ORDER_NATIVE if mask.count_ones() as i32 == channels => mask,
        ORDER_UNSPEC => default_mask(channels)?,
        _ => return None,
    };
    let out_name = match (channels, mask) {
        (2, _) => "stereo",
        (6, OUT_5_1 | BACK_5_1) => "5.1",
        (8, OUT_7_1) => "7.1",
        _ => return None,
    };
    let routes = (0..channels as usize).map(|c| vec![(c, 1.0)]).collect();
    Some(Mix { out_channels: channels as usize, out_mask: mask, out_name, routes })
}

/// PCM for the bypass in a layout LG's audiosink does not take (1, 3, 4, 5 or 7 channels, or six or
/// eight at other positions than 5.1's and 7.1's), placed
/// by position into stereo, 5.1 or 7.1 with the missing channels silent (`route::audio_output::pcm_channels`):
/// mono on both sides, a back centre on both backs at -3 dB.
pub(super) fn plan_pad(order: c_int, channels: i32, mask: u64) -> Option<Mix> {
    let mask = pcm_mask(order, channels, mask)?;
    if mask & !(FL | FR | FC | LFE | BL | BR | FLC | FRC | BC | SL | SR) != 0 {
        return None;
    }
    if channels == 1 {
        return Some(Mix { out_channels: 2, out_mask: FL | FR, out_name: "stereo", routes: vec![vec![(0, 1.0), (1, 1.0)]] });
    }
    // The channels the declaration names (`route::audio_output::pcm_channels`, the one place that decides):
    // 7.1 for seven channels, whatever pairs they hold; else 5.1, every surround to the one pair.
    let wide = crate::route::audio_output::pcm_channels(channels as u32) == Some(8);
    let (out_channels, out_mask, out_name) = if wide { (8, OUT_7_1, "7.1") } else { (6, OUT_5_1, "5.1") };
    const H: f32 = std::f32::consts::FRAC_1_SQRT_2;
    // Native order of the output: FL FR FC LFE, then BL BR SL SR for 7.1, SL SR for 5.1.
    let (sl, sr, bl, br) = if wide { (6, 7, 4, 5) } else { (4, 5, 4, 5) };
    let routes = (0..64)
        .map(|bit| 1u64 << bit)
        .filter(|b| mask & b != 0)
        .map(|b| match b {
            FL | FLC => vec![(0, 1.0)],
            FR | FRC => vec![(1, 1.0)],
            FC => vec![(2, 1.0)],
            LFE => vec![(3, 1.0)],
            SL => vec![(sl, 1.0)],
            SR => vec![(sr, 1.0)],
            BL => vec![(bl, 1.0)],
            BR => vec![(br, 1.0)],
            BC => vec![(bl, H), (br, H)],
            _ => vec![],
        })
        .collect();
    Some(Mix { out_channels, out_mask, out_name, routes })
}

/// A stereo downmix for PCM to a receiver that takes two channels: each front to its side, the
/// centre and the surrounds into both at -3 dB (a back centre at -6 dB to each), the LFE left out;
/// [`plan_pcm_out`] keeps the sum within full scale. Mono goes to both sides as it is.
pub(super) fn plan_downmix(order: c_int, channels: i32, mask: u64) -> Option<Mix> {
    let mask = match order {
        ORDER_NATIVE if mask.count_ones() as i32 == channels => mask,
        ORDER_UNSPEC => default_mask(channels)?,
        _ => return None,
    };
    if mask & !(FL | FR | FC | LFE | BL | BR | FLC | FRC | BC | SL | SR) != 0 {
        return None;
    }
    if mask == FC {
        return Some(Mix { out_channels: 2, out_mask: FL | FR, out_name: "stereo", routes: vec![vec![(0, 1.0), (1, 1.0)]] });
    }
    const H: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let routes = (0..64)
        .map(|bit| 1u64 << bit)
        .filter(|b| mask & b != 0)
        .map(|b| match b {
            FL | FLC => vec![(0, 1.0)],
            FR | FRC => vec![(1, 1.0)],
            FC => vec![(0, H), (1, H)],
            SL | BL => vec![(0, H)],
            SR | BR => vec![(1, H)],
            BC => vec![(0, 0.5), (1, 0.5)],
            _ => vec![],
        })
        .collect();
    Some(Mix { out_channels: 2, out_mask: FL | FR, out_name: "stereo", routes })
}

/// libswresample between two rates at the parameters measured for this route (64-tap filter,
/// phase shift 14, cutoff 0.95), planar float in and out, the channels unchanged.
pub(super) struct Resampler {
    swr: *mut SwrContext,
    channels: usize,
}

impl Resampler {
    pub(super) unsafe fn new(channels: usize, mask: u64, in_rate: i32, out_rate: i32) -> Result<Self, String> {
        if !super::swresample_ready() {
            return Err("no resampler (libswresample did not load)".into());
        }
        let layout = AVChannelLayout { order: ORDER_NATIVE, nb_channels: channels as c_int, u_mask: mask, opaque: std::ptr::null_mut() };
        let mut swr: *mut SwrContext = std::ptr::null_mut();
        if swr_alloc_set_opts2(&mut swr, &layout, fmt::FLTP, out_rate, &layout, fmt::FLTP, in_rate, 0, std::ptr::null_mut()) < 0 || swr.is_null() {
            return Err("the resampler would not allocate".into());
        }
        av_opt_set_int(swr as *mut c_void, b"filter_size\0".as_ptr() as *const c_char, 64, 0);
        av_opt_set_int(swr as *mut c_void, b"phase_shift\0".as_ptr() as *const c_char, 14, 0);
        av_opt_set_double(swr as *mut c_void, b"cutoff\0".as_ptr() as *const c_char, 0.95, 0);
        if swr_init(swr) < 0 {
            swr_free(&mut swr);
            return Err("the resampler would not open".into());
        }
        Ok(Self { swr, channels })
    }

    /// Resample one chunk; the output can be a few samples shorter or longer than the rate ratio
    /// says while the filter fills.
    pub(super) unsafe fn run(&mut self, planes: &[Vec<f32>]) -> Vec<Vec<f32>> {
        let n = planes.first().map_or(0, Vec::len) as c_int;
        let cap = swr_get_out_samples(self.swr, n).max(0) as usize + 16;
        let mut out: Vec<Vec<f32>> = (0..self.channels).map(|_| vec![0.0; cap]).collect();
        let outp: Vec<*mut u8> = out.iter_mut().map(|v| v.as_mut_ptr() as *mut u8).collect();
        let inp: Vec<*const u8> = planes.iter().map(|v| v.as_ptr() as *const u8).collect();
        let got = swr_convert(self.swr, outp.as_ptr(), cap as c_int, inp.as_ptr(), n).max(0) as usize;
        for v in &mut out {
            v.truncate(got);
        }
        out
    }

    /// A seek: drop the filter's history so the next chunk starts clean.
    pub(super) unsafe fn reset(&mut self) {
        swr_init(self.swr);
    }
}

impl Drop for Resampler {
    fn drop(&mut self) {
        unsafe { swr_free(&mut self.swr) };
    }
}

/// One chunk of samples as interleaved signed 32-bit little-endian (`S32LE`), the sink's PCM
/// format: a 16- or 24-bit source is carried exactly.
pub(super) fn interleave_s32(planes: &[Vec<f32>], out: &mut Vec<u8>) {
    let n = planes.first().map_or(0, Vec::len);
    out.clear();
    out.reserve(n * planes.len() * 4);
    for i in 0..n {
        for plane in planes {
            let v = (f64::from(plane[i]) * 2_147_483_648.0).round().clamp(-2_147_483_648.0, 2_147_483_647.0) as i32;
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
}

/// How far a packet's timestamp may stray from the sample count before the count is re-anchored.
pub(super) const REANCHOR_NS: i64 = 100_000_000;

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
/// `AV_CH_LAYOUT_5POINT1_BACK` and `AV_CH_LAYOUT_7POINT1`.
const BACK_5_1: u64 = FL | FR | FC | LFE | BL | BR;
const OUT_7_1: u64 = OUT_5_1 | BL | BR;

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
        8 => Some(OUT_7_1),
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
/// The E-AC-3 bit rate for an output width at `rate`. 5.1 follows Settings → E-AC-3 bitrate:
/// 2048 kb/s in three-block frames of 768 samples (`standard` false), or 1024 kb/s in the
/// standard six-block frames every decoder takes; each within the encoder's ceiling for its frame
/// at that rate (2048 words), or a rate a hair over it falls back to shorter frames. Stereo
/// 384 kb/s, mono 192, both six-block.
pub(super) fn eac3_bitrate(channels: usize, rate: i32, standard: bool) -> i64 {
    let (wanted, frame_samples) = match channels {
        1 => (192_000, 1536),
        2 => (384_000, 1536),
        _ if standard => (1_024_000, 1536),
        _ => (2_048_000, 768),
    };
    wanted.min(2048 * i64::from(rate) / frame_samples * 16)
}

pub(super) fn ac3_bitrate(channels: usize) -> i64 {
    match channels {
        1 => 192_000,
        2 => 256_000,
        _ => 640_000,
    }
}

/// Should the demuxer convert the selected track? `declared` is the codec the route carries, which
/// the Load declared as AC-3 (`player::engine::load_audio_codec`).
pub(super) fn wants_conversion(declared: &str, plan: &ConvertPlan) -> bool {
    if plan.force {
        return true;
    }
    let id = nj_platform::devcaps::audio_codec_id(declared);
    nj_platform::devcaps::CONVERTED_AUDIO_CODECS.split(',').any(|c| c == id)
}

#[inline]
unsafe fn peek_i32(base: *const c_void, off: usize) -> i32 {
    *((base as *const u8).add(off) as *const i32)
}

#[inline]
unsafe fn frame_plane(frame: *const c_void, i: usize) -> *mut u8 {
    *((frame as *const u8).add(OFF_FRAME_DATA + i * std::mem::size_of::<*mut u8>()) as *const *mut u8)
}

/// The rate an encoder route sends at, for a track at `rate` Hz: E-AC-3 always 48 kHz; AC-3 the
/// track's rate fitted to the encoder's (`route::audio_output::ac3_rate`: 32, 44.1 or 48 kHz).
fn encoder_rate(eac3: bool, rate: u32) -> u32 {
    if eac3 { 48_000 } else { crate::route::audio_output::ac3_rate(rate) }
}

/// The decoder, the AC-3 encoder and the mix between them, for one opened track.
pub(super) struct Converter {
    dec: *mut AVCodecContext,
    enc: *mut AVCodecContext,
    dec_frame: *mut c_void,
    enc_frame: *mut c_void,
    pkt: *mut AVPacket,
    mix: Mix,
    fifo: Fifo,
    frame_size: usize,
    rate: i32,
    in_channels: i32,
    /// Packets the decoder rejected, for one log line per run of them.
    bad_packets: u32,
    /// "TRUEHD 8ch -> AC3 5.1 640k", for the log.
    pub desc: String,
    /// Decode to PCM for the audio bypass ([`ConvertPlan::bypass_pcm`]): no AC-3 encoder.
    pcm: bool,
    /// The resampler, when the output runs at another rate than the source's: PCM's
    /// [`ConvertPlan::rate`], AC-3's rate fitted to the encoder's (`route::audio_output::ac3_rate`).
    resampler: Option<Resampler>,
    /// The output rate, and the output-rate samples the resampler has made (`fifo` holds the
    /// source-rate ones it takes them from, a chunk of `chunk` samples at a time).
    out_rate: i32,
    resampled: Fifo,
    chunk: usize,
    /// PCM for the TV's own input ([`ConvertPlan::tv_pcm`]): its width, whether to dither 16 bits (the
    /// samples were resampled or mixed), and the dither's generator state.
    tv: bool,
    bits: u32,
    dither: bool,
    seed: u32,
    /// What goes out, by the Info card's name: "PCM", "AC-3" or "E-AC-3".
    out_codec: &'static str,
}

// The contexts are only ever touched by the demux thread that owns the Converter.
unsafe impl Send for Converter {}

impl Converter {
    /// Open a converter for the stream `cp` describes, as `plan` says, or say why not.
    pub(super) unsafe fn open(cp: *const AVCodecParameters, plan: &ConvertPlan) -> Result<Converter, String> {
        let name = std::ffi::CStr::from_ptr(avcodec_get_name((*cp).codec_id)).to_string_lossy().into_owned();
        let rate = (*cp).sample_rate;
        let tv = plan.tv_pcm;
        // PCM out (the bypass's or the TV's): no encoder, the route's rate and channels.
        let pcm = tv || plan.bypass_pcm;
        if rate <= 0 {
            return Err(format!("{name} states no sample rate"));
        }
        // The output rate: PCM's from the route, AC-3's the source's fitted to the encoder's.
        let out_rate = if pcm {
            match plan.rate as i32 {
                0 => rate,
                target => target,
            }
        } else {
            encoder_rate(plan.eac3, rate as u32) as i32
        };
        let layout = &(*cp).ch_layout;
        let target_channels = plan.channels as usize;
        let planned = if pcm {
            plan_pcm_out(layout.order, layout.nb_channels, layout.u_mask, target_channels)
        } else {
            plan_mix(layout.order, layout.nb_channels, layout.u_mask)
        };
        let Some(mix) = planned else {
            return Err(format!(
                "{name} layout order={} channels={} mask={:#x} has no {} route",
                layout.order, layout.nb_channels, layout.u_mask, if pcm { "PCM bypass" } else { "AC-3" }
            ));
        };
        let codec = avcodec_find_decoder((*cp).codec_id);
        if codec.is_null() {
            return Err(format!("no {name} decoder in this build"));
        }
        let mut c = Converter {
            dec: avcodec_alloc_context3(codec),
            enc: std::ptr::null_mut(),
            dec_frame: av_frame_alloc(),
            enc_frame: av_frame_alloc(),
            pkt: av_packet_alloc(),
            fifo: Fifo::new(mix.out_channels, rate),
            resampled: Fifo::new(mix.out_channels, out_rate),
            out_rate,
            chunk: (rate * PCM_CHUNK_MS / 1000).max(1) as usize,
            tv,
            bits: plan.bits,
            dither: false,
            seed: 0x2545_f491,
            out_codec: "PCM",
            frame_size: 0,
            rate,
            in_channels: layout.nb_channels,
            bad_packets: 0,
            desc: String::new(),
            pcm,
            mix,
            resampler: None,
        };
        if c.dec.is_null() || c.dec_frame.is_null() || c.enc_frame.is_null() || c.pkt.is_null() {
            return Err("allocation failed".into());
        }
        if avcodec_parameters_to_context(c.dec, cp) < 0 || avcodec_open2(c.dec, codec, std::ptr::null_mut()) < 0 {
            return Err(format!("{name} decoder would not open"));
        }
        if out_rate != rate {
            c.resampler = Some(Resampler::new(c.mix.out_channels, c.mix.out_mask, rate, out_rate)?);
        }
        if tv {
            c.frame_size = (out_rate * PCM_CHUNK_MS / 1000).max(1) as usize;
            let identity = c.mix.out_channels as i32 == c.in_channels
                && c.mix.routes.iter().enumerate().all(|(i, r)| *r == vec![(i, 1.0)]);
            c.dither = c.bits == 16 && (c.resampler.is_some() || !identity);
            c.desc = format!(
                "{} {}ch {rate} Hz -> PCM S{}LE {}ch {out_rate} Hz{} (the TV's PCM input)",
                name.to_uppercase(),
                c.in_channels,
                c.bits,
                c.mix.out_channels,
                if c.resampler.is_some() { ", libswresample" } else { "" }
            );
            return Ok(c);
        }
        if pcm {
            c.frame_size = (out_rate * PCM_CHUNK_MS / 1000).max(1) as usize;
            PCM_RATE.store(out_rate as u32, std::sync::atomic::Ordering::Release);
            PCM_CHANNELS.store(c.mix.out_channels as u32, std::sync::atomic::Ordering::Release);
            c.desc = format!(
                "{} {}ch {rate} Hz -> PCM S32LE {}ch {out_rate} Hz{} (audio bypass)",
                name.to_uppercase(),
                c.in_channels,
                c.mix.out_channels,
                if c.resampler.is_some() { ", libswresample" } else { "" }
            );
            return Ok(c);
        }
        let eac3 = plan.eac3;
        let (enc_name, label): (&[u8], &str) = if eac3 { (b"eac3\0", "E-AC-3") } else { (b"ac3\0", "AC-3") };
        let ac3 = avcodec_find_encoder_by_name(enc_name.as_ptr() as *const c_char);
        if ac3.is_null() {
            return Err(format!("no {label} encoder in this build"));
        }
        c.out_codec = if eac3 { "E-AC-3" } else { "AC-3" };
        c.enc = avcodec_alloc_context3(ac3);
        if c.enc.is_null() {
            return Err("allocation failed".into());
        }
        let standard = nj_platform::devcaps::eac3_rate() == nj_platform::devcaps::Eac3Rate::Standard;
        let bitrate = if eac3 { eac3_bitrate(c.mix.out_channels, out_rate, standard) } else { ac3_bitrate(c.mix.out_channels) };
        // Format, rate and layout go in through a library-allocated AVCodecParameters (its fields
        // are modelled and asserted; AVCodecContext's are not, and FFmpeg 9 has no `sample_fmt`
        // option): read the fresh context out, set the three, copy it back. The bit rate is an
        // ordinary option, set after, since the copy carries the parameters' own (zero) rate.
        let par = avcodec_parameters_alloc();
        if par.is_null() {
            return Err("allocation failed".into());
        }
        let copied = avcodec_parameters_from_context(par, c.enc) >= 0 && {
            (*par).format = fmt::FLTP;
            (*par).sample_rate = out_rate;
            (*par).ch_layout = AVChannelLayout {
                order: ORDER_NATIVE,
                nb_channels: c.mix.out_channels as c_int,
                u_mask: c.mix.out_mask,
                opaque: std::ptr::null_mut(),
            };
            avcodec_parameters_to_context(c.enc, par) >= 0
        };
        avcodec_parameters_free(&mut { par });
        if !copied {
            return Err(format!("{label} encoder parameters would not copy"));
        }
        let b = std::ffi::CString::new(bitrate.to_string()).unwrap();
        let r = av_opt_set(c.enc as *mut c_void, b"b\0".as_ptr() as *const c_char, b.as_ptr(), 0);
        if r < 0 {
            return Err(format!("{label} encoder refused b={bitrate} ({r})"));
        }
        let r = avcodec_open2(c.enc, ac3, std::ptr::null_mut());
        if r < 0 {
            return Err(format!("{label} encoder would not open ({r})"));
        }
        // Read the encoder's settings back through the library's own copy (sizes are its
        // problem): the rate, width, format and frame size it actually opened with.
        let par = avcodec_parameters_alloc();
        if par.is_null() {
            return Err("allocation failed".into());
        }
        let ok = avcodec_parameters_from_context(par, c.enc) >= 0
            && (*par).sample_rate == out_rate
            && (*par).ch_layout.nb_channels as usize == c.mix.out_channels
            && (*par).format == fmt::FLTP
            && (*par).frame_size > 0;
        let frame_size = (*par).frame_size;
        avcodec_parameters_free(&mut { par });
        if !ok {
            return Err(format!("{label} encoder self-check failed"));
        }
        c.frame_size = frame_size as usize;
        let f = c.enc_frame;
        poke_i32(f, OFF_FRAME_NB_SAMPLES, frame_size);
        poke_i32(f, OFF_FRAME_FORMAT, fmt::FLTP);
        poke_i32(f, OFF_FRAME_SAMPLE_RATE, out_rate);
        *((f as *mut u8).add(OFF_FRAME_CH_LAYOUT) as *mut AVChannelLayout) = AVChannelLayout {
            order: ORDER_NATIVE,
            nb_channels: c.mix.out_channels as c_int,
            u_mask: c.mix.out_mask,
            opaque: std::ptr::null_mut(),
        };
        if av_frame_get_buffer(f, 0) < 0 {
            return Err("AC-3 frame buffer allocation failed".into());
        }
        c.desc = format!(
            "{} {}ch -> {} {} {}k{}",
            name.to_uppercase(),
            c.in_channels,
            if eac3 { "EAC3" } else { "AC3" },
            c.mix.out_name,
            bitrate / 1000,
            if c.resampler.is_some() { format!(" ({rate} Hz -> {out_rate} Hz, libswresample)") } else { String::new() }
        );
        Ok(c)
    }

    /// What this converter sends: its codec, the mix's channels and the output rate.
    pub(super) fn output(&self) -> crate::player::AudioFormat {
        crate::player::AudioFormat {
            codec: self.out_codec.to_owned(),
            channels: self.mix.out_channels as u32,
            rate: self.out_rate as u32,
        }
    }

    /// Decode one demuxed packet and append the finished AC-3 frames to `out` as (content time ns,
    /// bytes). `pts_ns` is the packet's own timestamp. An undecodable packet is skipped; `Err` is
    /// a stream that changed shape mid-play, which the caller treats as unfeedable.
    pub(super) unsafe fn push(&mut self, pkt: *mut AVPacket, pts_ns: Option<i64>, out: &mut Vec<(i64, Vec<u8>)>) -> Result<(), String> {
        if avcodec_send_packet(self.dec, pkt) < 0 {
            self.bad_packets += 1;
            if self.bad_packets == 1 {
                crate::player::log("ff: audio convert: the decoder rejected a packet; skipping");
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
            let channels = peek_i32(f, OFF_FRAME_CH_LAYOUT + 4);
            if rate != self.rate || channels != self.in_channels {
                av_frame_unref(f);
                return Err(format!("source changed to {rate} Hz / {channels}ch mid-stream"));
            }
            // Only the packet's first frame carries its timestamp; the rest continue the count.
            let anchored = self.fifo.anchor(if first { pts_ns } else { None });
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
                if !mix_into(format, &planes, ch, samples, &self.mix, &mut self.fifo.chans) {
                    av_frame_unref(f);
                    return Err("decoded frame is shorter than it says".into());
                }
            }
            av_frame_unref(f);
            self.encode(out)?;
        }
        Ok(())
    }

    /// Move what `fifo` holds through the resampler into `resampled`, a chunk at a time; each
    /// chunk carries its source timestamp, so the output count stays anchored to it.
    unsafe fn resample(&mut self) {
        let Some(r) = self.resampler.as_mut() else { return };
        while let Some((pts, planes)) = self.fifo.pop(self.chunk) {
            let made = r.run(&planes);
            if made.first().is_none_or(Vec::is_empty) {
                continue; // the filter is still filling
            }
            if self.resampled.anchor(Some(pts)) {
                for (c, plane) in self.resampled.chans.iter_mut().zip(made) {
                    c.extend(plane);
                }
            }
        }
    }

    /// One output frame of `n` samples at the output rate, if there is one.
    fn take(&mut self, n: usize) -> Option<(i64, Vec<Vec<f32>>)> {
        if self.resampler.is_some() { self.resampled.pop(n) } else { self.fifo.pop(n) }
    }

    unsafe fn encode(&mut self, out: &mut Vec<(i64, Vec<u8>)>) -> Result<(), String> {
        self.resample();
        if self.pcm {
            while let Some((pts, planes)) = self.take(self.frame_size) {
                let mut bytes = Vec::new();
                if self.tv {
                    interleave_bits(&planes, self.bits, self.dither, &mut self.seed, &mut bytes);
                } else {
                    interleave_s32(&planes, &mut bytes);
                }
                out.push((pts, bytes));
            }
            return Ok(());
        }
        while let Some((pts, planes)) = self.take(self.frame_size) {
            let f = self.enc_frame;
            if av_frame_make_writable(f) < 0 {
                return Err("AC-3 frame not writable".into());
            }
            for (c, plane) in planes.iter().enumerate() {
                std::ptr::copy_nonoverlapping(plane.as_ptr(), frame_plane(f, c) as *mut f32, self.frame_size);
            }
            poke_i64(f, OFF_FRAME_PTS, (i128::from(pts) * i128::from(self.out_rate) / 1_000_000_000) as i64);
            if avcodec_send_frame(self.enc, f) < 0 {
                return Err("AC-3 encoder refused a frame".into());
            }
            while avcodec_receive_packet(self.enc, self.pkt) == 0 {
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
        self.fifo.reset();
        self.resampled.reset();
        if let Some(r) = self.resampler.as_mut() {
            r.reset();
        }
    }
}

impl Drop for Converter {
    fn drop(&mut self) {
        unsafe {
            av_packet_free(&mut self.pkt);
            av_frame_free(&mut self.enc_frame);
            av_frame_free(&mut self.dec_frame);
            if !self.enc.is_null() {
                avcodec_free_context(&mut self.enc);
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
