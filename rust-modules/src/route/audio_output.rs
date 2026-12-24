//! The PCM and encoder rates and channels a route's audio goes out with, fitted to where the set
//! sends its sound and to the receiver's descriptors: what Settings → Audio output's routes
//! deliver on this output. `devcaps` says what the TV can do ([`nj_platform::devcaps::unmet`]);
//! this module chooses what a route sends there.

use crate::ff::audio_convert::{tv_pcm_bits, ConvertPlan};
use nj_platform::devcaps::{rates_of, sound_output, AudioRoute, AudioRow};

/// The output and track facts PCM's channels and rate are fitted to ([`gst_lpcm`], [`tv_pcm`]).
#[derive(Clone, Debug, Default)]
pub(crate) struct OutputFacts {
    /// Where the set sends its sound (`sound_output::latest`).
    pub(crate) output: sound_output::SoundOutput,
    /// Its link to the receiver: the receiver's descriptors.
    pub(crate) link: sound_output::Link,
    /// The track's channels, 0 when unknown.
    pub(crate) channels: u32,
    /// The track's sample rate in Hz, 0 when unknown.
    pub(crate) rate: u32,
    /// The rates more than two channels go out at over eARC ([`nj_platform::devcaps::earc_rates`]).
    pub(crate) earc_rates: Vec<u32>,
}

/// A route with what it delivers: channels, and the sample rate in Hz (0 when unknown).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pick {
    pub(crate) route: AudioRoute,
    pub(crate) channels: u32,
    pub(crate) rate: u32,
}

/// Does what `route` sends depend on the sound output (`engine::route_pick`, `engine::receiver_ready`)?
/// Such a start waits for a reading of it before the Load.
pub(crate) fn asks_output(route: AudioRoute) -> bool {
    match route {
        AudioRoute::GstPassthrough | AudioRoute::GstLpcm | AudioRoute::TvPcm | AudioRoute::Passthrough
            | AudioRoute::Liblxa | AudioRoute::LiblxaHbr => true,
        AudioRoute::DecodeOnTv | AudioRoute::ConvertEac3 | AudioRoute::ConvertAc3 | AudioRoute::ServerTranscode => false,
    }
}

/// PCM handed to the TV's decoder for `f`'s track: on the set's own speakers (`tv_speaker*`, WOW
/// Orchestra included) the track's channels fitted to 2, 6 or 8; to a receiver as many of those as
/// its PCM descriptors take (a downmix when fewer); elsewhere stereo. The rate fitted to the 32,
/// 44.1 and 48 kHz LG's PCM input names (`setPCMinfo` takes no other; higher rates resampled to
/// 48 kHz); 0 while unknown.
pub(crate) fn tv_pcm(f: &OutputFacts) -> Pick {
    let output = f.output.label();
    let channels = if output.starts_with("tv_speaker") {
        pcm_channels(f.channels).unwrap_or(2)
    } else if output.starts_with("external_arc") {
        fit(f.channels.max(1), &receiver_pcm_tiers(&f.link)).unwrap_or(2)
    } else {
        2
    };
    Pick { route: AudioRoute::TvPcm, channels, rate: ac3_rate(f.rate) }
}

/// Which of 2, 6 and 8 channels a receiver's PCM descriptors take (stereo for one with none).
fn receiver_pcm_tiers(link: &sound_output::Link) -> Vec<u32> {
    let most = match link.channels("PCM") { 0 => BASIC_PCM.0, most => most };
    [2, 6, 8].into_iter().filter(|c| *c <= u32::from(most)).collect()
}

/// The channels PCM goes out with: the track's when 2, 6 or 8, else the next of those up (the
/// missing channels silent, a mono track on both sides). `None` for an unknown or wider track.
pub(crate) fn pcm_channels(channels: u32) -> Option<u32> {
    if channels == 0 || channels > 8 {
        return None;
    }
    fit(channels, &[2, 6, 8])
}

/// PCM via GStreamer (GStreamer on the PCM row) for `f`'s track, as far as the output takes it: the track's rate on the set's
/// own mix (`tv_speaker*`, WOW Orchestra included; the set converts it); to an `external_arc`
/// receiver, the channels fitted to the 2, 6 or 8 its PCM descriptors take (a downmix when that is
/// fewer than the track's) and the rate to what they declare for that many (a receiver with none
/// takes stereo at 32, 44.1 and 48 kHz) and, past stereo, to the eARC rates. `None` elsewhere, or
/// for an unknown rate there.
pub(crate) fn gst_lpcm(f: &OutputFacts) -> Option<Pick> {
    let channels = pcm_channels(f.channels)?;
    let output = f.output.label();
    if output.starts_with("tv_speaker") {
        return Some(Pick { route: AudioRoute::GstLpcm, channels, rate: f.rate });
    }
    if !output.starts_with("external_arc") || f.rate == 0 {
        return None;
    }
    let tiers = receiver_pcm_tiers(&f.link);
    let rates = |channels: u32| rates_of(if f.link.channels("PCM") == 0 { BASIC_PCM.1 } else { f.link.rates("PCM", channels) });
    let mut channels = fit(f.channels, &tiers)?;
    let mut set = rates(channels);
    if channels > 2 {
        set.retain(|r| f.earc_rates.contains(r));
        // No multichannel rate left (none ticked): no multichannel over eARC, so stereo.
        if set.is_empty() {
            channels = 2;
            set = rates(2);
        }
    }
    let rate = fit(f.rate, &set)?;
    Some(Pick { route: AudioRoute::GstLpcm, channels, rate })
}

/// What PCM via GStreamer sends for `f`'s track: as [`gst_lpcm`] fits it, else at its own rate,
/// padded to 2, 6 or 8 channels.
pub(crate) fn gst_lpcm_pick(f: &OutputFacts) -> Pick {
    gst_lpcm(f).unwrap_or(Pick { route: AudioRoute::GstLpcm, channels: pcm_channels(f.channels).unwrap_or(f.channels), rate: f.rate })
}

/// GStreamer on the TrueHD, DTS and DTS-HD rows for `f`'s track: the bitstream as it is, or
/// PCM via GStreamer ([`gst_lpcm_pick`]) where the bitstream is known not to get through
/// ([`bitstream_goes`]).
pub(crate) fn gst_passthrough(row: AudioRow, f: &OutputFacts) -> Pick {
    if bitstream_goes(row, f) {
        return Pick { route: AudioRoute::GstPassthrough, channels: f.channels, rate: f.rate };
    }
    gst_lpcm_pick(f)
}

/// Can `row`'s bitstream go out on `f`'s output, as far as it can be told? Not on the set's own mix
/// (`tv_speaker*`, WOW Orchestra included), which has no use for one. To a receiver (`external_arc*`,
/// except a link read as plain ARC) it depends on the rate: the 8-channel carrier of TrueHD and
/// DTS-HD always runs at 192 kHz, which only the 48 kHz family matches; a DTS row's core has a
/// carrier at its own rate, so the owner's eARC rates decide, unless none is ticked (that says how
/// PCM goes, not that every rate is silent). An output or a rate that was not read passes.
fn bitstream_goes(row: AudioRow, f: &OutputFacts) -> bool {
    let output = f.output.label();
    if output.starts_with("tv_speaker") {
        return false;
    }
    if !output.starts_with("external_arc") || f.link.earc == Some(false) || f.rate == 0 {
        return true;
    }
    if row == AudioRow::Dts {
        return f.earc_rates.is_empty() || f.earc_rates.contains(&dts_core_rate(f.rate));
    }
    f.rate % 48_000 == 0
}

/// liblxa and liblxa + HBR Plugin (`chosen`) for `f`'s track on `row`: as chosen, or without liblxa
/// where LG is known not to pass our Dolby Digital Plus carrier through ([`dd_plus_passes`]): the DTS
/// core as Passthrough, TrueHD converted to AC-3.
pub(crate) fn liblxa(row: AudioRow, chosen: AudioRoute, f: &OutputFacts) -> Pick {
    let route = match row {
        _ if dd_plus_passes(chosen == AudioRoute::LiblxaHbr, f) => chosen,
        AudioRow::Truehd => AudioRoute::ConvertAc3,
        _ => AudioRoute::Passthrough,
    };
    Pick { route, channels: f.channels, rate: f.rate }
}

/// Does LG pass a 48 kHz Dolby Digital Plus title through on `f`'s output, as far as it can be told?
/// Only to an ARC receiver (`external_arc*`) that declares the format; the HBR Plugin's wider link is
/// eARC's. What was not read (the output, the eARC state, the receiver's formats) passes. The TV's
/// Digital Sound Output, which must be on Pass Through too, is not asked: its setting need not read
/// back as the mode in effect (`docs/audio-bypass.md`).
fn dd_plus_passes(hbr: bool, f: &OutputFacts) -> bool {
    if !f.output.is_known() {
        return true;
    }
    f.output.label().starts_with("external_arc")
        && !(hbr && f.link.earc == Some(false))
        && (f.link.sads.is_empty() || f.link.declares(sound_output::sad_names("eac3"), 1, 48_000))
}

/// The rate the core of a DTS track at `rate` Hz runs at, one of 32, 44.1 and 48 kHz: a 96 or
/// 88.2 kHz track is an extension over a core at half that. 48 kHz for an unknown or any other rate.
/// Every carrier of the core alone is set up for it: the Passthrough route's PCM, whose rates libpf
/// takes include these three, and the bypass's 2-channel carrier at four times it.
pub(crate) fn dts_core_rate(rate: u32) -> u32 {
    match rate {
        32_000 | 44_100 => rate,
        88_200 => 44_100,
        _ => 48_000,
    }
}

/// The rates the AC-3 encoder takes.
pub(crate) const AC3_RATES: [u32; 3] = [32_000, 44_100, 48_000];

/// The rate the AC-3 encoder runs at for a track at `rate` Hz: [`fit`] to [`AC3_RATES`] (0 stays 0).
pub(crate) fn ac3_rate(rate: u32) -> u32 {
    if rate == 0 { 0 } else { fit(rate, &AC3_RATES).unwrap_or(48_000) }
}

/// A receiver with no PCM descriptor takes this much (CTA-861: every HDMI sink must): stereo at
/// 32, 44.1 and 48 kHz, as rate bits.
const BASIC_PCM: (u8, u8) = (2, 0b111);

/// `value` fitted to `set`: itself when in it, else the next higher entry, else the highest.
/// `None` for an empty set.
pub(crate) fn fit(value: u32, set: &[u32]) -> Option<u32> {
    if set.contains(&value) {
        return Some(value);
    }
    set.iter().copied().filter(|v| *v > value).min().or_else(|| set.iter().copied().max())
}

/// Settings → Audio output's row for a track, from its format (`devcaps::AUDIO_FORMATS`; `dts_hd`:
/// its profile is a DTS-HD one): a format the converter decodes has its row only where the
/// converter takes this track (`converted`), one the pipeline takes as it is only where it is not
/// converted. `None` for a format with no row (Dolby, AAC, Opus, MLP, Vorbis) or audio the app
/// does not take.
pub(crate) fn audio_row(codec: &str, converted: bool, dts_hd: bool) -> Option<AudioRow> {
    let format = nj_platform::devcaps::audio_format_named(codec, dts_hd)?;
    if format.converted == converted { format.row } else { None }
}

/// What [`audio_plan`] decides from: the track and the route it plays by on this TV.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AudioPlanInput<'a> {
    /// The track's codec as the server names it (for the PCM width).
    pub(crate) codec: &'a str,
    /// The Load's codec for the track (`engine::load_audio_codec`), the read-out's code for it, and
    /// whether the converter takes it.
    pub(crate) declared: &'static str,
    pub(crate) diagnostic: u8,
    pub(crate) converted: bool,
    /// The track's row ([`audio_row`]) and the route it plays by with what that delivers here
    /// (`devcaps::playable_route`, fitted to the output).
    pub(crate) row: Option<AudioRow>,
    pub(crate) pick: Option<Pick>,
    /// The track's rate as a DTS core runs it, Hz (0 when unknown).
    pub(crate) core_rate: u32,
}

/// How a track goes out by its route, before what only the set can say at start (the carrier, the
/// HBR lease, a receiver on the output) is asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AudioPlan {
    pub(crate) route: Option<AudioRoute>,
    /// Server transcode: the demuxer refuses the track so the open recovery asks the server.
    pub(crate) to_server: bool,
    /// A DTS track decoded in the app (FFmpeg's dca, DTS-HD MA's lossless layer included) for its
    /// row's PCM and encoder routes, declared as the converter's output.
    pub(crate) dts_decode: bool,
    /// The Load's codec, the read-out's code and whether the converter takes the track, after
    /// `dts_decode`.
    pub(crate) declared: &'static str,
    pub(crate) diagnostic: u8,
    pub(crate) converted: bool,
    /// What the converter does for this playback.
    pub(crate) convert: ConvertPlan,
    /// TrueHD through the bypass (GStreamer), or as MAT on the HBR carrier (liblxa + HBR Plugin).
    pub(crate) thd_bypass: bool,
    pub(crate) thd_source: bool,
    /// Decoded PCM through the bypass (PCM via GStreamer).
    pub(crate) pcm_bypass: bool,
    /// DTS through the bypass, or over liblxa's DD+ carrier (liblxa, liblxa + HBR Plugin).
    pub(crate) dts_bypass: bool,
    pub(crate) dts_lxa: bool,
    /// A DTS row's core through the bypass, on the 2-channel carrier at four times this rate (32,
    /// 44.1 or 48 kHz; [`dts_core_rate`]).
    pub(crate) dts_core_rate: Option<u32>,
}

/// The plan for `input`'s track: which converter, which bypass or carrier, what the Load declares.
/// Pure: the engine asks the set the rest at start.
pub(crate) fn audio_plan(input: &AudioPlanInput<'_>) -> AudioPlan {
    use AudioRoute::*;
    let route = input.pick.map(|p| p.route);
    let is = |r: AudioRoute| route == Some(r);
    let is_truehd = input.row == Some(AudioRow::Truehd);
    let is_pcm = input.row == Some(AudioRow::Lpcm);
    let dts = matches!(input.row, Some(AudioRow::Dts | AudioRow::Dtshd));
    let dts_decode = dts && matches!(route, Some(GstLpcm | TvPcm | ConvertEac3 | ConvertAc3));
    let (declared, converted, diagnostic) =
        if dts_decode { ("AC3", true, 1) } else { (input.declared, input.converted, input.diagnostic) };
    // Every decoded route takes any track the converter decodes (TrueHD, DTS, PCM, FLAC, ALAC).
    let decoded = is_pcm || is_truehd || dts_decode;
    let pcm_bypass = decoded && is(GstLpcm);
    let tv_pcm = decoded && is(TvPcm);
    // The rate and channels PCM goes out with, which the converter resamples and downmixes to; PCM
    // handed to the TV names what is fed, so an unknown rate goes at 48 kHz, unknown channels as stereo.
    let pcm_out = input.pick.filter(|_| pcm_bypass || tv_pcm).map(|p| if tv_pcm {
        Pick { rate: if p.rate == 0 { 48_000 } else { p.rate }, channels: if p.channels == 0 { 2 } else { p.channels }, ..p }
    } else {
        p
    });
    let dts_bypass = dts && is(GstPassthrough);
    AudioPlan {
        route,
        to_server: is(ServerTranscode),
        dts_decode,
        declared,
        diagnostic,
        converted,
        convert: ConvertPlan {
            force: dts_decode,
            bypass_pcm: pcm_bypass,
            tv_pcm,
            bits: tv_pcm_bits(input.codec),
            rate: pcm_out.map_or(0, |p| p.rate),
            channels: pcm_out.map_or(0, |p| p.channels),
            eac3: decoded && is(ConvertEac3),
        },
        thd_bypass: is_truehd && is(GstPassthrough),
        thd_source: is_truehd && is(LiblxaHbr),
        pcm_bypass,
        dts_bypass,
        dts_lxa: dts && matches!(route, Some(Liblxa | LiblxaHbr)),
        dts_core_rate: (dts_bypass && input.row == Some(AudioRow::Dts)).then(|| dts_core_rate(input.core_rate)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nj_platform::devcaps::EARC_RATES_DEFAULT;

    #[test]
    fn a_dts_core_runs_at_the_tracks_rate_or_at_half_of_it() {
        for (track, want) in [(44_100, 44_100), (32_000, 32_000), (48_000, 48_000), (88_200, 44_100), (96_000, 48_000), (0, 48_000)] {
            assert_eq!(dts_core_rate(track), want, "{track}");
        }
    }

    #[test]
    fn pcm_goes_out_with_two_six_or_eight_channels() {
        for (track, want) in [(1, Some(2)), (2, Some(2)), (3, Some(6)), (5, Some(6)), (6, Some(6)), (7, Some(8)), (8, Some(8)), (0, None), (9, None)] {
            assert_eq!(pcm_channels(track), want, "{track}");
        }
    }

    #[test]
    fn fit_keeps_a_value_in_the_set_and_else_takes_the_next_step_up() {
        let rates = [48_000, 96_000, 192_000];
        for (value, want) in [(48_000, Some(48_000)), (44_100, Some(48_000)), (176_400, Some(192_000)), (384_000, Some(192_000))] {
            assert_eq!(fit(value, &rates), want, "{value}");
        }
        assert_eq!(fit(192_000, &[48_000]), Some(48_000), "above the top: the top");
        assert_eq!(fit(48_000, &[]), None);
    }

    /// The S80TR's descriptors on eARC and on plain ARC, as `getARCState` lists them (`hexSAD`: the
    /// channels minus one in bits 16-18, the rate bits in 8-14).
    fn s80tr(earc: bool) -> sound_output::Link {
        let sads: &[(&str, u32)] = if earc {
            &[("AAC", 0x350750), ("DTSHD_MA", 0x5f7e01), ("DTSX_P1", 0x5f7e03), ("DTS", 0x3d1e00), ("PCM", 0x0f7f07),
              ("DD", 0x150750), ("DD+", 0x570403), ("MAT2PCM", 0x7f7e01)]
        } else {
            &[("DD+", 0x570603), ("DD", 0x150750), ("PCM", 0x097f07)]
        };
        let sads = sads.iter().map(|(format, word)| sound_output::Sad {
            format: (*format).to_owned(), channels: ((word >> 16) & 7) as u8 + 1, rates: ((word >> 8) & 0x7f) as u8 }).collect();
        sound_output::Link { digital_passthrough: Some(true), earc: Some(earc), sads }
    }

    fn facts(output: &str, link: &sound_output::Link, channels: u32, rate: u32) -> OutputFacts {
        OutputFacts { output: sound_output::SoundOutput::named(output), link: link.clone(), channels, rate, earc_rates: EARC_RATES_DEFAULT.to_vec() }
    }

    #[test]
    fn pcm_is_fitted_to_where_it_goes() {
        use AudioRoute::*;
        let (earc, arc) = (s80tr(true), s80tr(false));
        let no_pcm = sound_output::Link { sads: earc.sads.iter().filter(|s| s.format != "PCM").cloned().collect(), ..earc.clone() };
        let (bar, wow, spk, opt) = ("external_arc_sound_mode_sync", "tv_speaker_external_arc", "tv_speaker", "external_optical");
        // GStreamer: the receiver's PCM descriptors, past stereo the ticked eARC rates; the set's own
        // mix at the track's rate.
        #[rustfmt::skip]
        let gst: &[(&str, &str, &sound_output::Link, u32, u32, Option<(u32, u32)>)] = &[
            ("5.1 44.1 kHz, eARC: to 48",        bar, &earc, 6, 44_100, Some((6, 48_000))),
            ("5.1 88.2 kHz, eARC: to 96",        bar, &earc, 6, 88_200, Some((6, 96_000))),
            ("7.1 176.4 kHz, eARC: to 192",      bar, &earc, 8, 176_400, Some((8, 192_000))),
            ("2.0 44.1 kHz, eARC: as it is",     bar, &earc, 2, 44_100, Some((2, 44_100))),
            ("5.1 96 kHz, plain ARC: stereo",    bar, &arc, 6, 96_000, Some((2, 96_000))),
            ("2.1, eARC: padded to 5.1",         bar, &earc, 3, 48_000, Some((6, 48_000))),
            ("mono, speakers: both sides",       spk, &earc, 1, 48_000, Some((2, 48_000))),
            ("7.1 176.4 kHz, WOW: as it is",     wow, &earc, 8, 176_400, Some((8, 176_400))),
            ("2.0 96 kHz, no PCM entry: to 48",  bar, &no_pcm, 2, 96_000, Some((2, 48_000))),
            ("optical: not this route's",        opt, &earc, 2, 48_000, None),
            ("unknown rate to a receiver",       bar, &earc, 6, 0, None),
        ];
        for (case, output, link, channels, rate, want) in gst {
            let got = gst_lpcm(&facts(output, link, *channels, *rate)).map(|p| (p.channels, p.rate));
            assert_eq!(got, *want, "{case}");
        }
        let none = OutputFacts { earc_rates: Vec::new(), ..facts(bar, &earc, 6, 44_100) };
        assert_eq!(gst_lpcm(&none).map(|p| (p.channels, p.rate)), Some((2, 44_100)), "nothing ticked: no multichannel over eARC, so stereo");
        assert_eq!(gst_lpcm(&OutputFacts { channels: 2, ..none }).map(|p| p.rate), Some(44_100), "stereo never asks the eARC rates");
        // System: the TV's decoder at 32, 44.1 or 48 kHz; the track's channels on the speakers, the
        // receiver's PCM channels on a receiver, stereo elsewhere.
        #[rustfmt::skip]
        let tv: &[(&str, &str, &sound_output::Link, u32, u32, (u32, u32))] = &[
            ("5.1 96 kHz, speakers",   spk, &earc, 6, 96_000, (6, 48_000)),
            ("2.1 44.1 kHz, speakers", spk, &earc, 3, 44_100, (6, 44_100)),
            ("7.1 48 kHz, eARC",       bar, &earc, 8, 48_000, (8, 48_000)),
            ("7.1 32 kHz, plain ARC",  bar, &arc, 8, 32_000, (2, 32_000)),
            ("mono 22.05 kHz, WOW",    wow, &earc, 1, 22_050, (2, 32_000)),
            ("5.1, optical",           opt, &earc, 6, 48_000, (2, 48_000)),
        ];
        for (case, output, link, channels, rate, want) in tv {
            let got = tv_pcm(&facts(output, link, *channels, *rate));
            assert_eq!((got.route, got.channels, got.rate), (TvPcm, want.0, want.1), "{case}");
        }
    }

    /// GStreamer on the bitstream rows: each rule's two sides, and what was not read.
    #[test]
    fn a_bitstream_that_cannot_go_out_goes_as_pcm() {
        use AudioRoute::*;
        use AudioRow::*;
        let (earc, arc) = (s80tr(true), s80tr(false));
        let unread = sound_output::Link { earc: None, ..earc.clone() };
        let mut six = earc.clone();
        six.sads.iter_mut().filter(|s| s.format == "PCM").for_each(|s| s.channels = 6);
        let (bar, wow, spk, opt) = ("external_arc_sound_mode_sync", "tv_speaker_external_arc", "tv_speaker", "external_optical");
        let ticked = EARC_RATES_DEFAULT.to_vec();
        let with_44 = vec![44_100, 48_000];
        let only_48 = vec![48_000];
        let hd: &[AudioRow] = &[Truehd, Dtshd];
        let all: &[AudioRow] = &[Truehd, Dts, Dtshd];
        #[rustfmt::skip]
        let cases: &[(&str, &[AudioRow], &str, &sound_output::Link, &[u32], u32, u32, (AudioRoute, u32, u32))] = &[
            ("48 kHz, eARC",                          all, bar, &earc, &ticked, 6, 48_000,  (GstPassthrough, 6, 48_000)),
            ("96 kHz, eARC",                          all, bar, &earc, &ticked, 6, 96_000,  (GstPassthrough, 6, 96_000)),
            ("192 kHz, eARC",                         hd,  bar, &earc, &ticked, 8, 192_000, (GstPassthrough, 8, 192_000)),
            ("96 kHz, only 48 ticked",                all, bar, &earc, &only_48, 6, 96_000, (GstPassthrough, 6, 96_000)),
            ("7.1 44.1 kHz, eARC",                    all, bar, &earc, &ticked, 8, 44_100,  (GstLpcm, 8, 48_000)),
            ("7.1 44.1 kHz, a 5.1 receiver",          all, bar, &six,  &ticked, 8, 44_100,  (GstLpcm, 6, 48_000)),
            ("32 kHz, eARC",                          all, bar, &earc, &ticked, 6, 32_000,  (GstLpcm, 6, 48_000)),
            ("88.2 kHz, eARC",                        all, bar, &earc, &ticked, 6, 88_200,  (GstLpcm, 6, 96_000)),
            ("176.4 kHz, eARC",                       hd,  bar, &earc, &ticked, 6, 176_400, (GstLpcm, 6, 192_000)),
            ("44.1 kHz, eARC state not read",         all, bar, &unread, &ticked, 6, 44_100, (GstLpcm, 6, 48_000)),
            ("44.1 kHz ticked: the core goes",        &[Dts], bar, &earc, &with_44, 6, 44_100, (GstPassthrough, 6, 44_100)),
            ("88.2 kHz, 44.1 ticked: the core goes",  &[Dts], bar, &earc, &with_44, 6, 88_200, (GstPassthrough, 6, 88_200)),
            ("44.1 kHz ticked: not the HD carrier's", hd,  bar, &earc, &with_44, 6, 44_100, (GstLpcm, 6, 44_100)),
            ("44.1 kHz, none ticked: the core goes",  &[Dts], bar, &earc, &[], 6, 44_100,   (GstPassthrough, 6, 44_100)),
            ("48 kHz, none ticked",                   all, bar, &earc, &[], 6, 48_000,      (GstPassthrough, 6, 48_000)),
            ("44.1 kHz, none ticked, HD: stereo",     hd,  bar, &earc, &[], 6, 44_100,      (GstLpcm, 2, 44_100)),
            ("44.1 kHz, plain ARC",                   all, bar, &arc,  &ticked, 6, 44_100,  (GstPassthrough, 6, 44_100)),
            ("44.1 kHz, optical",                     all, opt, &earc, &ticked, 6, 44_100,  (GstPassthrough, 6, 44_100)),
            ("unknown rate, eARC",                    all, bar, &earc, &ticked, 6, 0,       (GstPassthrough, 6, 0)),
            ("unknown channels, 44.1 kHz",            all, bar, &earc, &ticked, 0, 44_100,  (GstLpcm, 0, 44_100)),
            ("unknown channels, the speakers",        all, spk, &earc, &ticked, 0, 48_000,  (GstLpcm, 0, 48_000)),
            ("7.1 48 kHz, the speakers",              all, spk, &earc, &ticked, 8, 48_000,  (GstLpcm, 8, 48_000)),
            ("5.1 44.1 kHz, WOW",                     all, wow, &earc, &ticked, 6, 44_100,  (GstLpcm, 6, 44_100)),
            ("unknown rate, the speakers",            all, spk, &earc, &ticked, 6, 0,       (GstLpcm, 6, 0)),
        ];
        for (case, rows, output, link, rates, channels, rate, want) in cases {
            for &row in *rows {
                let f = OutputFacts { earc_rates: rates.to_vec(), ..facts(output, link, *channels, *rate) };
                let pick = gst_passthrough(row, &f);
                assert_eq!((pick.route, pick.channels, pick.rate), *want, "{row:?}: {case}");
            }
        }
        for row in all {
            let f = OutputFacts { output: sound_output::SoundOutput::default(), ..facts(bar, &earc, 6, 44_100) };
            assert_eq!(gst_passthrough(*row, &f).route, GstPassthrough, "{row:?}: an output that did not answer");
        }
    }

    /// The liblxa routes: only where LG passes Dolby Digital Plus through, and as chosen where that
    /// was not read. The same facts give the same route every time: nothing is remembered.
    #[test]
    fn liblxa_plays_only_where_lg_passes_dolby_digital_plus_through() {
        use AudioRoute::*;
        use AudioRow::*;
        let (earc, arc) = (s80tr(true), s80tr(false));
        let without_ddp = |link: &sound_output::Link| sound_output::Link {
            sads: link.sads.iter().filter(|s| s.format != "DD+").cloned().collect(), ..link.clone() };
        let (earc_no_ddp, arc_no_ddp) = (without_ddp(&earc), without_ddp(&arc));
        let unread = sound_output::Link::default();
        let no_formats = sound_output::Link { earc: Some(true), ..unread.clone() };
        let no_state = sound_output::Link { earc: None, ..earc.clone() };
        // (case, output, link, liblxa + HBR Plugin plays, liblxa plays)
        let cases: &[(&str, &str, &sound_output::Link, bool, bool)] = &[
            ("eARC", "external_arc", &earc, true, true),
            ("eARC, an LG soundbar", "external_arc_sound_alive", &earc, true, true),
            ("eARC without DD+", "external_arc", &earc_no_ddp, false, false),
            ("plain ARC", "external_arc", &arc, false, true),
            ("plain ARC without DD+", "external_arc", &arc_no_ddp, false, false),
            ("optical", "external_optical", &earc, false, false),
            ("the speakers", "tv_speaker", &earc, false, false),
            ("a link not read", "external_arc", &unread, true, true),
            ("formats not read", "external_arc", &no_formats, true, true),
            ("eARC state not read", "external_arc", &no_state, true, true),
        ];
        for (case, output, link, hbr, core) in cases {
            let f = facts(output, link, 8, 48_000);
            let picked = |row, chosen| { let p = liblxa(row, chosen, &f); assert_eq!((p.channels, p.rate), (8, 48_000)); p.route };
            assert_eq!(picked(Truehd, LiblxaHbr), if *hbr { LiblxaHbr } else { ConvertAc3 }, "TrueHD: {case}");
            assert_eq!(picked(Dtshd, LiblxaHbr), if *hbr { LiblxaHbr } else { Passthrough }, "DTS-HD: {case}");
            for row in [Dts, Dtshd] {
                assert_eq!(picked(row, Liblxa), if *core { Liblxa } else { Passthrough }, "{row:?}, the core: {case}");
            }
        }
        let f = OutputFacts { output: sound_output::SoundOutput::default(), ..facts("", &earc_no_ddp, 8, 48_000) };
        assert_eq!(liblxa(Truehd, LiblxaHbr, &f).route, LiblxaHbr, "an output that did not answer");
    }

    #[test]
    fn the_encoders_take_the_rate_fitted_to_theirs() {
        for (track, want) in [(96_000, 48_000), (176_400, 48_000), (44_100, 44_100), (22_050, 32_000), (0, 0)] {
            assert_eq!(ac3_rate(track), want, "{track}");
        }
    }

    fn plan(codec: &str, row: Option<AudioRow>, route: AudioRoute, channels: u32, rate: u32) -> AudioPlan {
        let codec_id = nj_platform::devcaps::audio_codec_id(codec);
        let (declared, diagnostic, converted) = match codec_id.as_ref() {
            "dts" => ("DTS", 4, false),
            "eac3" => ("AC3 PLUS", 2, false),
            "ac3" => ("AC3", 1, false),
            _ => ("AC3", 1, true),
        };
        audio_plan(&AudioPlanInput { codec, declared, diagnostic, converted, row,
            pick: Some(Pick { route, channels, rate }), core_rate: rate })
    }

    #[test]
    fn each_row_finds_its_track() {
        assert_eq!(audio_row("truehd", true, false), Some(AudioRow::Truehd));
        assert_eq!(audio_row("dts", false, false), Some(AudioRow::Dts));
        assert_eq!(audio_row("dca", false, true), Some(AudioRow::Dtshd));
        for pcm in ["pcm_s24le", "flac", "alac"] {
            assert_eq!(audio_row(pcm, true, false), Some(AudioRow::Lpcm), "{pcm}");
        }
        assert_eq!(audio_row("truehd", false, false), None, "no converter: no TrueHD row");
        assert_eq!(audio_row("mlp", true, false), None, "MLP has no row: no route sends it on as it is");
        assert_eq!(audio_row("vorbis", true, false), None);
        assert_eq!(audio_row("eac3", false, false), None);
        assert_eq!(audio_row("aac", false, false), None);
    }

    /// Every route of every row, as the converter, the bypass, the carrier and the Load see it.
    #[test]
    fn each_route_plans_its_converter_bypass_and_declaration() {
        use AudioRoute::*;
        let (thd, dts, dtshd, pcm) = (Some(AudioRow::Truehd), Some(AudioRow::Dts), Some(AudioRow::Dtshd), Some(AudioRow::Lpcm));
        // (case, plan, declared, converted, to_server, dts_decode, thd_bypass, thd_source, pcm_bypass, dts_bypass, dts_lxa, dts_core_rate)
        #[rustfmt::skip]
        let cases: &[(&str, AudioPlan, &str, bool, bool, bool, bool, bool, bool, bool, bool, Option<u32>)] = &[
            ("TrueHD GStreamer",       plan("truehd", thd, GstPassthrough, 8, 48_000), "AC3", true, false, false, true, false, false, false, false, None),
            ("TrueHD liblxa + HBR",    plan("truehd", thd, LiblxaHbr, 8, 48_000),      "AC3", true, false, false, false, true, false, false, false, None),
            ("TrueHD PCM via GStreamer", plan("truehd", thd, GstLpcm, 8, 48_000),      "AC3", true, false, false, false, false, true, false, false, None),
            ("TrueHD server",          plan("truehd", thd, ServerTranscode, 8, 48_000), "AC3", true, true, false, false, false, false, false, false, None),
            ("DTS GStreamer 44.1",     plan("dts", dts, GstPassthrough, 6, 44_100),    "DTS", false, false, false, false, false, false, true, false, Some(44_100)),
            ("DTS GStreamer 88.2",     plan("dts", dts, GstPassthrough, 6, 88_200),    "DTS", false, false, false, false, false, false, true, false, Some(44_100)),
            ("DTS GStreamer 96",       plan("dts", dts, GstPassthrough, 6, 96_000),    "DTS", false, false, false, false, false, false, true, false, Some(48_000)),
            ("DTS-HD GStreamer",       plan("dts", dtshd, GstPassthrough, 8, 48_000),  "DTS", false, false, false, false, false, false, true, false, None),
            ("DTS liblxa",             plan("dts", dts, Liblxa, 6, 48_000),            "DTS", false, false, false, false, false, false, false, true, None),
            ("DTS-HD liblxa + HBR",    plan("dts", dtshd, LiblxaHbr, 8, 48_000),       "DTS", false, false, false, false, false, false, false, true, None),
            ("DTS on the TV",          plan("dts", dts, DecodeOnTv, 6, 48_000),        "DTS", false, false, false, false, false, false, false, false, None),
            ("DTS Passthrough",        plan("dts", dts, Passthrough, 6, 48_000),       "DTS", false, false, false, false, false, false, false, false, None),
            ("DTS PCM via GStreamer",  plan("dts", dts, GstLpcm, 6, 48_000),           "AC3", true, false, true, false, false, true, false, false, None),
            ("DTS PCM via System",     plan("dts", dts, TvPcm, 6, 48_000),             "AC3", true, false, true, false, false, false, false, false, None),
            ("DTS-HD to E-AC-3",       plan("dts", dtshd, ConvertEac3, 8, 48_000),     "AC3", true, false, true, false, false, false, false, false, None),
            ("DTS to AC-3",            plan("dts", dts, ConvertAc3, 6, 48_000),        "AC3", true, false, true, false, false, false, false, false, None),
            ("DTS server",             plan("dts", dts, ServerTranscode, 6, 48_000),   "DTS", false, true, false, false, false, false, false, false, None),
            ("PCM via GStreamer",      plan("pcm_s24le", pcm, GstLpcm, 6, 96_000),     "AC3", true, false, false, false, false, true, false, false, None),
            ("PCM via System",         plan("pcm_s24le", pcm, TvPcm, 6, 48_000),       "AC3", true, false, false, false, false, false, false, false, None),
            ("FLAC to E-AC-3",         plan("flac", pcm, ConvertEac3, 6, 48_000),      "AC3", true, false, false, false, false, false, false, false, None),
        ];
        for (case, p, declared, converted, to_server, dts_decode, thd_bypass, thd_source, pcm_bypass, dts_bypass, dts_lxa, core) in cases {
            assert_eq!((p.declared, p.converted, p.to_server, p.dts_decode), (*declared, *converted, *to_server, *dts_decode), "{case}");
            assert_eq!((p.thd_bypass, p.thd_source, p.pcm_bypass, p.dts_bypass, p.dts_lxa, p.dts_core_rate),
                (*thd_bypass, *thd_source, *pcm_bypass, *dts_bypass, *dts_lxa, *core), "{case}");
            assert_eq!(p.convert.force, *dts_decode, "{case}: DTS is converted only when decoded");
            assert_eq!(p.convert.bypass_pcm, *pcm_bypass, "{case}");
        }
    }

    /// The converter's output for the PCM and encoder routes: PCM via GStreamer at its pick, PCM via
    /// System at its pick with 48 kHz and stereo for unknowns and the track's width, E-AC-3 only on
    /// Convert to E-AC-3, and nothing for a route the converter is not on.
    #[test]
    fn the_converter_is_told_its_rate_channels_width_and_encoder() {
        use AudioRoute::*;
        let pcm = Some(AudioRow::Lpcm);
        assert_eq!(plan("pcm_s24le", pcm, GstLpcm, 6, 96_000).convert,
            ConvertPlan { bypass_pcm: true, bits: 24, rate: 96_000, channels: 6, ..ConvertPlan::default() });
        assert_eq!(plan("pcm_s16le", pcm, TvPcm, 0, 0).convert,
            ConvertPlan { tv_pcm: true, bits: 16, rate: 48_000, channels: 2, ..ConvertPlan::default() });
        assert_eq!(plan("truehd", Some(AudioRow::Truehd), ConvertEac3, 8, 48_000).convert,
            ConvertPlan { eac3: true, bits: 24, ..ConvertPlan::default() });
        assert_eq!(plan("truehd", Some(AudioRow::Truehd), ConvertAc3, 8, 48_000).convert, ConvertPlan { bits: 24, ..ConvertPlan::default() });
        assert_eq!(plan("dts", Some(AudioRow::Dts), GstPassthrough, 6, 48_000).convert, ConvertPlan { bits: 24, ..ConvertPlan::default() });
    }
}
