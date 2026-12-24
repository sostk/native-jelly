//! What this television can DECODE — the device's own codec table, read once at boot.
//!
//! # Why the app asks the device instead of knowing
//!
//! The capability profile used to be a set of constants describing the author's television: HEVC
//! yes, 4K yes, AAC/AC3/EAC3 yes. Every one of those claims is true on the 49SM9000PLA and was
//! asserted to every server as if it were true of webOS. That is the bug class issue #22 named
//! and `docs/plex-pass-audit.md` enumerates — **a claim true on the development environment,
//! asserted as universal** — and the decode-capability assertion was its last standing member
//! (the audit's closing section): a webOS set whose SoC lacks HEVC would be offered, and would
//! direct-play, streams it cannot decode, and nothing here could catch it because the only
//! device this project owns decodes everything the constants claimed.
//!
//! # Where it comes from
//!
//! `/etc/umediaserver/device_codec_capability_config.json` — published by the platform for its
//! own media stack, verified present on the dev set (webOS 4.5): per-codec rows with max
//! width/height/framerate/bitrate for video, channel counts for audio. Read once at boot, the
//! same shape as `webos::probe` (one file read, can never fail the boot, loud line either way).
//!
//! Two facts about the table shape the parse:
//!
//! * **Duplicate names are one codec.** The dev set lists BOTH `"H.265"` (4096x2304@120) and
//!   `"HEVC"` (4096x2176@60) — same decoder, two rows, different numbers. Rows naming the same
//!   codec are merged by MIN on every axis we consume, because over-claiming is the exact
//!   failure mode this module exists to end.
//! * **It cannot express bit depth.** No row carries one, so the profile's `bitDepth=10` claim
//!   stays the constant it always was (see `plex/transcoder.rs::profile_for`) — the table can
//!   neither confirm nor deny it.
//!
//! Parsed with serde_json (already a dependency of the plex layer) rather than `webos.rs`'s
//! hand scanner: this file is nested arrays of objects, not a flat string map. Any parse
//! failure — or a shape we misread — lands on [`Caps::assumed`], never on a refused boot.
//!
//! # The fallback is the old behavior, verbatim
//!
//! When the file is unreadable or unparseable, [`Caps::assumed`] restores EXACTLY the constants
//! that shipped before this module existed — the 49SM9000PLA values, the only set ever measured
//! before this module. Misreading the table must degrade to yesterday's behavior, not invent a
//! weaker television: the issue-#22 lesson cuts both ways, and a client that suddenly transcodes
//! everything on a healthy 4K panel is as wrong as one that direct-plays HEVC to a SoC without it.
use std::borrow::Cow;
use std::sync::OnceLock;

pub mod dv;
pub mod hdr;
pub mod volume;
pub mod sound_output;
pub mod readiness;

/// The widest source the converter takes: 7.1, folded into AC-3's 5.1.
pub const CONVERTED_AUDIO_MAX_CHANNELS: u32 = 8;

/// The widest DTS core: 5.1. The demuxer feeds every DTS stream as its core
/// (`ff::dts_core_packet`), dropping the DTS-HD extension substream, so a DTS-HD MA
/// 7.1 track reaches the decoder at this width. A 6.1 DTS-ES core's extra channel
/// rides inside the core frame, which a 5.1 decoder plays as 5.1 by the format's design.
pub const DTS_CORE_MAX_CHANNELS: u32 = 6;

/// The widest DTS source a stream can declare: DTS-HD MA 7.1.
pub const DTS_SOURCE_MAX_CHANNELS: u32 = 8;

/// The width the decoder is fed for a `codec` stream declaring `channels`: DTS as its core
/// ([`DTS_CORE_MAX_CHANNELS`]), everything else as declared. An unknown width (0) stays unknown.
pub fn fed_audio_channels(codec: &str, channels: i64) -> i64 {
    if audio_kind(codec) == AudioKind::Dts { channels.min(i64::from(DTS_CORE_MAX_CHANNELS)) } else { channels }
}

/// The channel ceiling to advertise to a server for `codec`, given the decoder's own ceiling
/// `max`: a DTS decoder that takes a full core takes any DTS source, since only its core is fed.
pub fn source_channel_ceiling(codec: &str, max: u32) -> u32 {
    if audio_kind(codec) == AudioKind::Dts && max >= DTS_CORE_MAX_CHANNELS { DTS_SOURCE_MAX_CHANNELS } else { max }
}

/// Whether the bundled converter is usable on this run: set once by `ff::boot` after the FFmpeg
/// ABI check and an AC-3 encoder was found. Folded into every attempt's snapshot by
/// [`effective_caps`]; the boot snapshot [`caps`] itself is written before FFmpeg loads.
static AUDIO_CONVERTER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Record whether the audio converter is usable (`ff::boot`).
pub fn set_audio_converter(available: bool) {
    AUDIO_CONVERTER.store(available, std::sync::atomic::Ordering::Relaxed);
}

/// How one audio format leaves the app, as the owner set it in Settings → Audio output, one per
/// [`AudioRow`]: followed as chosen. Stored by these names; what a route is CALLED depends on its
/// row (`track_menu::audio_route_label`): GStreamer, liblxa, System, Passthrough on the
/// rows that send the track as it is, "PCM via …"/"Core via …" where the app changes it first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioRoute {
    /// The bitstream as it is through the app's own LG audiosink (`player::bypass`): GStreamer.
    GstPassthrough,
    /// The whole bitstream through LG's liblxa and the DD+ pass-through carrier, widened to
    /// 8 channels by the HBR Plugin (`player::es_carrier`): liblxa + HBR Plugin.
    LiblxaHbr,
    /// The DTS core through LG's liblxa and the 2-channel DD+ pass-through carrier: liblxa on the
    /// DTS row, Core via liblxa on DTS-HD.
    Liblxa,
    /// Declared to the TV's decoder as it is: System (the DTS rows; DTS-HD sends the core).
    DecodeOnTv,
    /// The DTS core as IEC 61937 bursts in PCM the TV forwards to the receiver: Passthrough,
    /// Core via Passthrough.
    Passthrough,
    /// PCM through the app's own audiosink, decoded first where the track is not PCM: GStreamer on
    /// the PCM row, PCM via GStreamer elsewhere.
    GstLpcm,
    /// PCM handed to the TV's decoder, declared with its channels, rate and width (`route::audio_output::tv_pcm`),
    /// decoded first where the track is not PCM: System on the PCM row, PCM via System elsewhere.
    TvPcm,
    /// Decoded by the app and encoded to E-AC-3 (`ff_audio_convert`).
    ConvertEac3,
    /// Decoded by the app and encoded to AC-3.
    ConvertAc3,
    /// Converted by the Jellyfin server (the open recovery's conversion, asked for up front).
    ServerTranscode,
}

/// The formats Settings → Audio output has a route row for, in its order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioRow {
    Truehd,
    Dts,
    /// DTS with an HD extension: DTS-HD MA, DTS-HD HRA, DTS:X.
    Dtshd,
    /// PCM, FLAC and ALAC.
    Lpcm,
}

impl AudioRow {
    pub const ALL: [AudioRow; 4] = [AudioRow::Truehd, AudioRow::Dts, AudioRow::Dtshd, AudioRow::Lpcm];

    pub fn index(self) -> usize {
        self as usize
    }

    /// The routes this row offers, in their order. One this set cannot take is still listed,
    /// greyed out ([`unmet`]).
    pub fn choices(self) -> &'static [AudioRoute] {
        use AudioRoute::*;
        match self {
            AudioRow::Truehd => &[GstPassthrough, LiblxaHbr, GstLpcm, TvPcm, ConvertEac3, ConvertAc3, ServerTranscode],
            AudioRow::Dts => &[GstPassthrough, Liblxa, DecodeOnTv, Passthrough, GstLpcm, TvPcm, ConvertEac3, ConvertAc3, ServerTranscode],
            AudioRow::Dtshd => &[GstPassthrough, LiblxaHbr, GstLpcm, TvPcm, Liblxa, DecodeOnTv, Passthrough, ConvertEac3, ConvertAc3, ServerTranscode],
            AudioRow::Lpcm => &[GstLpcm, TvPcm, ConvertEac3, ConvertAc3, ServerTranscode],
        }
    }

    /// The route an owner who never set this row gets: what the app has always done with it.
    pub fn default_route(self) -> AudioRoute {
        match self {
            AudioRow::Truehd | AudioRow::Lpcm => AudioRoute::ConvertAc3,
            AudioRow::Dts | AudioRow::Dtshd => AudioRoute::DecodeOnTv,
        }
    }
}

/// The profiles Jellyfin names a DTS track with an HD extension by: FFmpeg's names
/// (`libavcodec/profiles.c`), which Jellyfin reports as the stream's `AudioProfile`.
pub const DTS_HD_PROFILES: [&str; 4] = ["DTS-HD MA", "DTS-HD HRA", "DTS-HD MA + DTS:X", "DTS-HD MA + DTS:X IMAX"];

/// FFmpeg's numeric ids of [`DTS_HD_PROFILES`], in their order (`AV_PROFILE_DTS_HD_MA`, `_HD_HRA`,
/// `_HD_MA_X`, `_HD_MA_X_IMAX`, `libavcodec/defs.h`): the DTS parser sets them on an opened stream.
/// DTS Express (70) is a low-bitrate stream with no core extension, not DTS-HD.
pub const DTS_HD_PROFILE_IDS: [i32; 4] = [60, 50, 61, 62];

/// How an opened track of an [`AudioFormat`] signals Dolby Atmos (`ff_stream_facts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Atmos {
    /// The JOC flag in the first frame's `addbsi` (E-AC-3), read ahead of the Load.
    Joc,
    /// This FFmpeg profile id, set by the decoder the stream probe runs (TrueHD's
    /// `AV_PROFILE_TRUEHD_ATMOS`).
    Profile(i32),
}

/// What the app's bitstream and route code branches on for an [`AudioFormat`] (the Opus head and
/// feed, the DTS core, the E-AC-3 Atmos declaration): matched on this rather than on a codec name,
/// so the compiler sees the branch and the format table stays the one place that spells names.
/// A format no such code treats apart is [`AudioKind::Other`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioKind {
    Other,
    Opus,
    Eac3,
    /// DTS and DTS-HD: the demuxer feeds both as the DTS core.
    Dts,
}

/// Which tracks of its codecs an [`AudioFormat`] covers, by Jellyfin's `AudioProfile`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profiles {
    Any,
    Only(&'static [&'static str]),
    Except(&'static [&'static str]),
}

impl Profiles {
    /// Does a track whose profile is `profile` belong here? A track with no profile is in no
    /// [`Profiles::Only`] set.
    pub fn covers(self, profile: &str) -> bool {
        let named = |names: &[&str]| names.iter().any(|n| n.eq_ignore_ascii_case(profile.trim()));
        match self {
            Profiles::Any => true,
            Profiles::Only(names) => named(names),
            Profiles::Except(names) => !named(names),
        }
    }
}

/// One audio format as playback and the server tell it apart: its codecs, which of their tracks
/// (by profile), the Settings → Audio output row that decides how it goes out, whether the app's
/// converter decodes it, its place in a conversion's audio list, and how an opened stream and an
/// HLS master tell it. This table is the one place these codec facts live; a fact gets its column
/// when its readers move here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFormat {
    pub name: &'static str,
    /// Canonical ids ([`audio_codec_id`]).
    pub codecs: &'static [&'static str],
    /// Which tracks of the codecs, by Jellyfin's `AudioProfile` (FFmpeg's profile names).
    pub profiles: Profiles,
    /// FFmpeg's numeric ids of a [`Profiles::Only`] format's names, in their order, for a reader
    /// that holds an opened stream's `AVCodecParameters::profile` ([`audio_format_by_id`]).
    pub profile_ids: &'static [i32],
    pub row: Option<AudioRow>,
    /// Decoded by the app's converter ([`converted_audio_codecs`]) rather than taken as it is.
    pub converted: bool,
    /// Its place in a conversion's audio list (`Capabilities::conversion_audio_codecs`), preferred
    /// first; a format with `None` is not on that list, which the server copies into a query of
    /// 40 characters at most. E-AC-3, AC-3 and AAC lead, the codecs the server encodes to; DTS,
    /// TrueHD and FLAC follow, for the server to copy. E-AC-3 leads: the client
    /// no longer predicts the arriving codec from the list's head (`lane_codec` is gone), it reads
    /// it from the stream.
    pub transcode_rank: Option<u8>,
    /// How an opened track signals Atmos; `None` for a format that carries none. FFmpeg n9.0 has a
    /// profile id for both (`libavcodec/defs.h:105` `AV_PROFILE_EAC3_DDP_ATMOS 30`, `:107`
    /// `AV_PROFILE_TRUEHD_ATMOS 30`), but only a decoder sets it: TrueHD's is set by the TrueHD
    /// decoder during the probe (`libavcodec/mlpdec.c:413`), which the app bundles for its converter;
    /// E-AC-3's only by the E-AC-3 decoder (`libavcodec/ac3dec.c:1668`, from
    /// `eac3_extension_type_a`), which the bundled build does not carry, so E-AC-3 Atmos is read from
    /// the JOC flag in the first frame's `addbsi` instead ([`Atmos::Joc`]).
    pub atmos: Option<Atmos>,
    /// Its MPEG-TS frames carry ADTS headers, which state the channels and rate a probe without
    /// the decoder leaves unknown (AAC: the bundled FFmpeg has no AAC decoder).
    pub adts: bool,
    /// RFC 6381 codec strings (an HLS master's `CODECS`) that name this format, each with the
    /// FFmpeg name the demuxer reports for it (one of [`Self::codecs`]); [`rfc6381_audio`]. An
    /// `mp4a` string names its MPEG-4 audio object type (ISO/IEC 14496-3): AAC is `.40.2`, `.40.5`,
    /// `.40.29`; MP3 is `mp4a.40.34`, `mp4a.6B` or `mp4a.69`, which no format here takes, so it is
    /// matched whole and never as AAC. hls.js reads them the same way (51629f99:
    /// `src/utils/codecs.ts:166-168` takes `mp4a.40.34` as MP3, `src/controller/stream-controller.ts:596-597`
    /// `mp4a.40.2` / `.5` as AAC). The server today writes `mp4a.40.5` for HE-AAC and `mp4a.40.2`
    /// for every other AAC, and `mp4a.40.34` for MP3 (Jellyfin 27d29796,
    /// `Jellyfin.Api/Helpers/HlsCodecStringHelpers.cs:17` and `:63-77`): recorded as its current
    /// behaviour, not relied on. A string not in the table names no family, and the first segment's
    /// demuxed facts decide.
    pub rfc6381: &'static [(&'static str, &'static str)],
    /// What the bitstream and route code branches on ([`audio_kind`]).
    pub kind: AudioKind,
    /// Other spellings of the format's one codec ([`Self::codecs`]`[0]`) that data arrives in, lower
    /// case: [`audio_codec_id`] maps them onto it. Jellyfin and FFmpeg say `dts` and `eac3`; PMS
    /// said `dca`, and the RFC 6381 and Dolby name for E-AC-3 is `ec-3`.
    pub aliases: &'static [&'static str],
    /// How a Load payload declares the format to the television's pipeline, with the code the
    /// diagnostics read-out stores for it ([`audio_load`], [`load_format`]); `None` for a format
    /// the pipeline takes no declaration of. LG's name for E-AC-3 is `AC3 PLUS` (Dolby Digital
    /// Plus), not `EAC3`: the wrong string leaves the audio ES unconfigured and, with audioSync,
    /// the video sink slaves to the dead audio clock and stalls.
    pub load: Option<(&'static str, u8)>,
    /// The name the track menu and the track lists show for the format's codecs
    /// ([`track_menu_name`]); `None` shows the codec as it is named, upper-cased.
    pub track_menu: Option<&'static str>,
    /// The name the Info card's audio lines show ([`info_card_name`]); `None` shows
    /// [`Self::track_menu`]'s, so one entry per format says only where the Info card differs.
    pub info_card: Option<&'static str>,
    /// A premium format, worth a badge on the Info card's meta line ([`is_premium_audio`]),
    /// named there as the track menu names it.
    pub badge: bool,
    /// The pipeline takes the format's codecs as they are ([`dp_audio_codecs`]): what the demuxer
    /// feeds it and the Load declares ([`Self::load`]). Opus is fed apart, on its own staged path.
    pub direct_play: bool,
    /// Every webOS set decodes the format ([`baseline_audio_codecs`]): the codecs a table read that
    /// names none of them is taken to say nothing about, and a refusal of one is no audio evidence.
    pub baseline: bool,
    /// The decoders whose GStreamer rank says whether the set decodes the format
    /// ([`apply_audio_restrictions_with`]); `None` for one the ranks do not speak for.
    pub decoders: Option<Decoders>,
    /// The sample rates (Hz) the format goes out at as it is, where the pipeline takes only these
    /// ([`audio_rates`]); empty where any rate does.
    pub rates: &'static [u32],
}

/// The GStreamer decoders of one [`AudioFormat`], by element name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decoders {
    /// The hardware ones: the LG `*_audiodec` of webOS 4-6 and the OpenMAX `omx*dec` of webOS 11.
    pub hardware: &'static [&'static str],
    /// The software ones.
    pub software: &'static [&'static str],
    /// Every webOS set decodes the format in hardware, so a set is read as refusing it only when a
    /// hardware decoder is named and ranked off (and no software one ranked on).
    pub hardware_family: bool,
}

impl AudioFormat {
    /// Every column but the name and codecs at its default, for the table's entries to start from.
    pub const BASE: AudioFormat = AudioFormat {
        name: "",
        codecs: &[],
        profiles: Profiles::Any,
        profile_ids: &[],
        row: None,
        converted: false,
        transcode_rank: None,
        atmos: None,
        adts: false,
        rfc6381: &[],
        kind: AudioKind::Other,
        aliases: &[],
        load: None,
        track_menu: None,
        info_card: None,
        badge: false,
        direct_play: false,
        baseline: false,
        decoders: None,
        rates: &[],
    };
}

/// The Load declaration of AC-3 (name, read-out code): what the app's converter writes, whatever
/// the source, as well as the format AC-3 itself is declared as.
pub const LOAD_AC3: (&str, u8) = ("AC3", 1);

/// The Load declaration of PCM (name, read-out code): what the app sends where it hands the pipeline
/// PCM (the TV's decoder, a DTS core's IEC 61937 carrier). No source format is declared as it.
pub const LOAD_PCM: (&str, u8) = ("PCM", 5);

/// Every audio format the app takes, one entry per (codec, profile set). The device profile is
/// built from it in one pass ([`Caps::partly_declared_audio`], [`Caps::without_server_formats`]):
/// a codec whose formats are all declared is listed, one with none declared is dropped, and one
/// declared in part is named by profile. A format with no row has no choice of route: Dolby and
/// AAC go to the TV, Opus to its own feed, and MLP and Vorbis, which no route sends on as they are,
/// to the converter, so each is declared whenever this TV or the app takes it.
pub const AUDIO_FORMATS: [AudioFormat; 12] = [
    AudioFormat {
        name: "AAC",
        codecs: &["aac"],
        transcode_rank: Some(2),
        adts: true,
        load: Some(("AAC", 3)),
        direct_play: true,
        baseline: true,
        decoders: Some(Decoders { hardware: &["aac_audiodec", "omxaacdec"], software: &["avdec_aac", "faad"], hardware_family: true }),
        // AAC-LC, HE-AAC and HE-AAC v2, the object types an HLS master names AAC by.
        rfc6381: &[("mp4a.40.2", "aac"), ("mp4a.40.5", "aac"), ("mp4a.40.29", "aac")],
        ..AudioFormat::BASE
    },
    AudioFormat {
        name: "AC-3",
        codecs: &["ac3"],
        transcode_rank: Some(1),
        rfc6381: &[("ac-3", "ac3")],
        load: Some(LOAD_AC3),
        track_menu: Some("Dolby Digital"),
        info_card: Some("AC-3"),
        badge: true,
        direct_play: true,
        baseline: true,
        decoders: Some(Decoders { hardware: &["ac3_audiodec", "omxac3dec"], software: &["avdec_ac3"], hardware_family: true }),
        // The rates the AC-3 encoder takes.
        rates: &[32_000, 44_100, 48_000],
        ..AudioFormat::BASE
    },
    AudioFormat {
        name: "E-AC-3",
        codecs: &["eac3"],
        transcode_rank: Some(0),
        atmos: Some(Atmos::Joc),
        rfc6381: &[("ec-3", "eac3")],
        kind: AudioKind::Eac3,
        aliases: &["ec-3"],
        load: Some(("AC3 PLUS", 2)),
        track_menu: Some("Dolby Digital Plus"),
        info_card: Some("E-AC-3"),
        badge: true,
        direct_play: true,
        baseline: true,
        decoders: Some(Decoders { hardware: &["ac3_audiodec", "omxac3dec"], software: &["avdec_eac3"], hardware_family: true }),
        ..AudioFormat::BASE
    },
    AudioFormat {
        name: "Opus",
        codecs: &["opus"],
        rfc6381: &[("Opus", "opus"), ("opus", "opus")],
        kind: AudioKind::Opus,
        load: Some(("OPUS", 6)),
        track_menu: Some("Opus"),
        decoders: Some(Decoders { hardware: &["opus_audiodec"], software: &["opusdec", "avdec_opus"], hardware_family: false }),
        ..AudioFormat::BASE
    },
    AudioFormat {
        name: "DTS",
        codecs: &["dts"],
        profiles: Profiles::Except(&DTS_HD_PROFILES),
        row: Some(AudioRow::Dts),
        rfc6381: &[("dtsc", "dts"), ("dtse", "dts")],
        kind: AudioKind::Dts,
        aliases: &["dca"],
        transcode_rank: Some(3),
        load: Some(("DTS", 4)),
        track_menu: Some("DTS"),
        badge: true,
        direct_play: true,
        // `avdec_dca` is libav's DTS decoder, FFmpeg's `dca`.
        decoders: Some(Decoders { hardware: &["dts_audiodec", "omxdtsdec"], software: &["avdec_dca"], hardware_family: false }),
        // The rates a DTS core goes out at over the Passthrough route: the IEC 61937 bursts ride
        // LG's stereo PCM input at the core's own rate, and libpf declares only these of them.
        rates: &[32_000, 44_100, 48_000],
        ..AudioFormat::BASE
    },
    AudioFormat {
        name: "DTS-HD",
        codecs: &["dts"],
        profiles: Profiles::Only(&DTS_HD_PROFILES),
        profile_ids: &DTS_HD_PROFILE_IDS,
        row: Some(AudioRow::Dtshd),
        rfc6381: &[("dtsh", "dts"), ("dtsl", "dts")],
        kind: AudioKind::Dts,
        load: Some(("DTS", 4)),
        track_menu: Some("DTS"),
        info_card: Some("DTS-HD"),
        badge: true,
        direct_play: true,
        ..AudioFormat::BASE
    },
    AudioFormat {
        name: "TrueHD",
        codecs: &["truehd"],
        row: Some(AudioRow::Truehd),
        converted: true,
        atmos: Some(Atmos::Profile(30)),
        transcode_rank: Some(4),
        rfc6381: &[("mlpa", "truehd")],
        track_menu: Some("Dolby TrueHD"),
        badge: true,
        ..AudioFormat::BASE
    },
    AudioFormat { name: "MLP", codecs: &["mlp"], converted: true, ..AudioFormat::BASE },
    AudioFormat {
        name: "FLAC",
        codecs: &["flac"],
        row: Some(AudioRow::Lpcm),
        converted: true,
        transcode_rank: Some(5),
        rfc6381: &[("fLaC", "flac")],
        ..AudioFormat::BASE
    },
    AudioFormat {
        name: "ALAC",
        codecs: &["alac"],
        row: Some(AudioRow::Lpcm),
        converted: true,
        rfc6381: &[("alac", "alac")],
        ..AudioFormat::BASE
    },
    AudioFormat {
        name: "Vorbis",
        codecs: &["vorbis"],
        converted: true,
        decoders: Some(Decoders { hardware: &["vorbis_audiodec"], software: &["vorbisdec", "ivorbisdec"], hardware_family: false }),
        ..AudioFormat::BASE
    },
    AudioFormat {
        name: "PCM",
        codecs: &["pcm_s16le", "pcm_s16be", "pcm_s24le", "pcm_s24be", "pcm_s32le", "pcm_bluray", "pcm_dvd"],
        row: Some(AudioRow::Lpcm),
        converted: true,
        info_card: Some("PCM"),
        ..AudioFormat::BASE
    },
];

/// The format of a `codec` track (any spelling) whose profile is `profile`; `None` for audio the
/// app does not take.
pub fn audio_format(codec: &str, profile: &str) -> Option<&'static AudioFormat> {
    let id = audio_codec_id(codec);
    AUDIO_FORMATS.iter().find(|f| f.codecs.contains(&id.as_ref()) && f.profiles.covers(profile))
}

/// Is `codec` one of FFmpeg's raw PCM codecs (`pcm_s16le`, `pcm_f32le`, ...)? The family is open: a
/// name the table does not list (`pcm_u8`) is raw PCM too, which a lookup in [`AUDIO_FORMATS`]
/// would not say.
pub fn is_raw_pcm(codec: &str) -> bool {
    audio_codec_id(codec).starts_with("pcm")
}

/// What the bitstream and route code branches on for a `codec` track (any spelling):
/// [`AudioKind::Other`] for a codec the app does not take.
pub fn audio_kind(codec: &str) -> AudioKind {
    audio_format(codec, "").map_or(AudioKind::Other, |f| f.kind)
}

/// The distinct codecs of the formats `keep` selects, in the table's order.
fn codecs_of(keep: impl Fn(&AudioFormat) -> bool) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for &codec in AUDIO_FORMATS.iter().filter(|f| keep(f)).flat_map(|f| f.codecs) {
        if !out.contains(&codec) {
            out.push(codec);
        }
    }
    out
}

/// The AUDIO codecs the buffer-feed PIPELINE takes as they are: the software half of a two-sided
/// test, what our demuxer and payload path can feed before asking whether this SoC can decode it.
/// The live set is [`Caps::audio`] (this list ∩ the device's own codec table), and the
/// ONE-definition rule lives with it: the Normal routing uses `catalog::is_dp_audio_track` for
/// membership and channel bounds, shared with the device profile. Forced mode instead uses the
/// implemented software feed formats and its separate profile, without conservative device
/// bounds. In the table's order, which is the profile string's.
pub fn dp_audio_codecs() -> Vec<&'static str> {
    codecs_of(|f| f.direct_play)
}

/// Does the pipeline take a track of the canonical codec `id` as it is ([`dp_audio_codecs`])?
pub fn is_dp_audio(id: &str) -> bool {
    AUDIO_FORMATS.iter().any(|f| f.direct_play && f.codecs.contains(&id))
}

/// The AUDIO codecs the app decodes itself and feeds the pipeline as AC-3 (`ff_audio_convert.rs`):
/// lossless and raw formats no webOS decoder takes. A track in one of these direct-plays instead
/// of making the server convert its audio, when the bundled converter loaded
/// ([`Caps::audio_converter`]) and the set decodes AC-3. Names are FFmpeg's, which Jellyfin's
/// `MediaStream.Codec` repeats. Opus is not here: it has its own staged native feed.
pub fn converted_audio_codecs() -> Vec<&'static str> {
    codecs_of(|f| f.converted)
}

/// Does the app's converter take a track of the canonical codec `id` ([`converted_audio_codecs`])?
pub fn is_converted_audio(id: &str) -> bool {
    AUDIO_FORMATS.iter().any(|f| f.converted && f.codecs.contains(&id))
}

/// The AUDIO codecs every webOS set decodes ([`AudioFormat::baseline`]): what [`Caps::assumed`]
/// claims, and the ones a refusal tells nothing about.
pub fn baseline_audio_codecs() -> Vec<&'static str> {
    codecs_of(|f| f.baseline)
}

/// Does every webOS set decode the canonical codec `id` ([`baseline_audio_codecs`])?
pub fn is_baseline_audio(id: &str) -> bool {
    AUDIO_FORMATS.iter().any(|f| f.baseline && f.codecs.contains(&id))
}

/// The rates (Hz) a `codec` track (any spelling) goes out at as it is ([`AudioFormat::rates`]);
/// empty where any rate does.
pub fn audio_rates(codec: &str) -> &'static [u32] {
    audio_format(codec, "").map_or(&[], |f| f.rates)
}

/// Does a track's profile text (Jellyfin's `Profile`, `"Dolby Digital Plus + Dolby Atmos"`) say
/// Dolby Atmos? A substring test rather than an equality: the field is a human-readable
/// composition and the codec half of it varies. Which formats can carry Atmos at all is
/// [`AudioFormat::atmos`].
pub fn profile_names_atmos(profile: &str) -> bool {
    profile.to_ascii_lowercase().contains("atmos")
}

/// The name the track menu and the track lists give a `codec` (any spelling) track: its format's
/// [`AudioFormat::track_menu`]; `None` where the codec is shown as it is named, upper-cased.
pub fn track_menu_name(codec: &str) -> Option<&'static str> {
    audio_format(codec, "").and_then(|f| f.track_menu)
}

/// The name the Info card's audio lines give a `codec` track whose profile is a DTS-HD one or not
/// (`dts_hd`): its format's [`AudioFormat::info_card`]; `None` where the card shows the track
/// menu's name. Any raw PCM codec is PCM there, listed or not ([`is_raw_pcm`]).
pub fn info_card_name(codec: &str, dts_hd: bool) -> Option<&'static str> {
    let format = audio_format_named(codec, dts_hd).or_else(|| is_raw_pcm(codec).then(|| audio_format("pcm_s16le", "")).flatten());
    format.and_then(|f| f.info_card)
}

/// Is a `codec` track (any spelling) of a premium format, worth the Info card's badge?
pub fn is_premium_audio(codec: &str) -> bool {
    audio_format(codec, "").is_some_and(|f| f.badge)
}

/// The Load declaration (name, read-out code) of a `codec` track the pipeline takes as it is
/// (any spelling); `None` for one the Load cannot name.
pub fn audio_load(codec: &str) -> Option<(&'static str, u8)> {
    audio_format(codec, "").and_then(|f| f.load)
}

/// The format a Load declares by `name` ([`AudioFormat::load`]); `None` for a name no format has
/// (PCM, [`LOAD_PCM`], is no source format).
pub fn load_format(name: &str) -> Option<&'static AudioFormat> {
    AUDIO_FORMATS.iter().find(|f| f.load.is_some_and(|(n, _)| n == name))
}

/// What the bitstream and route code branches on for a Load's audio `name`: [`AudioKind::Other`]
/// for one no format has.
pub fn load_kind(name: &str) -> AudioKind {
    load_format(name).map_or(AudioKind::Other, |f| f.kind)
}

/// The Load audio name the diagnostics read-out's `code` stands for; `None` for none declared.
pub fn load_name_for_code(code: u8) -> Option<&'static str> {
    AUDIO_FORMATS.iter().filter_map(|f| f.load).chain([LOAD_PCM]).find(|(_, c)| *c == code).map(|(name, _)| name)
}

/// The format of a `codec` track when only whether its profile is in its codec's named set is
/// known (`named`: for DTS, a DTS-HD profile): a format of [`Profiles::Only`] takes the named
/// tracks, one of [`Profiles::Except`] the others.
pub fn audio_format_named(codec: &str, named: bool) -> Option<&'static AudioFormat> {
    let id = audio_codec_id(codec);
    AUDIO_FORMATS.iter().find(|f| {
        f.codecs.contains(&id.as_ref())
            && match f.profiles {
                Profiles::Any => true,
                Profiles::Only(_) => named,
                Profiles::Except(_) => !named,
            }
    })
}

/// The format of an opened `codec` track whose FFmpeg profile id is `id`
/// (`AVCodecParameters::profile`): [`audio_format`] by [`AudioFormat::profile_ids`].
pub fn audio_format_by_id(codec: &str, id: i32) -> Option<&'static AudioFormat> {
    let codec_id = audio_codec_id(codec);
    let named = AUDIO_FORMATS.iter().any(|f| f.codecs.contains(&codec_id.as_ref()) && f.profile_ids.contains(&id));
    audio_format_named(codec, named)
}

/// The FFmpeg audio codec name an RFC 6381 codec string (an HLS master's `CODECS` entry) names
/// ([`AudioFormat::rfc6381`]); `None` for one not in the table.
pub fn rfc6381_audio(codec: &str) -> Option<&'static str> {
    AUDIO_FORMATS.iter().flat_map(|f| f.rfc6381).find(|(entry, _)| rfc6381_names(entry, codec)).map(|(_, name)| *name)
}

/// RFC 6381 video sample entries with the FFmpeg name the demuxer reports for each. The format
/// table covers audio; video has no table yet, so its codec strings sit here beside it.
const RFC6381_VIDEO: [(&str, &str); 6] =
    [("avc1", "h264"), ("avc3", "h264"), ("hvc1", "hevc"), ("hev1", "hevc"), ("av01", "av1"), ("vp09", "vp9")];

/// The FFmpeg video codec name an RFC 6381 codec string names ([`RFC6381_VIDEO`]).
pub fn rfc6381_video(codec: &str) -> Option<&'static str> {
    RFC6381_VIDEO.iter().find(|(entry, _)| rfc6381_names(entry, codec)).map(|(_, name)| *name)
}

/// Does `codec` match the table's `entry`: an entry with a `.` is matched whole (`mp4a.40.2`), one
/// without by the sample entry before the codec's first `.` (`avc1` names `avc1.640028`).
fn rfc6381_names(entry: &str, codec: &str) -> bool {
    if entry.contains('.') {
        return entry == codec;
    }
    codec.split('.').next() == Some(entry)
}

/// The best [`AudioFormat::transcode_rank`] among a `codec`'s formats (any spelling).
pub fn transcode_rank(codec: &str) -> Option<u8> {
    let id = audio_codec_id(codec);
    AUDIO_FORMATS.iter().filter(|f| f.codecs.contains(&id.as_ref())).filter_map(|f| f.transcode_rank).min()
}

/// Is a track whose profile is `profile` one of the DTS-HD row's ([`DTS_HD_PROFILES`])?
pub fn is_dts_hd_profile(profile: &str) -> bool {
    audio_format("dts", profile).is_some_and(|f| f.row == Some(AudioRow::Dtshd))
}

/// A TV ability a route needs: the only facts that grey a route out (Settings) and send a stored
/// route's track to the server instead (playback). The output (eARC, Digital Sound Output, the
/// receiver's formats) and the track never do: an owner's choice is followed as chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// The audio check found the GStreamer audio output ([`readiness::Readiness::gst_routes`]).
    Gstreamer,
    /// LG's liblxa is there for the app to hook (`player::es_carrier`).
    Liblxa,
    /// The HBR Plugin is installed (`player::es_carrier::hbr_available`).
    HbrPlugin,
    /// The TV decodes DTS ([`dts_decoder_from`]: its codec table, the stored refusals, and its
    /// decoder plugin or a trusted dts_restore_plus).
    DtsDecoder,
}

/// The TV abilities, as read at run time ([`Need`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TvAbilities {
    pub gstreamer: bool,
    pub liblxa: bool,
    pub hbr: bool,
    pub dts_decoder: bool,
    /// liblxa is there, but its DD+ route turned out silent this app run ([`note_liblxa_silent`]).
    /// Greys nothing out; [`playable_route`] goes round it.
    pub liblxa_silent: bool,
}

impl TvAbilities {
    pub fn has(&self, need: Need) -> bool {
        match need {
            Need::Gstreamer => self.gstreamer,
            Need::Liblxa => self.liblxa,
            Need::HbrPlugin => self.hbr,
            Need::DtsDecoder => self.dts_decoder,
        }
    }
}

/// The TV abilities `route` needs, in the order Settings lists them.
pub fn needs(route: AudioRoute) -> &'static [Need] {
    match route {
        AudioRoute::GstPassthrough | AudioRoute::GstLpcm => &[Need::Gstreamer],
        AudioRoute::LiblxaHbr => &[Need::Liblxa, Need::HbrPlugin],
        AudioRoute::Liblxa => &[Need::Liblxa],
        AudioRoute::DecodeOnTv => &[Need::DtsDecoder],
        _ => &[],
    }
}

/// The one judgement: the first ability `route` needs that this TV lacks, `None` when it has them
/// all. Settings greys such a route out; playback sends a stored one's track to the server
/// ([`playable_route`]).
pub fn unmet(route: AudioRoute, tv: &TvAbilities) -> Option<Need> {
    needs(route).iter().copied().find(|n| !tv.has(*n))
}

/// Settings → eARC multichannel sample rates, by default: the rates more than two channels go out
/// at over eARC. A TV's eARC output can play fewer rates than the receiver declares, and nothing on
/// the TV says which: a rate it lacks is silent, while one left out only costs a resample to the
/// next. So the default is the 48 kHz family alone, and the owner ticks more. It goes when a TV's
/// own eARC rates can be read.
pub const EARC_RATES_DEFAULT: [u32; 3] = [48_000, 96_000, 192_000];

/// Settings → E-AC-3 bitrate, for Convert to E-AC-3's 5.1: 2 Mb/s (`high`, the default) or 1 Mb/s
/// (`standard`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Eac3Rate {
    #[default]
    High,
    Standard,
}

static EAC3_STANDARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Settings → E-AC-3 bitrate as last recorded.
pub fn eac3_rate() -> Eac3Rate {
    if EAC3_STANDARD.load(std::sync::atomic::Ordering::Relaxed) { Eac3Rate::Standard } else { Eac3Rate::High }
}

/// Record Settings → E-AC-3 bitrate (restored at boot, written when it changes).
pub fn set_eac3_rate(rate: Eac3Rate) {
    EAC3_STANDARD.store(rate == Eac3Rate::Standard, std::sync::atomic::Ordering::Relaxed);
}

/// The rates a setting can tick, as `sound_output::SAD_RATES` bits.
static EARC_RATES: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0b101_0100);

/// `rates` as `sound_output::SAD_RATES` bits; a rate not among them is dropped.
pub fn rate_bits(rates: &[u32]) -> u8 {
    sound_output::SAD_RATES.iter().enumerate().filter(|(_, r)| rates.contains(r)).fold(0, |bits, (i, _)| bits | (1 << i))
}

/// The rates `bits` names, lowest first.
pub fn rates_of(bits: u8) -> Vec<u32> {
    sound_output::SAD_RATES.iter().enumerate().filter(|(i, _)| bits & (1 << i) != 0).map(|(_, r)| *r).collect()
}

/// Settings → eARC multichannel sample rates as last recorded ([`EARC_RATES_DEFAULT`] until set).
pub fn earc_rates() -> Vec<u32> {
    rates_of(EARC_RATES.load(std::sync::atomic::Ordering::Relaxed))
}

/// Record Settings → eARC multichannel sample rates (restored at boot, written when they change).
pub fn set_earc_rates(rates: &[u32]) {
    EARC_RATES.store(rate_bits(rates), std::sync::atomic::Ordering::Relaxed);
}

static LIBLXA: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static HBR_PLUGIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Record what the player found of LG's liblxa and the HBR Plugin (at boot, and when the plugin is
/// installed or removed): the two [`Need`]s only the player can see.
///
/// See [`note_liblxa_silent`] for a liblxa that is there but turned out not to reach the receiver.
pub fn note_liblxa(liblxa: bool, hbr: bool) {
    LIBLXA.store(liblxa, std::sync::atomic::Ordering::Relaxed);
    HBR_PLUGIN.store(hbr, std::sync::atomic::Ordering::Relaxed);
}

static LIBLXA_SILENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Record that LG's DD+ route did not run in pass-through on this output
/// (`player::es_carrier::silent_route`): for the rest of the app run [`playable_route`] sends the
/// liblxa routes' tracks another way. Not saved, and the owner's choice stays as it is.
pub fn note_liblxa_silent(silent: bool) {
    LIBLXA_SILENT.store(silent, std::sync::atomic::Ordering::Relaxed);
}

/// What [`note_liblxa`] recorded: (liblxa, the HBR Plugin installed).
pub fn noted_liblxa() -> (bool, bool) {
    (LIBLXA.load(std::sync::atomic::Ordering::Relaxed), HBR_PLUGIN.load(std::sync::atomic::Ordering::Relaxed))
}

/// This TV's abilities as last read, under the install's stored native audio refusals `rows`
/// (the ones [`effective_caps`] applies): the audio check, the player's liblxa and HBR Plugin
/// findings, and a DTS decoder ([`dts_decoder_from`]).
///
/// Only where a saved route needs GStreamer ([`routes_need_gstreamer`]) does this wait for the
/// check ([`readiness::get`]); everywhere else it takes a finished result or none, and never blocks.
pub fn tv_abilities(rows: &[Refusal]) -> TvAbilities {
    let refused = learning_firmware()
        .is_some_and(|(_, build)| rows.iter().any(|r| r.watched_on(&build) && audio_codec_id(&r.codec) == "dts"));
    let r = readiness::get(routes_need_gstreamer());
    TvAbilities {
        gstreamer: r.gst_routes(),
        liblxa: LIBLXA.load(std::sync::atomic::Ordering::Relaxed),
        hbr: HBR_PLUGIN.load(std::sync::atomic::Ordering::Relaxed),
        liblxa_silent: LIBLXA_SILENT.load(std::sync::atomic::Ordering::Relaxed),
        dts_decoder: dts_decoder_from(caps().audio_has("dts"), refused,
            DTS_RESTORE_TRUSTED.load(std::sync::atomic::Ordering::Relaxed), crate::tv::decoder_plugin_lacks_dts),
    }
}

/// Does this TV decode DTS? Its codec table lists DTS (`table`), no refusal of a DTS Load is stored
/// for this firmware build (`refused`), and LG's decoder plugin, where the set has one, takes DTS
/// (`plugin_lacks_dts` is asked only when the answer rests on it). The table alone cannot be trusted:
/// an LG G6's (`device_codec_capability_config.json`, dated 2018-03-09, still listing DRA, RA6 and
/// Vorbis) lists `dts`, while its `libgstlgaudiodec.so` names no `audio/x-dts` and its pipeline
/// answers a `DTS` Load with `type=18 num=601`. A set without that plugin keeps the table and the
/// stored refusals. A trusted dts_restore_plus (`restored`: the `dtsrestore` trigger,
/// [`apply_audio_restrictions_with`]) is itself a DTS decoder: it decodes through its own switch
/// (`adecswitch`).
pub fn dts_decoder_from(table: bool, refused: bool, restored: bool, plugin_lacks_dts: impl FnOnce() -> bool) -> bool {
    table && !refused && (restored || !plugin_lacks_dts())
}

/// dts_restore_plus is active and trusted for this run (boot's `dtsrestore` decision).
static DTS_RESTORE_TRUSTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a saved row's route needs GStreamer ([`Need::Gstreamer`]).
pub fn routes_need_gstreamer() -> bool {
    need_gstreamer(AudioRow::ALL.map(audio_route))
}

fn need_gstreamer(routes: [AudioRoute; 4]) -> bool {
    routes.iter().any(|&route| needs(route).contains(&Need::Gstreamer))
}

/// `row`'s `route` as playback follows it: the server's transcode in place of a route this TV cannot
/// take ([`unmet`]), as the app has always done with a format it cannot play. Where liblxa turned
/// out silent this app run ([`note_liblxa_silent`]), its routes' tracks go what is left without it:
/// the DTS core as Passthrough, TrueHD converted to AC-3.
pub fn playable_route(row: AudioRow, route: AudioRoute, tv: &TvAbilities) -> AudioRoute {
    if unmet(route, tv).is_some() {
        AudioRoute::ServerTranscode
    } else if !tv.liblxa_silent || !matches!(route, AudioRoute::Liblxa | AudioRoute::LiblxaHbr) {
        route
    } else if row == AudioRow::Truehd {
        AudioRoute::ConvertAc3
    } else {
        AudioRoute::Passthrough
    }
}

static AUDIO_ROUTES: [std::sync::atomic::AtomicU8; 4] = [const { std::sync::atomic::AtomicU8::new(0) }; 4];

const ROUTES: [AudioRoute; 10] = [
    AudioRoute::GstPassthrough,
    AudioRoute::LiblxaHbr,
    AudioRoute::Liblxa,
    AudioRoute::DecodeOnTv,
    AudioRoute::Passthrough,
    AudioRoute::GstLpcm,
    AudioRoute::TvPcm,
    AudioRoute::ConvertEac3,
    AudioRoute::ConvertAc3,
    AudioRoute::ServerTranscode,
];

/// A row's route as last recorded (restored at boot, written when it changes).
pub fn audio_route(row: AudioRow) -> AudioRoute {
    match AUDIO_ROUTES[row.index()].load(std::sync::atomic::Ordering::Relaxed) {
        0 => row.default_route(),
        at => ROUTES.get(usize::from(at) - 1).copied().unwrap_or_else(|| row.default_route()),
    }
}

/// Record a row's route, and ask where the sound goes (its readings feed PCM's fitting).
pub fn set_audio_route(row: AudioRow, route: AudioRoute) {
    let at = ROUTES.iter().position(|r| *r == route).map_or(0, |i| i as u8 + 1);
    AUDIO_ROUTES[row.index()].store(at, std::sync::atomic::Ordering::Relaxed);
    sound_output::refresh();
}

/// The widest DTS track passthrough admits: a DTS-HD MA or DTS:X 7.1 track, whose 5.1 core is what
/// reaches the receiver (`ff::dts_core_packet`).
pub const DTS_PASSTHROUGH_MAX_CHANNELS: u32 = 8;

const CAPS_TABLE: &str = "/etc/umediaserver/device_codec_capability_config.json";

/// Which first picture a set's Dolby Vision splitter (`libgstdvsplitter.so`, built only when a Load
/// carries a `DolbyHdrInfo` node) takes after its init or a flush. Read by the player at a landing
/// (`route::dv_first_picture`, through the attempt's caps), never by the planner or a server profile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DvFirstPicture {
    /// Any HEVC random access point, a CRA or a BLA included: the default, what [`Caps::assumed`]
    /// and a table read promise. Only a firmware row ([`apply_dv_first_picture`]) takes it away.
    #[default]
    AnyIrap,
    /// Only an IDR (NAL type 19 or 20): every other picture is skipped until one arrives, so a
    /// landing on a CRA after a seek or on a fresh pipeline never produces a picture.
    IdrOnly,
}

/// Firmware families whose Dolby Vision splitter takes only an HEVC IDR first, as read from the
/// firmware images by upstream PlxNative (#1166). `5.6.2-21` (`jhericurl-jimna`) differs from
/// `5.5.0-19` only in the scan's byte table, which admits 16 to 21 there, so it is not named.
pub const DV_IDR_ONLY_FAMILIES: &[(&str, &str)] = &[
    // LG C1, webOS 6.5.3-47: read from the image, not observed hanging on a C1.
    (
        "kisscurl-koli",
        "libgstdvsplitter.so of the 6.5.3-47 image is the same scan as 5.5.0-19's: \
         gst_dvsplitter_chain sends only NAL types 19 and 20 to the branch that sets found_first_IDR, \
         and 16/17/18/21 only bump a counter, so a CRA or BLA first picture is skipped.",
    ),
    // LG CX, webOS 5.5.0-19: observed by the upstream reporter (84 and 16926 'non IDR. skip this
    // buffer' trace lines and no picture after a seek; Dolby Vision Off played the same landings).
    (
        "jhericurl-jervisbay",
        "libgstdvsplitter.so lets only an HEVC IDR (NAL 19 or 20) be the first picture after its init \
         or a FLUSH_STOP; a Profile 8.1 film whose later random access points are CRAs skipped every \
         buffer after a seek and on a resume.",
    ),
];

/// Apply the Dolby Vision first-picture row for `codename` (case-insensitive) to `caps`, returning
/// `true` when a row named it. Not an audio row: no audio debug flag skips it.
pub fn apply_dv_first_picture(caps: &mut Caps, codename: &str) -> bool {
    let hit = !codename.is_empty() && DV_IDR_ONLY_FAMILIES.iter().any(|(c, _)| c.eq_ignore_ascii_case(codename));
    if hit {
        caps.dv_first_picture = DvFirstPicture::IdrOnly;
    }
    hit
}

/// The decode-capability snapshot the playback stack derives from. `OnceLock` for the same
/// reason as `tv::device::Info`: written exactly once, at boot, then read on every play decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caps {
    /// The SoC decodes HEVC. Gates the `hevc` arm of route.rs's direct-play test and the
    /// hevc entries in BOTH profile codec lists (h264 needs no flag — every webOS SoC has it).
    pub hevc: bool,
    /// The video width/height upper bound — the per-axis MIN across the merged H.264 and HEVC
    /// rows, because both consumers apply one bound to EVERY codec at once: the profile's
    /// `*`-scoped limitation (a 1080p-only SoC must tell PMS 1920x1088 so 4K sources transcode
    /// down) and route.rs's local direct-play resolution gate. Taking the HEVC row alone
    /// whenever one existed — as this first shipped — assumed the dev set's shape ("HEVC is the
    /// tighter of the two decoders") as if it were universal: on a SoC with a 4K HEVC decoder
    /// beside 1080p-limited AVC (a real SoC shape) it advertised a 4K bound for h264, and PMS
    /// would direct-play 4K H.264 onto a decoder that cannot handle it — issue #22's over-claim
    /// class, reintroduced by the module built to end it. The dev set's bound is unchanged:
    /// min((4096,2304), (4096,2176)) = (4096,2176).
    pub hevc_max: (u32, u32),
    /// **Per-codec `(maxWidth, maxHeight, maxFrameRate)` as the table states them**, H.264 and HEVC
    /// respectively, duplicate rows MIN-merged per axis, `0` on any axis the table did not say.
    /// Added 2026-09-03 for ONE consumer — `engine::sink_envelope`, the Starfish Load's
    /// `adaptiveStreaming` ceiling — and clamped there only when [`measured`] is true: the assumed
    /// fallback is `(0, 0, 0)` on purpose, so an unreadable table never clamps anything. The
    /// frame rate is the axis `docs/webos10-resource-allocation.md` names as the likely
    /// discriminator on webOS 10 (the raster was not: that set's own table claims 4096x2176 for
    /// H.264 too); this module used to drop it by design, and `hevc_max` above still folds both
    /// codecs into one raster bound for the PMS profile and the direct-play gate, unchanged.
    pub h264_row: (u32, u32, u32),
    pub hevc_row: (u32, u32, u32),
    /// The device table lists a VP9 decoder row. False in `assumed()` and on every table without
    /// the row, which keeps VP9 a server job there. Until VP9 direct play this was a diagnostic
    /// only and `assumed()` claimed it; now it gates the feed, so an unreadable table must not.
    pub vp9: bool,
    /// The VP9 row's (max width, max height, ceil max frame rate), MIN-merged across duplicate
    /// rows; 0 = not stated. Read only when `vp9`.
    pub vp9_row: (u32, u32, u32),
    /// The deepest VP9 bit depth the profile claims: 10 where a 10-bit VP9 stream has been measured
    /// to decode with the right levels AND to reach HDR when its container says PQ, 8 everywhere
    /// else (the table has no bit-depth axis, so this is device evidence, not table data). Only the
    /// webOS 4 family (ACB video path) is measured, so [`vp9_bit_depth_for`] is the one place the
    /// 10 comes from; the assumed profile and a table read on any other set say 8.
    pub vp9_bit_depth: u32,
    /// The device table lists an AV1 decoder row. False in `assumed()` and on every table without
    /// the row, which keeps AV1 a server transcode there. Issue #593.
    pub av1: bool,
    /// The AV1 row's (max width, max height, ceil max frame rate), MIN-merged across duplicate
    /// rows; 0 = not stated. Read only when `av1`.
    pub av1_row: (u32, u32, u32),
    /// The direct-playable AUDIO subset: [`dp_audio_codecs`] (what the pipeline decodes)
    /// intersected with the table's audio rows, in `dp_audio_codecs`'s own URL form/order.
    /// Normal routing reads this and the channel ceilings through `plex::is_dp_audio_track`,
    /// as does its PMS profile. Forced mode starts from the pipeline's feed set with no channel
    /// ceiling and admits DTS only with a DTS row in `audio_channels` (`Caps::forced_feeds_audio`).
    pub audio: String,
    /// Nonzero, per-codec channel ceilings from the device table, duplicate rows MIN-merged.
    /// Missing legacy limits remain unknown; DTS is admitted only with a measured limit.
    pub audio_channels: std::collections::BTreeMap<String, u32>,
    /// Measured-table candidate for the staged Opus feed, capped at stereo. This
    /// is not shipping eligibility: Opus stays outside `audio` until recovery lands.
    pub opus_max_channels: u32,
    /// Hard exclusions from firmware evidence; apply to Forced mode as well.
    pub native_audio_limits: std::collections::BTreeMap<String, u32>,
    /// The bundled converter can turn [`converted_audio_codecs`] into AC-3 on this run
    /// ([`set_audio_converter`]). False in `assumed()` and in the table read; [`effective_caps`]
    /// sets it for a play attempt.
    pub audio_converter: bool,
    /// Which first picture this set's Dolby Vision splitter takes ([`DvFirstPicture`]):
    /// [`DvFirstPicture::AnyIrap`] in [`Caps::assumed`] and in a table read;
    /// [`DvFirstPicture::IdrOnly`] where a [`DV_IDR_ONLY_FAMILIES`] row says so or the
    /// `dvfirstpicture` dev trigger asks. Carried by the attempt's caps; it never reaches the
    /// server profile.
    pub dv_first_picture: DvFirstPicture,
    /// Each [`AudioRow`]'s route as this TV plays it ([`playable_route`] of the owner's choice), by
    /// [`AudioRow::index`]. [`AudioRow::default_route`] in `assumed()` and in the table read; set by
    /// [`effective_caps`].
    pub audio_routes: [AudioRoute; 4],
}

/// The value [`caps`] answers before [`probe`] has run: [`Caps::assumed`].
impl Default for Caps {
    fn default() -> Self {
        Caps::assumed()
    }
}

impl Caps {
    /// The 49SM9000PLA values — the only set ever measured before this module. Byte-for-byte,
    /// these reproduce the profile the app has always sent (the transcoder test pins that), so
    /// an unreadable table changes nothing for any device that was working yesterday.
    pub fn assumed() -> Caps {
        Caps {
            hevc: true,
            hevc_max: (3840, 2176),
            h264_row: (0, 0, 0),
            hevc_row: (0, 0, 0),
            vp9: false,
            vp9_row: (0, 0, 0),
            vp9_bit_depth: 8,
            av1: false,
            av1_row: (0, 0, 0),
            audio: baseline_audio_codecs().join(","),
            audio_channels: Default::default(),
            opus_max_channels: 0,
            native_audio_limits: Default::default(),
            audio_converter: false,
            dv_first_picture: DvFirstPicture::AnyIrap,
            audio_routes: AudioRow::ALL.map(AudioRow::default_route),
        }
    }

    /// Membership test on [`Caps::audio`]. `codec` is any spelling of the name
    /// ([`audio_codec_id`]).
    pub fn audio_has(&self, codec: &str) -> bool {
        let id = audio_codec_id(codec);
        self.audio.split(',').any(|c| c == id)
    }

    /// Is `codec` audio the app converts to AC-3 itself on this attempt? A refusal recorded for it
    /// (`native_audio_limits` 0) withdraws it like a native codec.
    pub fn converts_audio(&self, codec: &str) -> bool {
        let id = audio_codec_id(codec);
        self.audio_converter
            && self.audio_has("ac3")
            && is_converted_audio(&id)
            && self.native_audio_limits.get(id.as_ref()) != Some(&0)
    }

    /// The converter's width bound, under any narrower refusal. An unknown width (0) is the
    /// converter's own to check against the stream it opens; it refuses what it cannot fold.
    fn converted_width_fits(&self, id: &str, channels: i64) -> bool {
        let max = self.native_audio_limits.get(id).copied().unwrap_or(CONVERTED_AUDIO_MAX_CHANNELS)
            .min(CONVERTED_AUDIO_MAX_CHANNELS);
        channels <= i64::from(max)
    }

    /// Local counterpart of the profile's codec-scoped audio.channels limitations.
    pub fn audio_supports(&self, codec: &str, channels: i64) -> bool {
        let id = audio_codec_id(codec);
        if self.converts_audio(&id) {
            return self.converted_width_fits(&id, channels);
        }
        let channels = fed_audio_channels(&id, channels);
        if !self.audio_has(&id) || self.native_audio_limits.get(id.as_ref())
            .is_some_and(|&max| channels <= 0 || channels > i64::from(max)) {
            return false;
        }
        match self.audio_channels.get(id.as_ref()) {
            Some(&limit) => (channels > 0 || id != "dts") && channels <= i64::from(limit),
            None => id != "dts",
        }
    }

    /// Force Direct Play's audio gate: the pipeline's feed formats ([`dp_audio_codecs`]), with
    /// no channel ceiling. DTS additionally needs the evidence Auto asks for
    /// ([`Caps::forced_admits_dts`]). The planner and the forced profile both read this.
    pub fn forced_feeds_audio(&self, codec: &str) -> bool {
        let id = audio_codec_id(codec);
        if self.native_audio_limits.get(id.as_ref()) == Some(&0) {
            return false;
        }
        if self.converts_audio(&id) {
            return true;
        }
        if id == "dts" {
            return self.forced_admits_dts();
        }
        is_dp_audio(&id)
    }

    /// Hard channel exclusions are never bypassed by Force. A constrained
    /// codec needs a stated count, even if its ordinary firmware bound is unknown.
    pub fn forced_supports_audio(&self, codec: &str, channels: i64) -> bool {
        let id = audio_codec_id(codec);
        if self.converts_audio(&id) {
            return self.converted_width_fits(&id, channels);
        }
        let channels = fed_audio_channels(&id, channels);
        self.forced_feeds_audio(&id) && self.native_audio_limits.get(id.as_ref())
            .is_none_or(|&max| channels > 0 && channels <= i64::from(max))
    }

    /// Staged decoder eligibility, used by the explicit pipeline fixture only.
    /// Normal and Forced routes continue to withhold Opus until recovery is ready.
    pub fn native_opus_supports(&self, channels: i64) -> bool {
        channels > 0 && channels <= i64::from(self.opus_max_channels)
            && self.native_audio_limits.get("opus")
                .is_none_or(|&max| channels <= i64::from(max))
    }

    /// A per-fixture, debug entry can explicitly test wider native Opus. It
    /// cannot invent an unread decoder or bypass a decoder ranked off. Ordinary
    /// routes never supply this override and keep the measured stereo ceiling.
    pub fn opus_fixture_supports(&self, channels: i64, allow_wide: bool) -> bool {
        self.native_opus_supports(channels)
            || (allow_wide && (3..=8).contains(&channels) && self.opus_max_channels > 0
                && self.native_audio_limits.get("opus") != Some(&0))
    }

    /// The Forced-mode DTS rule, one predicate so the owner can flip it: the table has a DTS
    /// row with a stated channel count (an absent decoder would hang the Load like #584 instead
    /// of refusing). The channel ceiling itself is not applied.
    pub fn forced_admits_dts(&self) -> bool {
        self.audio_channels.contains_key("dts")
    }

    /// The transcode-target chain's HEAD — the codec the profile asks PMS to ENCODE when a
    /// source must re-encode: `hevc` where the SoC decodes it (keeps 4K + HDR10 through a
    /// transcode), else `h264`. ONE definition on purpose: route.rs's /decision-unreachable
    /// Load-payload guess and retranscode's codec record must name the codec the profile
    /// actually asked the server to produce, and as three hand-copied `if caps().hevc`
    /// expressions they could drift — a Load payload naming a codec the profile never requested
    /// is exactly the payload/output mismatch of docs/plex-pass-audit.md row 1 (issue #22).
    /// `transcoder.rs::profile_for` builds the target list's head from this, and its test pins
    /// the agreement.
    pub fn encode_vcodec(&self) -> &'static str {
        if self.hevc {
            "hevc"
        } else {
            "h264"
        }
    }
}

static CAPS: OnceLock<Caps> = OnceLock::new();
/// Did [`probe`] READ the table, or is [`caps`] returning [`Caps::assumed`]?
///
/// The two are indistinguishable from the values alone — on the 49SM9000PLA they are equal by
/// construction, and on every other set the fallback silently claims that set's profile. The event
/// log says which happened, in one line at boot, and that was enough while a log was the only
/// consumer. It stopped being enough when the diagnostics read-out started printing these values:
/// its output format is a PHOTOGRAPH, from a television nobody here owns, and a panel that prints
/// the dev set's decoder profile as if it had measured the reporter's is the [[silent-instrument-
/// trap]] shape exactly — an instrument that cannot say it did not measure.
///
/// **`false` when `probe` has not run**, which covers host tests as well as a boot that never got
/// here: "not measured" is the honest reading of both.
static MEASURED: OnceLock<bool> = OnceLock::new();

/// What this device decodes. Falls back to [`Caps::assumed`] if [`probe`] has not run — the
/// boot calls it first, so that path exists for host tests, not the TV.
pub fn caps() -> &'static Caps {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(caps) = THREAD_CAPS.with(std::cell::Cell::get) {
        return caps;
    }
    CAPS.get_or_init(Caps::assumed)
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static THREAD_CAPS: std::cell::Cell<Option<&'static Caps>> = const { std::cell::Cell::new(None) };
}

/// Make [`caps`] answer `caps` on THIS test thread until the guard drops (the
/// `i18n::language_on_this_thread_for_test` precedent). Tests run in parallel and the
/// process-wide snapshot is write-once, so a thread-local door is how one test plays a set whose
/// table lists a DTS decoder. The snapshot is leaked: a test-only cost.
#[cfg(any(test, feature = "test-support"))]
pub fn caps_on_this_thread_for_test(caps: Caps) -> CapsGuard {
    let caps: &'static Caps = Box::leak(Box::new(caps));
    CapsGuard(THREAD_CAPS.with(|slot| slot.replace(Some(caps))))
}

#[cfg(any(test, feature = "test-support"))]
pub struct CapsGuard(Option<&'static Caps>);

#[cfg(any(test, feature = "test-support"))]
impl Drop for CapsGuard {
    fn drop(&mut self) {
        THREAD_CAPS.with(|slot| slot.set(self.0));
    }
}

/// The one canonical spelling of an AUDIO codec name, for every comparison between vocabularies:
/// lowercase, with a format's [`AudioFormat::aliases`] (`dca` is `dts`, `ec-3` is `eac3`) mapped
/// onto its codec. Applied at membership ([`Caps::audio_has`]) and at the Load payload; inbound
/// data stays raw (track memory compares the raw string).
pub fn audio_codec_id(codec: &str) -> Cow<'_, str> {
    if codec.bytes().any(|b| b.is_ascii_uppercase()) {
        return Cow::Owned(audio_codec_id(&codec.to_ascii_lowercase()).into_owned());
    }
    match AUDIO_FORMATS.iter().find(|f| f.aliases.contains(&codec)) {
        Some(format) => Cow::Borrowed(format.codecs[0]),
        None => Cow::Borrowed(codec),
    }
}

/// One codec name, canonicalized: the table writes `"H.264"`, `"H.265"`, `"HEVC"`, `"EAC3"`;
/// dropping dots/dashes and case folds the spelling variants ("H265", "E-AC3") onto one key
/// so a firmware's formatting choice cannot un-recognize a codec.
fn canon(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '.' | '-'))
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Per-axis conservative merge: min of the nonzero values, 0 (= the row didn't say) only when
/// neither row said. A row missing its dimensions must not zero out one that has them.
fn min_nz(a: u32, b: u32) -> u32 {
    match (a, b) {
        (0, x) | (x, 0) => x,
        (a, b) => a.min(b),
    }
}

/// The table's shape, structurally: unknown fields (maxBitRate, the license blurb) are
/// ignored by serde, and every field is defaulted so one malformed row degrades to "row said
/// nothing" instead of failing the whole parse. `maxFrameRate` was in that ignored list until
/// 2026-09-03; it is read now for the per-codec rows and nothing else.
#[derive(serde::Deserialize)]
struct Table {
    #[serde(default, rename = "videoCodecs")]
    video_codecs: Vec<VideoRow>,
    #[serde(default, rename = "audioCodecs")]
    audio_codecs: Vec<AudioCodecRow>,
}
#[derive(serde::Deserialize)]
struct VideoRow {
    #[serde(default)]
    name: String,
    #[serde(default, rename = "maxWidth")]
    max_width: u32,
    #[serde(default, rename = "maxHeight")]
    max_height: u32,
    /// A float on the wire is tolerated and rounded UP (59.94 → 60): this is a ceiling the
    /// stream has to fit under, and flooring it would clamp a 59.94 stream to 59. The table on
    /// the dev set writes integers.
    #[serde(default, rename = "maxFrameRate")]
    max_frame_rate: f64,
}
#[derive(serde::Deserialize)]
struct AudioCodecRow {
    #[serde(default)]
    name: String,
    #[serde(default)]
    channels: u32,
}

/// Everything [`probe`] extracts, as a pure function of the file's text — testable without a
/// filesystem. `None` means "this is not a codec table we understand" — bad JSON, no video rows,
/// no H.264 row (every webOS SoC decodes it), or no stated width/height bound — and the caller
/// falls back to [`Caps::assumed`] WHOLE: a misread must never splice assumed numbers into
/// table-derived ones (that is how "(device table)" once logged invented values).
fn parse(s: &str) -> Option<Caps> {
    let t: Table = serde_json::from_str(s).ok()?;
    if t.video_codecs.is_empty() {
        // A table that names no video codec is a shape we misread, not a TV that decodes
        // nothing — fall back whole rather than deriving a client that transcodes everything.
        return None;
    }
    let (mut h264, mut hevc, mut vp9, mut av1) = (false, false, false, false);
    let (mut hevc_wh, mut h264_wh, mut vp9_wh, mut av1_wh) =
        ((0u32, 0u32), (0u32, 0u32), (0u32, 0u32), (0u32, 0u32));
    let (mut hevc_fps, mut h264_fps, mut vp9_fps, mut av1_fps) = (0u32, 0u32, 0u32, 0u32);
    for row in &t.video_codecs {
        let wh = (row.max_width, row.max_height);
        let fps = if row.max_frame_rate.is_finite() && row.max_frame_rate > 0.0 {
            row.max_frame_rate.ceil() as u32
        } else {
            0
        };
        match canon(&row.name).as_str() {
            // "H.265" and "HEVC" are duplicate rows for one decoder — MIN on every axis.
            "h265" | "hevc" => {
                hevc = true;
                hevc_wh = (min_nz(hevc_wh.0, wh.0), min_nz(hevc_wh.1, wh.1));
                hevc_fps = min_nz(hevc_fps, fps);
            }
            "h264" => {
                h264 = true;
                h264_wh = (min_nz(h264_wh.0, wh.0), min_nz(h264_wh.1, wh.1));
                h264_fps = min_nz(h264_fps, fps);
            }
            // VP9 and AV1 are capability bits with their own bounds. Neither feeds `hevc_max`, the
            // H.264 guard or the audio logic: those stay exactly as the table without them
            // computes them.
            "vp9" => {
                vp9 = true;
                vp9_wh = (min_nz(vp9_wh.0, wh.0), min_nz(vp9_wh.1, wh.1));
                vp9_fps = min_nz(vp9_fps, fps);
            }
            "av1" => {
                av1 = true;
                av1_wh = (min_nz(av1_wh.0, wh.0), min_nz(av1_wh.1, wh.1));
                av1_fps = min_nz(av1_fps, fps);
            }
            _ => {}
        }
    }
    // Every webOS SoC decodes H.264, so a table without the row (VP9-only, say) is a misread of
    // the file, not a TV without the codec — and the reject must be WHOLE, like the empty-list
    // guard above: `transcoder.rs`'s profile doc promises exactly that, yet this used to splice
    // `assumed` axes into table-derived ones instead, so probe() logged invented numbers under
    // the "(device table)" provenance tag.
    if !h264 {
        return None;
    }
    // The bound BOTH consumers apply to every codec at once — the per-axis MIN across the two
    // decoders' merged rows, so neither decoder is over-claimed (see the field doc).
    let hevc_max = (min_nz(h264_wh.0, hevc_wh.0), min_nz(h264_wh.1, hevc_wh.1));
    if hevc_max.0 == 0 || hevc_max.1 == 0 {
        // Rows present but no stated bound on some axis: the same misread rule — fall back
        // whole rather than publish half a table's numbers as the device's.
        return None;
    }
    // The pipeline's codecs ∩ the table, keeping [`dp_audio_codecs`]'s order so the profile string
    // stays stable across firmwares that merely reorder their rows.
    let mut audio_channels = std::collections::BTreeMap::new();
    for row in &t.audio_codecs {
        if row.channels > 0 {
            let codec = canon(&row.name);
            let old = audio_channels.get(&codec).copied().unwrap_or(0);
            audio_channels.insert(codec, min_nz(old, row.channels));
        }
    }
    let table_audio: Vec<String> = t.audio_codecs.iter().map(|r| canon(&r.name)).collect();
    let audio: Vec<&str> = dp_audio_codecs()
        .into_iter()
        .filter(|c| table_audio.iter().any(|t| t == c))
        .filter(|c| *c != "dts" || audio_channels.contains_key("dts"))
        .collect();
    let opus_max_channels = if audio.is_empty() { 0 } else {
        audio_channels.get("opus").copied().unwrap_or(2).min(2)
    };
    let audio = if audio.is_empty() {
        // Every webOS SoC decodes AAC; a table naming none of the three is evidence about our
        // reading of it, not about the television. Same reasoning as the empty-video guard.
        Caps::assumed().audio
    } else {
        audio.join(",")
    };
    Some(Caps {
        hevc,
        hevc_max,
        h264_row: (h264_wh.0, h264_wh.1, h264_fps),
        hevc_row: if hevc {
            (hevc_wh.0, hevc_wh.1, hevc_fps)
        } else {
            (0, 0, 0)
        },
        vp9,
        vp9_row: (vp9_wh.0, vp9_wh.1, vp9_fps),
        vp9_bit_depth: 8,
        av1,
        av1_row: (av1_wh.0, av1_wh.1, av1_fps),
        audio,
        audio_channels,
        opus_max_channels,
        native_audio_limits: Default::default(),
        audio_converter: false,
        dv_first_picture: DvFirstPicture::AnyIrap,
        audio_routes: AudioRow::ALL.map(AudioRow::default_route),
    })
}

/// Decoder ranks in the sections the media stack consumes. An absent or
/// malformed measurement remains unknown; it must not invent decoder support.
pub fn parse_gst_ranks(text: &str) -> std::collections::BTreeMap<String, i64> {
    let mut ranks = std::collections::BTreeMap::new();
    let mut wanted = false;
    for line in text.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            wanted = matches!(section.trim(), "rank" | "sw_decoder");
        } else if wanted && !line.starts_with('#') && !line.starts_with(';') {
            if let Some((name, value)) = line.split_once('=') {
                if let Ok(rank) = value.trim().parse::<i64>() {
                    let name = name.trim();
                    if !name.is_empty() { ranks.insert(name.to_owned(), rank); }
                }
            }
        }
    }
    ranks
}

/// Remove capabilities only. Missing ranks leave table evidence unchanged;
/// positive ranks cannot add codecs. Force observes the same explicit exclusions.
pub fn apply_audio_restrictions(caps: &mut Caps, codename: &str, conf: &str) {
    apply_audio_restrictions_with(caps, codename, conf, false);
}

/// Is dts_restore_plus (github.com/josippapez/dts_restore_plus) active on this set? Its install
/// binds its own `gstcool.conf` over LG's, adding `adecswitch` (its decoder switch, rank 320) to
/// `[sw_decoder]`; LG's stock file never names that element. While it is active, its `dtsdec`
/// decodes DTS (or passes it to a receiver) in LG's GStreamer pipeline even where LG ranks its own
/// DTS decoders 0, as on the webOS 25 sets it targets (issue #50).
pub fn dts_restore_active(conf: &str) -> bool {
    parse_gst_ranks(conf).get("adecswitch").is_some_and(|&rank| rank > 0)
}

/// [`apply_audio_restrictions`], and with `trust_dts_restore` a DTS that LG ranks out is kept when
/// [`dts_restore_active`] says dts_restore_plus supplies a decoder. Whether its decoder engages for
/// this app's buffer-stream feed (rather than only LG's own player) is unverified, so the caller
/// passes `true` only under the `dtsrestore` developer trigger until a tester confirms it.
pub fn apply_audio_restrictions_with(caps: &mut Caps, codename: &str, conf: &str, trust_dts_restore: bool) {
    // Upstream #1034: C1 webOS 6.5.3, surround Opus stalls above ~1500-byte
    // packets; Vorbis is refused with type=18 num=200. No broader family claim.
    if codename.eq_ignore_ascii_case("kisscurl-koli") {
        caps.native_audio_limits.insert("opus".into(), 2);
        caps.native_audio_limits.insert("vorbis".into(), 0);
        caps.opus_max_channels = caps.opus_max_channels.min(2);
    }
    let ranks = parse_gst_ranks(conf);
    let restored_dts = trust_dts_restore && dts_restore_active(conf);
    // Per format with ranked decoders: its HARDWARE ones, its SOFTWARE ones, and whether every
    // webOS set decodes it in hardware.
    for format in AUDIO_FORMATS.iter().filter(|f| f.decoders.is_some()) {
        let Some(Decoders { hardware, software, hardware_family }) = format.decoders else { continue };
        let codec = format.codecs[0];
        // #50: when dts_restore_plus supplies the DTS decoder and the dev trigger trusts it, do not
        // withdraw DTS on the LG ranks alone.
        if format.kind == AudioKind::Dts && restored_dts {
            continue;
        }
        let ranked = |names: &[&str]| names.iter().filter_map(|e| ranks.get(*e).copied()).collect::<Vec<i64>>();
        let (hw, sw) = (ranked(hardware), ranked(software));
        let off = |listed: &[i64]| !listed.is_empty() && listed.iter().all(|&rank| rank <= 0);
        // **A software decoder ranked off is not the set refusing the codec.** webOS 11 ranks its
        // libav fallbacks to 0 (`[sw_decoder] avdec_aac=0 avdec_ac3=0 avdec_eac3=0`) because its
        // OpenMAX decoders (`omxaacdec`, `omxac3dec` — sink caps `audio/x-ac3` and `audio/x-eac3`,
        // 1-9 channels, measured on a 2025 QNED, webOS 11.0.0) do the work, and those are
        // registered by the plugin, never named in this file. Reading the software ranks alone
        // withdrew AAC, AC-3 and E-AC-3 — the very format the converter writes — so every
        // conversion to AC-3 was refused. So a codec every set decodes in hardware is withdrawn
        // only when a hardware decoder is named and ranked off (and no software one is ranked on,
        // as before); the others keep reading both lists exactly as before.
        let all: Vec<i64> = hw.iter().chain(&sw).copied().collect();
        let withdrawn = if hardware_family {
            off(&hw) && sw.iter().all(|&rank| rank <= 0)
        } else {
            off(&all)
        };
        if withdrawn {
            caps.native_audio_limits.insert(codec.into(), 0);
        }
    }
    project_audio_limits(caps);
}

/// Fold `native_audio_limits` into the announced set, channel ceilings and the
/// Opus candidate. Idempotent and only ever narrows.
fn project_audio_limits(caps: &mut Caps) {
    let limits = &caps.native_audio_limits;
    caps.audio = caps.audio.split(',').filter(|codec| limits.get(*codec) != Some(&0))
        .collect::<Vec<_>>().join(",");
    for (codec, max) in limits {
        if *max == 0 { caps.audio_channels.remove(codec); }
        else if let Some(channels) = caps.audio_channels.get_mut(codec) {
            *channels = (*channels).min(*max);
        }
    }
    if let Some(max) = limits.get("opus") {
        caps.opus_max_channels = caps.opus_max_channels.min(*max);
    }
}

/// Lower `codec`'s hard limit to `max` (never raise it) and project it.
fn limit_codec(caps: &mut Caps, codec: &str, max: u32) {
    let id = audio_codec_id(codec).into_owned();
    if id.is_empty() {
        return;
    }
    let slot = caps.native_audio_limits.entry(id).or_insert(max);
    *slot = (*slot).min(max);
    project_audio_limits(caps);
}

/// A native audio combination this install watched the pipeline refuse, on one
/// exact firmware build. The install preference owns the stored list; this is
/// the shape a play start applies ([`Caps::minus`], [`effective_caps`]).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Refusal {
    pub codec: String,
    /// The refused track's channel count; 0 when the width was unknown.
    pub channels: u32,
    /// `tv::device::Info::build`. A row says nothing about another build, and a
    /// row with no build (or a set that cannot name its own) applies nowhere.
    pub build: String,
}

impl Refusal {
    pub fn watched_on(&self, build: &str) -> bool {
        !self.build.is_empty() && self.build == build
    }
}

/// What a refusal of a `channels`-wide track leaves of its codec: mono, stereo
/// or an unknown width takes the codec away; a surround refusal keeps stereo.
/// One rule for a stored row ([`Caps::minus`]) and an attempt's own
/// narrowing ([`Caps::without_audio`]).
pub fn refusal_ceiling(channels: u32) -> u32 {
    if channels <= 2 { 0 } else { 2 }
}

impl Caps {
    /// A copy that no longer offers `codec` at `channels` natively. Pure: it
    /// records nothing, so a recovery can narrow an attempt before any proof.
    pub fn without_audio(&self, codec: &str, channels: u32) -> Caps {
        let mut next = self.clone();
        limit_codec(&mut next, codec, refusal_ceiling(channels));
        next
    }

    /// Is `format` declared to the server on this attempt: this TV or the app takes its codec, and
    /// its row (if it has one) does not go to the server's transcode ([`Self::audio_routes`], as
    /// this TV plays them).
    pub fn declares(&self, format: &AudioFormat) -> bool {
        format.codecs.iter().any(|c| self.audio_has(c) || self.converts_audio(c))
            && !self.on_server(format)
    }

    /// Does `format`'s row go to the server's transcode on this attempt?
    fn on_server(&self, format: &AudioFormat) -> bool {
        format.row.is_some_and(|row| self.audio_routes[row.index()] == AudioRoute::ServerTranscode)
    }

    /// Does the server convert a `codec` track on this attempt because of its row (`dts_hd`: its
    /// profile is a DTS-HD one)? The codec alone cannot say: DTS has two rows, and stays declared
    /// while either plays here.
    pub fn track_on_server(&self, codec: &str, dts_hd: bool) -> bool {
        audio_format_named(codec, dts_hd).is_some_and(|format| self.on_server(format))
    }

    /// A copy that no longer offers a codec none of whose [`AUDIO_FORMATS`] is declared under the
    /// rows' `routes` (as playback follows them): the server is asked to convert it rather than
    /// send it as it is. A codec declared in part stays; [`Self::partly_declared_audio`] names it.
    pub fn without_server_formats(&self, routes: &[AudioRoute; 4]) -> Caps {
        let under = Caps { audio_routes: *routes, ..self.clone() };
        let mut next = under.clone();
        for format in &AUDIO_FORMATS {
            for &codec in format.codecs {
                let none = AUDIO_FORMATS.iter().filter(|f| f.codecs.contains(&codec)).all(|f| !under.declares(f));
                // Only a codec this TV or the app would take: one already absent stays as it was.
                if none && (next.audio_has(codec) || next.converts_audio(codec)) {
                    limit_codec(&mut next, codec, 0);
                }
            }
        }
        next
    }

    /// Each codec declared in part on this attempt, with the profiles of the one format of it that
    /// is declared: the device profile names those tracks by `AudioProfile`. Today that is DTS with
    /// one of its two rows on the server.
    pub fn partly_declared_audio(&self) -> Vec<(&'static str, Profiles)> {
        let mut out: Vec<(&'static str, Profiles)> = Vec::new();
        for format in &AUDIO_FORMATS {
            for &codec in format.codecs {
                if out.iter().any(|(c, _)| *c == codec) {
                    continue;
                }
                let group: Vec<&AudioFormat> = AUDIO_FORMATS.iter().filter(|f| f.codecs.contains(&codec)).collect();
                let declared: Vec<&&AudioFormat> = group.iter().filter(|f| self.declares(f)).collect();
                if let [only] = declared.as_slice() {
                    if group.len() > 1 {
                        out.push((codec, only.profiles));
                    }
                }
            }
        }
        out
    }

    /// This value less the stored `rows` watched on `build`. Pure, monotone and
    /// idempotent: it only ever removes.
    /// DTS for a receiver: its core is sent as IEC 61937 bursts in stereo PCM and decoded by the
    /// receiver, so the set's DTS decoder row, its channel ceiling, a decoder ranked off and a
    /// stored refusal of the `DTS` declaration no longer apply. Any width is admitted up to
    /// [`DTS_PASSTHROUGH_MAX_CHANNELS`].
    pub fn with_dts_passthrough(mut self) -> Caps {
        self.native_audio_limits.remove("dts");
        self.audio_channels.insert("dts".into(), DTS_PASSTHROUGH_MAX_CHANNELS);
        if !self.audio_has("dts") {
            self.audio = if self.audio.is_empty() { "dts".into() } else { format!("{},dts", self.audio) };
        }
        self
    }

    pub fn minus(&self, rows: &[Refusal], build: &str) -> Caps {
        let mut next = self.clone();
        for row in rows.iter().filter(|row| row.watched_on(build)) {
            limit_codec(&mut next, &row.codec, refusal_ceiling(row.channels));
        }
        next
    }
}

/// The running firmware identity a refusal is stored and applied under:
/// `(codename, build)`, or `None` when the set does not name both.
pub fn learning_firmware() -> Option<(String, String)> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(identity) = THREAD_FIRMWARE.with(|slot| slot.borrow().clone()) {
        return identity;
    }
    let info = crate::tv::device::info();
    (!info.codename.is_empty() && !info.build.is_empty())
        .then(|| (info.codename.clone(), info.build.clone()))
}

/// One play attempt's capability value: the write-once boot snapshot less the
/// stored refusals watched on this build. A set that cannot name its firmware
/// applies none. Every route gate and the Jellyfin profile of the attempt read
/// this one value; [`caps`] itself never changes.
pub fn effective_caps(rows: &[Refusal]) -> std::sync::Arc<Caps> {
    let boot = caps();
    let mut next = match learning_firmware() {
        Some((_, build)) if !rows.is_empty() => boot.minus(rows, &build),
        _ => boot.clone(),
    };
    next.audio_converter |= AUDIO_CONVERTER.load(std::sync::atomic::Ordering::Relaxed);
    // The stored routes, as chosen; one this TV cannot take sends the track to the server
    // ([`playable_route`], at the start), so DTS is admitted only for a route this TV can take.
    let tv = tv_abilities(rows);
    // The output is read (three bus calls) only when a route needs it; the nudge keeps the next
    // start's reading fresh, and this attempt uses the one already in.
    let next = attempt_caps(next, AudioRow::ALL.map(audio_route), &tv, || {
        sound_output::refresh();
        sound_output::latest().is_receiver()
    });
    std::sync::Arc::new(next)
}

/// `caps` under the rows' `saved` routes on a TV with `tv`'s abilities: each row's route as this
/// TV plays it ([`playable_route`]) decides what is declared. `receiver` says whether the sound goes
/// to a receiver, asked only where a DTS row goes out through the TV's output
/// ([`dts_through_tv_output`]): away from a receiver such a row is the TV's decoder's, and the
/// server's on a TV without one.
fn attempt_caps(caps: Caps, saved: [AudioRoute; 4], tv: &TvAbilities, receiver: impl FnOnce() -> bool) -> Caps {
    let mut playable = AudioRow::ALL.map(|row| playable_route(row, saved[row.index()], tv));
    let dts_rows = [AudioRow::Dts.index(), AudioRow::Dtshd.index()];
    let through_tv = dts_rows.iter().any(|&row| dts_through_tv_output(playable[row]));
    let to_receiver = through_tv && receiver();
    if through_tv && !to_receiver && !tv.dts_decoder {
        for row in dts_rows {
            if dts_through_tv_output(playable[row]) {
                playable[row] = AudioRoute::ServerTranscode;
            }
        }
    }
    let mut next = with_audio_routes(caps, &playable, to_receiver);
    next.audio_routes = playable;
    next
}

/// Does `route` send DTS through the TV's own sound output (Passthrough, Core via Passthrough,
/// liblxa, Core via liblxa, liblxa + HBR Plugin)? Those reach only a receiver: with the sound
/// elsewhere the engine gives the track to the TV's decoder instead (`receiver_ready`), so DTS is
/// admitted past the TV's codec table for them only while the output is a receiver.
pub fn dts_through_tv_output(route: AudioRoute) -> bool {
    matches!(route, AudioRoute::Passthrough | AudioRoute::Liblxa | AudioRoute::LiblxaHbr)
}

/// `caps` under the routes playback follows: DTS admitted past the TV's own codec table when a DTS
/// row sends it on or decodes it in the app (a route through the TV's output only `to_receiver`), and
/// the formats the server transcodes no longer declared ([`Caps::without_server_formats`]).
fn with_audio_routes(caps: Caps, playable: &[AudioRoute; 4], to_receiver: bool) -> Caps {
    let dts_rows = [playable[AudioRow::Dts.index()], playable[AudioRow::Dtshd.index()]];
    let in_app = dts_rows.iter().any(|&r| {
        !matches!(r, AudioRoute::DecodeOnTv | AudioRoute::ServerTranscode) && !dts_through_tv_output(r)
    });
    let through_tv = dts_rows.iter().any(|&r| dts_through_tv_output(r));
    let caps = if in_app || (through_tv && to_receiver) { caps.with_dts_passthrough() } else { caps };
    caps.without_server_formats(playable)
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static THREAD_FIRMWARE: std::cell::RefCell<Option<Option<(String, String)>>> =
        const { std::cell::RefCell::new(None) };
}

/// Make [`learning_firmware`] answer `(codename, build)` on this test thread
/// (empty strings model a set that names neither) until the guard drops.
#[cfg(any(test, feature = "test-support"))]
pub fn firmware_on_this_thread_for_test(codename: &str, build: &str) -> FirmwareGuard {
    let identity = (!codename.is_empty() && !build.is_empty())
        .then(|| (codename.to_owned(), build.to_owned()));
    FirmwareGuard(THREAD_FIRMWARE.with(|slot| slot.replace(Some(identity))))
}

#[cfg(any(test, feature = "test-support"))]
pub struct FirmwareGuard(Option<Option<(String, String)>>);

#[cfg(any(test, feature = "test-support"))]
impl Drop for FirmwareGuard {
    fn drop(&mut self) {
        THREAD_FIRMWARE.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

/// The VP9 bit depth to claim on a set running webOS `major` (0 = unknown). 10 on webOS 1 to 4, the
/// ACB video path, where the dev set (4.x) decoded a 10-bit Profile 2 stream with correct levels and a
/// PQ-tagged one switched the panel to HDR through `player::vp9_hdr`. 8 on every other set: on webOS 5+
/// there is no ACB, so `vp9_hdr` sends nothing, and whether a PQ VP9 stream reaches HDR there is
/// unknown, which means a 10-bit file might direct-play with washed-out colour where the server
/// would have converted it correctly.
pub fn vp9_bit_depth_for(major: u32) -> u32 {
    if (1..=4).contains(&major) {
        10
    } else {
        8
    }
}

/// Read the table once and log what was derived. Called at boot right after `webos::probe`,
/// before anything can fail; safe when the file does not exist (older/odd firmware → assumed).
pub fn probe() {
    let mut measured = false;
    let caps = match std::fs::read_to_string(CAPS_TABLE) {
        Ok(s) => match parse(&s) {
            Some(c) => {
                measured = true;
                let av1_row = if c.av1 {
                    format!(" av1={}x{}@{}", c.av1_row.0, c.av1_row.1, c.av1_row.2)
                } else {
                    String::new()
                };
                let vp9_row = if c.vp9 {
                    format!(" vp9={}x{}@{}", c.vp9_row.0, c.vp9_row.1, c.vp9_row.2)
                } else {
                    String::new()
                };
                let mut c = c;
                c.vp9_bit_depth = vp9_bit_depth_for(crate::tv::device::info().major);
                nj_base::eventlog::log(&format!(
                    "devcaps: hevc={} {}x{} vp9={} av1={} audio={} rows: h264={}x{}@{} hevc={}x{}@{}{vp9_row}{av1_row} vp9bits={} (device table)",
                    c.hevc,
                    c.hevc_max.0,
                    c.hevc_max.1,
                    c.vp9,
                    c.av1,
                    c.audio,
                    c.h264_row.0,
                    c.h264_row.1,
                    c.h264_row.2,
                    c.hevc_row.0,
                    c.hevc_row.1,
                    c.hevc_row.2,
                    c.vp9_bit_depth
                ));
                c
            }
            None => {
                nj_base::eventlog::log(&format!(
                    "devcaps: {CAPS_TABLE} unparseable — assuming the 49SM9000PLA profile"
                ));
                Caps::assumed()
            }
        },
        Err(e) => {
            nj_base::eventlog::log(&format!(
                "devcaps: {CAPS_TABLE} unreadable ({e}) — assuming the 49SM9000PLA profile"
            ));
            Caps::assumed()
        }
    };
    let mut caps = caps;
    let ranks = std::fs::read_to_string("/etc/gst/gstcool.conf").unwrap_or_default();
    let dts_restore = dts_restore_active(&ranks);
    #[cfg(feature = "devtriggers")]
    let trust_dts_restore = dts_restore && nj_base::devtrig::flag("dtsrestore");
    #[cfg(not(feature = "devtriggers"))]
    let trust_dts_restore = false;
    if dts_restore {
        nj_base::eventlog::log(&format!(
            "devcaps: dts_restore_plus is active (adecswitch in gstcool.conf); its DTS decoder {}",
            if trust_dts_restore { "is trusted for this run" } else { "is not used (unverified for buffer-stream playback)" }
        ));
    }
    DTS_RESTORE_TRUSTED.store(trust_dts_restore, std::sync::atomic::Ordering::Relaxed);
    apply_audio_restrictions_with(&mut caps, &crate::tv::device::info().codename, &ranks, trust_dts_restore);
    if apply_dv_first_picture(&mut caps, &crate::tv::device::info().codename) {
        nj_base::eventlog::log("devcaps: dv-first-picture=idr (this firmware's Dolby Vision splitter takes only an IDR first)");
    }
    // `dvfirstpicture` (a file holding `idr` or `any`) overrides the firmware row for this run: `idr`
    // forces it on, to exercise the landing guard on a set no row names; `any` forces it off, so the
    // no-picture watch can be exercised on a set a row covers.
    match nj_base::devtrig::read("dvfirstpicture").as_deref() {
        Some("idr") => caps.dv_first_picture = DvFirstPicture::IdrOnly,
        Some("any") => caps.dv_first_picture = DvFirstPicture::AnyIrap,
        _ => {}
    }
    nj_base::eventlog::log(&format!(
        "devcaps: audio policy audio={} staged_opus_max={} limits={:?}",
        caps.audio, caps.opus_max_channels, caps.native_audio_limits,
    ));
    let _ = MEASURED.set(measured);
    let _ = CAPS.set(caps);
}

/// Whether [`caps`] reflects THIS set's table or the assumed profile — see [`MEASURED`].
pub fn measured() -> bool {
    *MEASURED.get().unwrap_or(&false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What each surface names a format, as it did before the names moved into the table.
    #[test]
    fn each_surface_has_its_own_name_column() {
        for (codec, menu, card, dts_hd, badge) in [
            ("truehd", Some("Dolby TrueHD"), None, false, true),
            ("eac3", Some("Dolby Digital Plus"), Some("E-AC-3"), false, true),
            ("ec-3", Some("Dolby Digital Plus"), Some("E-AC-3"), false, true),
            ("ac3", Some("Dolby Digital"), Some("AC-3"), false, true),
            ("dts", Some("DTS"), None, false, true),
            ("dts", Some("DTS"), Some("DTS-HD"), true, true),
            ("dca", Some("DTS"), None, false, true),
            ("opus", Some("Opus"), None, false, false),
            ("aac", None, None, false, false),
            ("flac", None, None, false, false),
            ("alac", None, None, false, false),
            ("vorbis", None, None, false, false),
            ("mlp", None, None, false, false),
            ("mp3", None, None, false, false),
            ("pcm_s16le", None, Some("PCM"), false, false),
            ("pcm_bluray", None, Some("PCM"), false, false),
            ("pcm_u8", None, Some("PCM"), false, false),
            ("pcm_f32le", None, Some("PCM"), true, false),
            ("", None, None, false, false),
        ] {
            assert_eq!(track_menu_name(codec), menu, "{codec:?} track menu");
            assert_eq!(info_card_name(codec, dts_hd), card, "{codec:?} Info card");
            assert_eq!(is_premium_audio(codec), badge, "{codec:?} badge");
        }
    }

    /// Every Load declaration, by codec in any spelling and by read-out code; the converter's AC-3
    /// and PCM are the two constants beside the table.
    #[test]
    fn load_declarations_come_from_the_table() {
        for (codec, load) in [
            ("ac3", Some(("AC3", 1))), ("AC3", Some(("AC3", 1))), ("eac3", Some(("AC3 PLUS", 2))), ("ec-3", Some(("AC3 PLUS", 2))),
            ("aac", Some(("AAC", 3))), ("dts", Some(("DTS", 4))), ("dca", Some(("DTS", 4))), ("DTS", Some(("DTS", 4))),
            ("opus", Some(("OPUS", 6))), ("OPUS", Some(("OPUS", 6))),
            ("truehd", None), ("flac", None), ("pcm_s16le", None), ("mp3", None), ("", None),
        ] {
            assert_eq!(audio_load(codec), load, "{codec:?}");
        }
        for (code, name) in [(1, Some("AC3")), (2, Some("AC3 PLUS")), (3, Some("AAC")), (4, Some("DTS")), (5, Some("PCM")), (6, Some("OPUS")),
            (0, None), (7, None), (255, None)] {
            assert_eq!(load_name_for_code(code), name, "code {code}");
        }
        assert_eq!((LOAD_AC3, LOAD_PCM), (("AC3", 1), ("PCM", 5)));
        for (name, kind) in [("DTS", AudioKind::Dts), ("AC3 PLUS", AudioKind::Eac3), ("OPUS", AudioKind::Opus),
            ("AC3", AudioKind::Other), ("AAC", AudioKind::Other), ("PCM", AudioKind::Other), ("", AudioKind::Other)] {
            assert_eq!(load_kind(name), kind, "{name:?}");
        }
        assert_eq!(load_format("PCM"), None);
        assert_eq!(load_format("AC3 PLUS").map(|f| f.codecs[0]), Some("eac3"));
    }

    /// The kinds the bitstream and route code branches on, in every spelling the app is handed; a
    /// codec outside the table is `Other`, and raw PCM is an open family.
    #[test]
    fn audio_kinds_cover_every_spelling() {
        for (codec, kind) in [
            ("opus", AudioKind::Opus), ("OPUS", AudioKind::Opus), ("Opus", AudioKind::Opus),
            ("eac3", AudioKind::Eac3), ("EAC3", AudioKind::Eac3), ("ec-3", AudioKind::Eac3),
            ("dts", AudioKind::Dts), ("DTS", AudioKind::Dts), ("dca", AudioKind::Dts),
            ("ac3", AudioKind::Other), ("aac", AudioKind::Other), ("truehd", AudioKind::Other),
            ("flac", AudioKind::Other), ("mp3", AudioKind::Other), ("", AudioKind::Other),
        ] {
            assert_eq!(audio_kind(codec), kind, "{codec}");
        }
        for codec in ["pcm_s16le", "PCM_S24BE", "pcm_u8", "pcm_f32le"] {
            assert!(is_raw_pcm(codec), "{codec}");
        }
        for codec in ["flac", "alac", "truehd", ""] {
            assert!(!is_raw_pcm(codec), "{codec}");
        }
    }

    /// The lists the table derives are the literals they replaced: the pipeline's codecs, the
    /// converter's (in the order the device profile writes them), and the ones every set decodes.
    #[test]
    fn the_derived_codec_lists_are_the_old_literals() {
        assert_eq!(dp_audio_codecs().join(","), "aac,ac3,eac3,dts");
        assert_eq!(
            converted_audio_codecs().join(","),
            "truehd,mlp,flac,alac,vorbis,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_bluray,pcm_dvd"
        );
        assert_eq!(baseline_audio_codecs().join(","), "aac,ac3,eac3");
        assert_eq!(Caps::assumed().audio, "aac,ac3,eac3");
        for id in ["aac", "ac3", "eac3", "dts"] {
            assert!(is_dp_audio(id), "{id}");
        }
        for id in ["opus", "truehd", "flac", "dca", "DTS", ""] {
            assert!(!is_dp_audio(id), "{id:?}: membership takes the canonical id");
        }
        for id in ["truehd", "mlp", "flac", "alac", "vorbis", "pcm_s16le", "pcm_s16be", "pcm_s24le", "pcm_s24be", "pcm_s32le", "pcm_bluray", "pcm_dvd"] {
            assert!(is_converted_audio(id), "{id}");
        }
        for id in ["aac", "ac3", "eac3", "dts", "opus", "pcm_u8", "mp3", ""] {
            assert!(!is_converted_audio(id), "{id:?}");
        }
        for id in ["aac", "ac3", "eac3"] {
            assert!(is_baseline_audio(id), "{id}");
        }
        for id in ["dts", "opus", "truehd", "flac", "vorbis", "mp3", ""] {
            assert!(!is_baseline_audio(id), "{id:?}");
        }
    }

    /// The rates the AC-3 encoder takes and a DTS core goes out at, from the table; none for a format
    /// any rate fits. Profile text says Atmos in any case, and only there.
    #[test]
    fn rates_and_atmos_text_come_from_the_table() {
        assert_eq!(audio_rates("ac3"), [32_000, 44_100, 48_000]);
        assert_eq!(audio_rates("dts"), [32_000, 44_100, 48_000]);
        assert_eq!(audio_rates("dca"), [32_000, 44_100, 48_000]);
        for codec in ["eac3", "aac", "truehd", "mp3", ""] {
            assert!(audio_rates(codec).is_empty(), "{codec:?}");
        }
        for profile in ["Dolby Digital Plus + Dolby Atmos", "dolby truehd + dolby atmos", "ATMOS", "Atmos"] {
            assert!(profile_names_atmos(profile), "{profile:?}");
        }
        for profile in ["", "DTS-HD MA", "LC", "Dolby Digital Plus"] {
            assert!(!profile_names_atmos(profile), "{profile:?}");
        }
    }

    /// Every format with ranked decoders, as the restrictions read them (the codecs and ranks that
    /// withdraw one are pinned by the `apply_audio_restrictions` tests).
    #[test]
    fn the_decoder_ranks_name_the_codecs_they_always_did() {
        let named: Vec<(&str, bool)> = AUDIO_FORMATS
            .iter()
            .filter_map(|f| Some((f.codecs[0], f.decoders?.hardware_family)))
            .collect();
        assert_eq!(
            named,
            [("aac", true), ("ac3", true), ("eac3", true), ("opus", false), ("dts", false), ("vorbis", false)]
        );
    }

    /// Every row has a format, and each of FFmpeg's DTS profile names belongs to one of the two DTS
    /// formats.
    #[test]
    fn the_format_table_matches_the_converter_and_the_rows() {
        for row in AudioRow::ALL {
            assert!(AUDIO_FORMATS.iter().any(|f| f.row == Some(row)), "{row:?}");
        }
        for profile in ["DTS", "DTS-ES", "DTS 96/24", "DTS Express", ""] {
            assert_eq!(audio_format("dts", profile).map(|f| f.row), Some(Some(AudioRow::Dts)), "{profile:?}");
            assert!(!is_dts_hd_profile(profile), "{profile:?}");
        }
        for profile in DTS_HD_PROFILES {
            assert_eq!(audio_format("dts", profile).map(|f| f.row), Some(Some(AudioRow::Dtshd)), "{profile}");
            assert!(is_dts_hd_profile(&profile.to_ascii_lowercase()), "{profile}: any case");
        }
        assert_eq!(audio_format("mlp", "").map(|f| f.row), Some(None), "MLP has no row");
        assert_eq!(audio_format("mp3", ""), None);
    }

    /// A conversion's audio list is E-AC-3, AC-3, AAC, then DTS, TrueHD, FLAC (`transcode_rank`), any
    /// spelling.
    #[test]
    fn the_transcode_rank_puts_eac3_first() {
        let mut ranked: Vec<(u8, &str)> =
            AUDIO_FORMATS.iter().filter_map(|f| Some((f.transcode_rank?, f.codecs[0]))).collect();
        ranked.sort_unstable();
        assert_eq!(ranked.iter().map(|(_, c)| *c).collect::<Vec<_>>(), ["eac3", "ac3", "aac", "dts", "truehd", "flac"]);
        assert_eq!(transcode_rank("ec-3"), Some(0));
        assert_eq!(transcode_rank("dca"), Some(3));
        assert_eq!(transcode_rank("alac"), None);
    }

    /// An opened stream's FFmpeg profile id finds the same format as Jellyfin's profile name: the
    /// DTS-HD ids are the DTS-HD format's, every other DTS id (core, ES, 96/24, Express, unknown)
    /// the DTS format's; TrueHD signals Atmos by its profile id, E-AC-3 by its first frame's JOC.
    #[test]
    fn an_opened_streams_profile_id_finds_its_format() {
        for f in &AUDIO_FORMATS {
            match f.profiles {
                Profiles::Only(names) => assert_eq!(f.profile_ids.len(), names.len(), "{}", f.name),
                _ => assert!(f.profile_ids.is_empty(), "{}: ids only name an Only format's profiles", f.name),
            }
        }
        for (name, id) in DTS_HD_PROFILES.iter().zip(DTS_HD_PROFILE_IDS) {
            assert_eq!(audio_format_by_id("dts", id), audio_format("dts", name), "{name} = {id}");
            assert_eq!(audio_format_by_id("dts", id).map(|f| f.row), Some(Some(AudioRow::Dtshd)), "{id}");
        }
        for id in [20, 30, 40, 70, -99] {
            assert_eq!(audio_format_by_id("dts", id).map(|f| f.row), Some(Some(AudioRow::Dts)), "{id}");
        }
        assert_eq!(audio_format_by_id("truehd", 30).and_then(|f| f.atmos), Some(Atmos::Profile(30)));
        assert_eq!(audio_format_by_id("eac3", -99).and_then(|f| f.atmos), Some(Atmos::Joc));
        assert_eq!(audio_format_by_id("ac3", -99).and_then(|f| f.atmos), None);
        let adts: Vec<&str> = AUDIO_FORMATS.iter().filter(|f| f.adts).map(|f| f.name).collect();
        assert_eq!(adts, ["AAC"]);
    }

    /// Each RFC 6381 string names one of its format's codecs, no string is named twice, and the
    /// audio and video strings do not overlap.
    #[test]
    fn rfc6381_strings_name_the_demuxers_codecs() {
        let mut seen = std::collections::BTreeSet::new();
        for f in &AUDIO_FORMATS {
            for (entry, codec) in f.rfc6381 {
                assert!(f.codecs.contains(codec), "{}: {entry} names {codec}", f.name);
                assert!(seen.insert(*entry), "{entry} twice");
                assert_eq!(rfc6381_video(entry), None, "{entry}");
            }
        }
        for (codec, name) in [("mp4a.40.2", "aac"), ("mp4a.40.5", "aac"), ("ec-3", "eac3"), ("dtsh", "dts"), ("mlpa", "truehd"), ("alac", "alac")] {
            assert_eq!(rfc6381_audio(codec), Some(name), "{codec}");
        }
        for codec in ["mp4a.40", "mp4a.40.34", "mp4a.6B", "dvh1.08.06", "avc1.640028"] {
            assert_eq!(rfc6381_audio(codec), None, "{codec}");
        }
        assert_eq!(rfc6381_video("hvc1.2.4.L153.B0"), Some("hevc"));
        assert_eq!(rfc6381_video("dvh1.08.06"), None);
    }

    /// One pass over the table: a codec whose formats are all or none declared is not named; DTS
    /// with one row on the server is named by the profiles of the format still declared.
    #[test]
    fn a_codec_declared_in_part_is_named_by_its_declared_formats_profiles() {
        use AudioRoute::*;
        let with = |dts, dtshd| {
            let mut routes = AudioRow::ALL.map(AudioRow::default_route);
            routes[AudioRow::Dts.index()] = dts;
            routes[AudioRow::Dtshd.index()] = dtshd;
            converting_caps().without_server_formats(&routes)
        };
        assert_eq!(with(DecodeOnTv, ServerTranscode).partly_declared_audio(), [("dts", Profiles::Except(&DTS_HD_PROFILES))]);
        assert_eq!(with(ServerTranscode, DecodeOnTv).partly_declared_audio(), [("dts", Profiles::Only(&DTS_HD_PROFILES))]);
        assert!(with(ServerTranscode, ServerTranscode).partly_declared_audio().is_empty());
        assert!(!with(ServerTranscode, ServerTranscode).audio_has("dts"), "no DTS format declared: dts dropped");
        assert!(with(DecodeOnTv, DecodeOnTv).partly_declared_audio().is_empty());
    }

    fn converting_caps() -> Caps {
        Caps { audio: "aac,ac3,eac3,dts".into(), audio_converter: true, ..Caps::assumed() }
    }

    /// A row saved to a route this TV lacks plays through the server, and the attempt's caps say
    /// so: the DTS-HD row on liblxa + HBR Plugin, on a TV with neither, reads as Server transcode.
    #[test]
    fn a_row_saved_to_a_route_the_tv_lacks_reads_as_the_server() {
        let mut saved = AudioRow::ALL.map(AudioRow::default_route);
        saved[AudioRow::Dtshd.index()] = AudioRoute::LiblxaHbr;
        let caps = attempt_caps(converting_caps(), saved, &TvAbilities::default(), || false);
        assert_eq!(caps.audio_routes[AudioRow::Dtshd.index()], AudioRoute::ServerTranscode);
    }

    /// MLP has no row (no route sends it on as itself): the converter decodes it whatever the TrueHD
    /// row says, so sending TrueHD to the server leaves it declared.
    #[test]
    fn mlp_stays_declared_when_the_truehd_row_goes_to_the_server() {
        let mut saved = AudioRow::ALL.map(AudioRow::default_route);
        saved[AudioRow::Truehd.index()] = AudioRoute::ServerTranscode;
        let tv = TvAbilities { dts_decoder: true, ..TvAbilities::default() };
        let caps = attempt_caps(converting_caps(), saved, &tv, || false);
        assert!(!caps.converts_audio("truehd"), "TrueHD goes to the server");
        assert!(caps.converts_audio("mlp"), "MLP is still decoded by the app");
    }

    #[test]
    fn the_earc_rates_setting_keeps_only_rates_a_descriptor_names() {
        assert_eq!(rates_of(rate_bits(&EARC_RATES_DEFAULT)), EARC_RATES_DEFAULT.to_vec());
        assert_eq!(rates_of(rate_bits(&[192_000, 32_000, 50_000])), vec![32_000, 192_000]);
        assert_eq!(rate_bits(&EARC_RATES_DEFAULT), 0b101_0100, "the stored default");
    }

    #[test]
    fn each_row_lists_its_routes_and_defaults_to_what_the_app_always_did() {
        use AudioRoute::*;
        assert_eq!(AudioRow::Truehd.choices(), &[GstPassthrough, LiblxaHbr, GstLpcm, TvPcm, ConvertEac3, ConvertAc3, ServerTranscode]);
        assert_eq!(AudioRow::Dts.choices(), &[GstPassthrough, Liblxa, DecodeOnTv, Passthrough, GstLpcm, TvPcm, ConvertEac3, ConvertAc3, ServerTranscode]);
        assert_eq!(AudioRow::Dtshd.choices(), &[GstPassthrough, LiblxaHbr, GstLpcm, TvPcm, Liblxa, DecodeOnTv, Passthrough, ConvertEac3, ConvertAc3, ServerTranscode]);
        assert_eq!(AudioRow::Lpcm.choices(), &[GstLpcm, TvPcm, ConvertEac3, ConvertAc3, ServerTranscode]);
        for row in AudioRow::ALL {
            assert!(row.choices().contains(&row.default_route()), "{row:?}");
        }
        assert_eq!(AudioRow::ALL.map(AudioRow::default_route), [ConvertAc3, DecodeOnTv, DecodeOnTv, ConvertAc3]);
        for route in ROUTES {
            let stored = serde_json::to_string(&route).unwrap();
            assert_eq!(serde_json::from_str::<AudioRoute>(&stored).unwrap(), route, "{stored}");
        }
        assert!(serde_json::from_str::<AudioRoute>(r#""auto""#).is_err(), "no Automatic in this build");
    }

    #[test]
    fn only_a_saved_gstreamer_route_makes_the_check_needed() {
        use AudioRoute::*;
        assert!(!need_gstreamer(AudioRow::ALL.map(AudioRow::default_route)), "the default configuration");
        assert!(!need_gstreamer([LiblxaHbr, Liblxa, Passthrough, ConvertAc3]));
        assert!(need_gstreamer([ConvertAc3, DecodeOnTv, GstPassthrough, ConvertAc3]));
        assert!(need_gstreamer([ConvertAc3, DecodeOnTv, DecodeOnTv, GstLpcm]));
    }

    #[test]
    fn only_the_four_tv_abilities_grey_a_route_out_or_send_it_to_the_server() {
        use AudioRoute::*;
        let all = TvAbilities { gstreamer: true, liblxa: true, hbr: true, dts_decoder: true, ..TvAbilities::default() };
        for row in AudioRow::ALL {
            for &route in row.choices() {
                assert_eq!(unmet(route, &all), None, "{row:?} {route:?}");
                assert_eq!(playable_route(row, route, &all), route);
            }
        }
        let g6 = TvAbilities { gstreamer: true, ..TvAbilities::default() };
        let c1 = TvAbilities { liblxa: true, ..TvAbilities::default() };
        #[rustfmt::skip]
        let table: &[(AudioRoute, TvAbilities, Option<Need>)] = &[
            (GstPassthrough, g6, None), (GstPassthrough, c1, Some(Need::Gstreamer)),
            (GstLpcm, c1, Some(Need::Gstreamer)),
            (LiblxaHbr, g6, Some(Need::Liblxa)), (LiblxaHbr, c1, Some(Need::HbrPlugin)),
            (LiblxaHbr, TvAbilities { hbr: true, ..c1 }, None),
            (Liblxa, c1, None), (Liblxa, g6, Some(Need::Liblxa)),
            (DecodeOnTv, g6, Some(Need::DtsDecoder)), (DecodeOnTv, TvAbilities { dts_decoder: true, ..g6 }, None),
            (Passthrough, TvAbilities::default(), None), (TvPcm, TvAbilities::default(), None),
            (ConvertEac3, TvAbilities::default(), None), (ConvertAc3, TvAbilities::default(), None),
            (ServerTranscode, TvAbilities::default(), None),
        ];
        for (route, tv, want) in table {
            assert_eq!(unmet(*route, tv), *want, "{route:?} on {tv:?}");
            assert_eq!(playable_route(AudioRow::Dtshd, *route, tv), if want.is_some() { ServerTranscode } else { *route }, "{route:?}");
        }
        assert_eq!(needs(LiblxaHbr), &[Need::Liblxa, Need::HbrPlugin], "listed in this order");
    }

    /// Where liblxa turned out silent, its routes play what they did in the releases before the rows:
    /// DTS as the PCM core, declared as before, TrueHD converted in the app; no other route moves.
    #[test]
    fn a_silent_liblxa_leaves_dts_to_passthrough_and_truehd_to_the_converter() {
        use AudioRoute::*;
        let tv = TvAbilities { liblxa: true, hbr: true, liblxa_silent: true, ..TvAbilities::default() };
        let caps = attempt_caps(converting_caps(), [LiblxaHbr, Liblxa, LiblxaHbr, ConvertAc3], &tv, || true);
        assert_eq!(caps.audio_routes, [ConvertAc3, Passthrough, Passthrough, ConvertAc3]);
        assert!(caps.audio_has("dts") && caps.converts_audio("truehd") && caps.partly_declared_audio().is_empty());
        for row in AudioRow::ALL {
            for &route in row.choices().iter().filter(|r| !matches!(r, Liblxa | LiblxaHbr)) {
                assert_eq!(playable_route(row, route, &tv), playable_route(row, route, &TvAbilities { liblxa_silent: false, ..tv }), "{row:?} {route:?}");
            }
        }
        assert_eq!(playable_route(AudioRow::Dts, Liblxa, &TvAbilities { liblxa: false, ..tv }), ServerTranscode, "never there: the server");
    }

    /// LG's decoder plugin decides where the set has one: without the DTS caps in it the TV has no
    /// DTS decoder, whatever its table says. It is read only when the answer rests on it.
    #[test]
    fn a_decoder_plugin_without_dts_takes_the_dts_decoder_away() {
        let unread = || -> bool { panic!("the plugin was read") };
        assert!(!dts_decoder_from(true, false, false, || true), "an LG G6");
        assert_eq!(unmet(AudioRoute::DecodeOnTv, &TvAbilities { dts_decoder: false, ..Default::default() }), Some(Need::DtsDecoder));
        assert!(dts_decoder_from(true, false, false, || false), "a plugin with DTS, or none: the table");
        assert!(!dts_decoder_from(false, false, false, unread), "a table without DTS");
        assert!(!dts_decoder_from(true, true, true, unread), "a stored refusal still counts");
        assert!(dts_decoder_from(true, false, true, unread), "a trusted dts_restore_plus decodes DTS itself");
    }

    /// A TV whose table lists DTS but whose pipeline refused a DTS Load on this build has no DTS
    /// decoder: System and Core via System read as unavailable. A refusal from another build, or a
    /// set that cannot name its build, changes nothing.
    #[test]
    fn a_dts_refusal_on_this_build_takes_the_dts_decoder_away() {
        let with_dts = Caps { audio: "aac,ac3,eac3,dts".into(), ..Caps::assumed() };
        let _caps = caps_on_this_thread_for_test(with_dts);
        let refused = |build: &str| Refusal { codec: "dts".into(), channels: 6, build: build.into() };
        let _fw = firmware_on_this_thread_for_test("g6", "B");
        assert!(tv_abilities(&[]).dts_decoder, "the table's claim until a play is refused");
        let tv = tv_abilities(&[refused("B")]);
        assert!(!tv.dts_decoder);
        assert_eq!(unmet(AudioRoute::DecodeOnTv, &tv), Some(Need::DtsDecoder));
        assert!(tv_abilities(&[refused("A")]).dts_decoder, "another build's refusal is not evidence");
        let opus = Refusal { codec: "opus".into(), channels: 2, build: "B".into() };
        assert!(tv_abilities(&[opus]).dts_decoder);
        let _unnamed = firmware_on_this_thread_for_test("", "");
        assert!(tv_abilities(&[refused("B")]).dts_decoder, "a set that cannot name its build applies none");
    }

    /// A DTS route through the TV's output declares DTS only while the sound goes to a receiver;
    /// with the sound on the TV's speakers a TV without a DTS decoder is not told it takes DTS (the
    /// engine would give it the track). The output is read only when such a route is chosen.
    #[test]
    fn a_dts_route_through_the_tv_output_declares_dts_only_to_a_receiver() {
        use AudioRoute::*;
        let no_dts = Caps { audio: "aac,ac3,eac3".into(), ..Caps::assumed() };
        for through in [Passthrough, Liblxa, LiblxaHbr] {
            let routes = [ConvertAc3, through, through, ConvertAc3];
            assert!(!with_audio_routes(no_dts.clone(), &routes, false).audio_has("dts"), "{through:?}, speakers");
            assert!(with_audio_routes(no_dts.clone(), &routes, true).audio_has("dts"), "{through:?}, receiver");
        }
        let gst = TvAbilities { gstreamer: true, ..TvAbilities::default() };
        for in_app in [GstPassthrough, GstLpcm, TvPcm, ConvertEac3, ConvertAc3] {
            let saved = [ConvertAc3, in_app, DecodeOnTv, ConvertAc3];
            assert!(attempt_caps(no_dts.clone(), saved, &gst, || panic!("{in_app:?}: the output was read")).audio_has("dts"), "{in_app:?}");
        }
        let _ = attempt_caps(no_dts, [ConvertAc3, DecodeOnTv, DecodeOnTv, ConvertAc3], &gst, || panic!("the defaults read the output"));
    }

    /// One DTS row decoded in the app and the other sent through the TV's output, both ways round:
    /// away from a receiver the second goes to the server on a TV without a DTS decoder, so its
    /// tracks are no longer declared; a TV with one keeps the route, and so does either to a receiver.
    #[test]
    fn a_dts_row_through_the_tv_output_goes_to_the_server_only_where_nothing_else_plays_it() {
        use AudioRoute::*;
        let caps = Caps { audio: "aac,ac3,eac3".into(), ..converting_caps() };
        let tv = TvAbilities { liblxa: true, hbr: true, ..TvAbilities::default() };
        let decodes = TvAbilities { dts_decoder: true, ..tv };
        for through in [Passthrough, Liblxa, LiblxaHbr] {
            for (row, saved) in [(AudioRow::Dtshd, [ConvertAc3, ConvertAc3, through, ConvertAc3]), (AudioRow::Dts, [ConvertAc3, through, ConvertAc3, ConvertAc3])] {
                let speakers = attempt_caps(caps.clone(), saved, &tv, || false);
                assert_eq!(speakers.audio_routes[row.index()], ServerTranscode, "{row:?} {through:?}");
                assert!(speakers.audio_has("dts"), "the other row still plays here");
                assert!(speakers.track_on_server("dca", row == AudioRow::Dtshd) && !speakers.track_on_server("dca", row != AudioRow::Dtshd));
                assert_eq!(speakers.partly_declared_audio().len(), 1, "the server is told which DTS tracks play here");
                for (tv, receiver) in [(&tv, true), (&decodes, false), (&decodes, true)] {
                    let kept = attempt_caps(caps.clone(), saved, tv, || receiver);
                    assert_eq!(kept.audio_routes, saved, "{through:?}, decoder {}, receiver {receiver}", tv.dts_decoder);
                }
            }
        }
    }

    #[test]
    fn a_format_sent_to_the_server_is_no_longer_declared() {
        use AudioRoute::*;
        let caps = Caps { audio_converter: true, audio: "aac,ac3,eac3,dts".into(), ..Caps::assumed() };
        assert!(caps.converts_audio("truehd") && caps.converts_audio("flac") && caps.audio_has("dts"));
        let some = caps.without_server_formats(&[ServerTranscode, DecodeOnTv, ServerTranscode, ConvertAc3]);
        assert!(!some.converts_audio("truehd"), "TrueHD goes to the server");
        assert!(some.converts_audio("mlp"), "MLP has no row: the converter still decodes it");
        assert!(some.converts_audio("flac"), "the PCM row stays");
        assert!(some.audio_has("dts"), "DTS-HD alone: the DTS row still takes the shared codec");
        let all = caps.without_server_formats(&[ServerTranscode; 4]);
        assert!(!all.audio_has("dts") && !all.converts_audio("pcm_s24le") && !all.converts_audio("alac"));
        assert!(all.audio_has("ac3") && all.audio_has("aac"), "what the server converts to stays");
        assert_eq!(caps.without_server_formats(&AudioRow::ALL.map(AudioRow::default_route)), caps, "the defaults send nothing to the server");
    }

    /// The dev set's real file, trimmed but formatting-verbatim (the ` : ` spacing, the license
    /// blurb, the fields nothing consumes): the parser has to survive the platform's own
    /// formatting, not a tidied version of it. Full copy captured off the TV 2026-08-10.
    const REAL: &str = r#"{
  "license" : "@@@LICENSE  Copyright (c) 2018 LG Electronics, Inc.  LICENSE@@@",
  "version" : "1.0",
  "videoCodecs" : [
    {
      "name" : "H.264",
      "maxWidth" : 4096,
      "maxHeight" : 2304,
      "maxFrameRate" : 60,
      "maxBitRate" : 50
    },

    {
      "name" : "H.265",
      "maxWidth" : 4096,
      "maxHeight" : 2304,
      "maxFrameRate" : 120,
      "maxBitRate" : 50
    },

    {
      "name" : "HEVC",
      "maxWidth" : 4096,
      "maxHeight" : 2176,
      "maxFrameRate" : 60,
      "maxBitRate" : 50
    },

    {
      "name" : "MPEG2",
      "maxWidth" : 1920,
      "maxHeight" : 1088,
      "maxFrameRate" : 30,
      "maxBitRate" : 40
    },

    {
      "name" : "VP8",
      "maxWidth" : 1920,
      "maxHeight" : 1088,
      "maxFrameRate" : 30,
      "maxBitRate" : 40
    },

    {
      "name" : "VP9",
      "maxWidth" : 4096,
      "maxHeight" : 2304,
      "maxFrameRate" : 60,
      "maxBitRate" : 50
    }
  ],
  "audioCodecs" : [
    {
      "name" : "MPEG",
      "channels" : 2
    },

    {
      "name" : "AAC",
      "channels" : 6
    },

    {
      "name" : "AC3",
      "channels" : 6
    },

    {
      "name" : "EAC3",
      "channels" : 8
    },

    {
      "name" : "DTS",
      "channels" : 6
    },

    {
      "name" : "FLAC",
      "channels" : 6
    }
  ]
}"#;

    #[test]
    fn reads_the_dev_sets_real_table() {
        let c = parse(REAL).expect("the real table parses");
        assert!(c.hevc && c.vp9);
        // the dev set's VP9 row is its own bound, not folded into the shared one
        assert_eq!(c.vp9_row, (4096, 2304, 60));
        // H.265 (4096x2304) merged with HEVC (4096x2176) by min — NOT either row verbatim.
        assert_eq!(c.hevc_max, (4096, 2176));
        // the per-codec rows, frame rate included: H.264 is one row; "H.265"+"HEVC" MIN-merge
        // to 4096x2176@60 (the 120 on the H.265 row loses to the HEVC row's 60)
        assert_eq!(c.h264_row, (4096, 2304, 60));
        assert_eq!(c.hevc_row, (4096, 2176, 60));
        // a table with no AV1 row leaves the AV1 capability off, with no bound stated
        assert!(!c.av1 && c.av1_row == (0, 0, 0));
        // a fractional cap is a CEILING the stream must fit under: 59.94 reads as 60, never 59
        let frac = parse(r#"{"videoCodecs":[{"name":"H.264","maxWidth":1920,"maxHeight":1088,"maxFrameRate":59.94}]}"#).unwrap();
        assert_eq!(frac.h264_row, (1920, 1088, 60));
        // FLAC/MPEG are in the table but not in the pipeline's decode set; the subset keeps
        // `dp_audio_codecs`'s own order, not the table's.
        assert_eq!(c.audio, "aac,ac3,eac3,dts");
    }

    /// The table's other spellings reach their codec, in any case: PMS's `dca` is `dts` and `ec-3`
    /// is `eac3`. The one test that spells a codec by an alias; the rest say `dts`.
    #[test]
    fn aliases_reach_their_codec() {
        assert_eq!(audio_codec_id("dca"), "dts");
        assert_eq!(audio_codec_id("DCA"), "dts");
        assert_eq!(audio_codec_id("ec-3"), "eac3");
        assert_eq!(audio_codec_id("EC-3"), "eac3");
        assert_eq!(audio_codec_id("AC3"), "ac3");
        assert_eq!(audio_codec_id("mp3"), "mp3");
        assert!(parse(REAL).unwrap().audio_supports("dca", 6));
    }

    /// The device table's DTS row bounds DTS in any case, and a 7.1 source is judged by its core.
    #[test]
    fn dts_membership_and_channel_bounds_follow_the_table() {
        let caps = parse(REAL).unwrap();
        assert!(caps.audio_supports("dts", 6));
        assert!(caps.audio_supports("dts", 8), "a DTS-HD 7.1 source is fed as its 5.1 core");
        assert!(!caps.audio_supports("dts", 0));
        assert!(caps.audio_supports("DTS", 6), "case folds too");
        assert!(caps.audio_supports("ec-3", 8), "ec-3 is eac3");
        assert!(!Caps::assumed().audio_has("dts"));
    }

    /// Forced mode admits DTS only on table evidence (a DTS row with channels), but skips the
    /// channel ceiling.
    #[test]
    fn forced_dts_needs_a_table_row_but_no_channel_ceiling() {
        let caps = parse(REAL).unwrap();
        assert!(caps.forced_feeds_audio("dts"));
        assert!(caps.forced_feeds_audio("dts"));
        assert!(caps.forced_supports_audio("dts", 8));
        assert!(!Caps::assumed().forced_feeds_audio("dts"));
        assert!(!Caps::assumed().forced_feeds_audio("dts"));
        let no_row = parse(&REAL.replace("DTS", "WMA")).unwrap();
        assert!(!no_row.forced_feeds_audio("dts"));
        for c in ["aac", "ac3", "eac3", "EAC3"] {
            assert!(Caps::assumed().forced_feeds_audio(c), "{c}");
        }
        assert!(!Caps::assumed().forced_feeds_audio("truehd"));
    }

    /// A DTS stream is fed as its core, at most 5.1: a decoder that takes a full core takes any
    /// DTS source, and is advertised so; a narrower decoder or a learned refusal still bounds it.
    #[test]
    fn dts_is_judged_by_its_core_width() {
        assert_eq!(fed_audio_channels("dts", 8), 6);
        assert_eq!(fed_audio_channels("dts", 2), 2);
        assert_eq!(fed_audio_channels("dts", 0), 0);
        assert_eq!(fed_audio_channels("eac3", 8), 8);
        assert_eq!(source_channel_ceiling("dts", 6), 8);
        assert_eq!(source_channel_ceiling("dts", 2), 2);
        assert_eq!(source_channel_ceiling("ac3", 6), 6);
        let stereo = parse(&REAL.replace("\"name\" : \"DTS\",\n      \"channels\" : 6",
            "\"name\" : \"DTS\",\n      \"channels\" : 2")).unwrap();
        assert!(stereo.audio_supports("dts", 2));
        assert!(!stereo.audio_supports("dts", 6));
        assert!(!stereo.audio_supports("dts", 8), "a 5.1 core does not fit a stereo decoder");
        let refused = parse(REAL).unwrap().without_audio("dts", 8);
        assert!(!refused.audio_supports("dts", 8));
        assert!(!refused.forced_supports_audio("dts", 8));
        assert!(refused.audio_supports("dts", 2));
    }

    #[test]
    fn dts_requires_an_explicit_device_row() {
        assert!(parse(REAL).unwrap().audio_has("dts"));
        assert!(!Caps::assumed().audio_has("dts"));
        assert!(!parse(&REAL.replace("DTS", "WMA")).unwrap().audio_has("dts"));
    }

    #[test]
    fn audio_limits_retain_and_merge_the_devices_channel_bounds() {
        let caps = parse(REAL).unwrap();
        assert!(caps.audio_supports("dts", 6));
        assert!(caps.audio_supports("dts", 8), "fed as its 5.1 core");
        assert!(!caps.audio_supports("dts", 0));
        assert!(caps.audio_supports("aac", 2));
        assert!(caps.audio_supports("aac", 6));
        assert!(!caps.audio_supports("aac", 8));
        assert!(caps.audio_supports("eac3", 8));
        let merged = parse(&REAL.replace("\"name\" : \"FLAC\"", "\"name\" : \"EAC3\"" )).unwrap();
        assert!(!merged.audio_supports("eac3", 8));
        let unbounded = parse(&REAL.replace("\"channels\" : 6", "\"channels\" : 0")).unwrap();
        assert!(!unbounded.audio_has("dts"));
        assert!(!Caps::assumed().audio_supports("truehd", 6));
    }

    /// The merge is per-AXIS min, not a pick of the smaller row: a table whose duplicate rows
    /// each win one axis must combine into the bound neither row states alone. (The roomier
    /// H.264 row is there because an h264-less table is rejected whole — and it must not win
    /// an axis back from the hevc merge.)
    #[test]
    fn duplicate_rows_merge_by_min_on_every_axis() {
        let c = parse(
            r#"{"videoCodecs":[
                {"name":"H.264","maxWidth":4096,"maxHeight":2304},
                {"name":"H.265","maxWidth":3000,"maxHeight":2304},
                {"name":"HEVC","maxWidth":4096,"maxHeight":2176}
            ]}"#,
        )
        .unwrap();
        assert_eq!(c.hevc_max, (3000, 2176));
    }

    /// The issue-#22 shape the first cut of this module REINTRODUCED: a 4K HEVC decoder beside
    /// 1080p-limited AVC. Bounding at the HEVC rows alone ("HEVC is the tighter decoder" — a
    /// dev-set fact asserted as universal) advertised a `*`-scoped 3840x2160, and PMS would
    /// direct-play 4K H.264 onto the 1080p decoder. The bound is the min across BOTH.
    #[test]
    fn the_bound_is_the_min_across_both_decoders_not_the_hevc_rows_alone() {
        let c = parse(
            r#"{"videoCodecs":[
                {"name":"H.264","maxWidth":1920,"maxHeight":1088},
                {"name":"HEVC","maxWidth":3840,"maxHeight":2160}
            ]}"#,
        )
        .unwrap();
        assert!(c.hevc);
        assert_eq!(c.hevc_max, (1920, 1088));
    }

    /// A row that omits its dimensions says nothing — it must not zero out the rows that spoke.
    #[test]
    fn a_dimensionless_duplicate_does_not_erase_the_stated_bound() {
        let c = parse(
            r#"{"videoCodecs":[
                {"name":"H.264","maxWidth":4096,"maxHeight":2304},
                {"name":"HEVC","maxWidth":4096,"maxHeight":2176},
                {"name":"H.265"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(c.hevc_max, (4096, 2176));
    }

    /// The issue-#22 case this module exists for: a SoC whose table has no HEVC row. The width/
    /// height bound must then come from the H.264 row — telling PMS 3840 wide on a 1080p-only
    /// decoder would direct-play 4K H.264 onto hardware that cannot play it.
    #[test]
    fn a_soc_without_hevc_bounds_at_its_h264_row() {
        let c = parse(
            r#"{"videoCodecs":[{"name":"H.264","maxWidth":1920,"maxHeight":1088}],
                "audioCodecs":[{"name":"AAC","channels":2}]}"#,
        )
        .unwrap();
        assert!(!c.hevc);
        assert_eq!(c.hevc_max, (1920, 1088));
        assert_eq!(c.audio, "aac");
    }

    /// Codec-name matching survives the spelling variants firmwares use: case, dots, dashes
    /// ("EAC3" here, "E-AC3" elsewhere in LG's own configs).
    #[test]
    fn codec_names_match_case_and_punctuation_insensitively() {
        let c = parse(
            r#"{"videoCodecs":[{"name":"H264","maxWidth":3840,"maxHeight":2160},
                              {"name":"h265","maxWidth":3840,"maxHeight":2160}],
                "audioCodecs":[{"name":"aAc"},{"name":"Ac-3"},{"name":"E-AC3"}]}"#,
        )
        .unwrap();
        assert!(c.hevc);
        assert_eq!(c.audio, "aac,ac3,eac3");
    }

    /// Garbage in must not panic AND must not half-parse: every unusable input lands on None so
    /// probe() falls back to the assumed profile whole — never spliced with it, which is how a
    /// misread once logged assumed numbers under the "(device table)" provenance tag. This runs
    /// during boot.
    #[test]
    fn garbage_and_vacuous_tables_are_none_not_a_panic() {
        for bad in [
            "",
            "not json at all",
            "{",
            "{}",
            r#"{"videoCodecs":[]}"#,
            r#"{"videoCodecs":"nope"}"#,
            // no H.264 row (every webOS SoC decodes it — a misread, not a VP9-only television)
            r#"{"videoCodecs":[{"name":"VP9","maxWidth":3840,"maxHeight":2160}]}"#,
            // rows, but no stated bound on an axis — half a table is not a device profile
            r#"{"videoCodecs":[{"name":"H.264"}]}"#,
            r#"{"videoCodecs":[{"name":"H.264","maxWidth":1920}]}"#,
        ] {
            assert!(parse(bad).is_none(), "input {bad:?}");
        }
    }

    /// A parsed table whose audio rows miss every direct-playable codec falls back to the full
    /// set: that is a misread (every webOS SoC decodes AAC), and misreads must degrade to
    /// yesterday's behavior, not to a client that transcodes all audio.
    #[test]
    fn an_empty_audio_intersection_falls_back_to_the_full_dp_set() {
        let c = parse(
            r#"{"videoCodecs":[{"name":"H.264","maxWidth":1920,"maxHeight":1088}],
                "audioCodecs":[{"name":"DTS"},{"name":"WMA"}]}"#,
        )
        .unwrap();
        assert_eq!(c.audio, "aac,ac3,eac3");
    }

    /// The fallback IS yesterday's constants — the values the app asserted for every device
    /// before this module existed (the profile-string pin in plex/transcoder.rs is the other
    /// half of this contract).
    #[test]
    fn the_assumed_profile_is_todays_constants() {
        let c = Caps::assumed();
        assert!(c.hevc);
        assert_eq!(c.hevc_max, (3840, 2176));
        assert_eq!(c.audio, "aac,ac3,eac3");
    }

    /// An AV1 row is a capability bit with its own bound, and it does not move the shared
    /// bound: `hevc_max` is what the table says without the AV1 row. The row's nested
    /// `restrictions` array and `maxBitRate` are unknown fields to this parser and must parse
    /// through without touching the row's own dimensions. Synthetic table, not a device file.
    #[test]
    fn an_av1_row_sets_the_av1_capability_and_its_bound() {
        let base = r#"{"videoCodecs":[
                {"name":"H.264","maxWidth":1920,"maxHeight":1080,"maxFrameRate":60},
                {"name":"HEVC","maxWidth":3840,"maxHeight":2160,"maxFrameRate":60}
            ]}"#;
        let with_av1 = r#"{"videoCodecs":[
                {"name":"H.264","maxWidth":1920,"maxHeight":1080,"maxFrameRate":60},
                {"name":"HEVC","maxWidth":3840,"maxHeight":2160,"maxFrameRate":60},
                {"name":"AV1","maxWidth":3840,"maxHeight":2160,"maxFrameRate":60,
                 "maxBitRate":50,
                 "restrictions":[{"mode":"x","maxWidth":1920,"maxHeight":1088,"maxFrameRate":60}]}
            ]}"#;
        let c = parse(with_av1).expect("a table with an AV1 row parses");
        assert!(c.av1);
        assert_eq!(c.av1_row, (3840, 2160, 60));
        assert_eq!(c.hevc_max, parse(base).unwrap().hevc_max);
    }

    /// Duplicate AV1 rows MIN-merge per axis like the other decoders' duplicates do: the
    /// roomier 8K row cannot win an axis back from the 4K one.
    #[test]
    fn duplicate_av1_rows_merge_to_the_minimum() {
        let c = parse(
            r#"{"videoCodecs":[
                {"name":"H.264","maxWidth":1920,"maxHeight":1080},
                {"name":"AV1","maxWidth":3840,"maxHeight":2160,"maxFrameRate":60},
                {"name":"AV1","maxWidth":7680,"maxHeight":4320,"maxFrameRate":30}
            ]}"#,
        )
        .unwrap();
        assert!(c.av1);
        assert_eq!(c.av1_row, (3840, 2160, 30));
    }

    /// The AV1 row is not an H.264 row: a table with AV1 and no H.264 is rejected whole, the
    /// same rule every table without H.264 follows, so AV1 can never be the only thing a
    /// misread table claims.
    #[test]
    fn an_av1_only_table_is_still_rejected() {
        assert!(parse(r#"{"videoCodecs":[{"name":"AV1","maxWidth":3840,"maxHeight":2160}]}"#).is_none());
    }

    /// The fallback never claims AV1: an unreadable table, or a table that lacks the row, keeps
    /// AV1 a server transcode, exactly as before this capability existed.
    #[test]
    fn assumed_never_claims_av1() {
        let c = Caps::assumed();
        assert!(!c.av1);
        assert_eq!(c.av1_row, (0, 0, 0));
    }

    /// A VP9 row is a capability bit with its own bound, like AV1's: duplicate rows MIN-merge per
    /// axis, and it never moves the shared bound (`hevc_max`) the other codecs derive from.
    #[test]
    fn a_vp9_row_sets_the_vp9_capability_and_its_bound() {
        let base = r#"{"videoCodecs":[
                {"name":"H.264","maxWidth":1920,"maxHeight":1080,"maxFrameRate":60}
            ]}"#;
        let with_vp9 = r#"{"videoCodecs":[
                {"name":"H.264","maxWidth":1920,"maxHeight":1080,"maxFrameRate":60},
                {"name":"VP9","maxWidth":3840,"maxHeight":2160,"maxFrameRate":60},
                {"name":"VP9","maxWidth":4096,"maxHeight":2304,"maxFrameRate":30}
            ]}"#;
        let c = parse(with_vp9).expect("a table with a VP9 row parses");
        assert!(c.vp9);
        assert_eq!(c.vp9_row, (3840, 2160, 30));
        assert_eq!(c.hevc_max, parse(base).unwrap().hevc_max);
        let without = parse(base).unwrap();
        assert!(!without.vp9 && without.vp9_row == (0, 0, 0));
    }

    /// The fallback never claims VP9 either: VP9 direct play is gated on the table's own row, so
    /// an unreadable table keeps VP9 a server job, as it was before the gate existed.
    #[test]
    fn assumed_never_claims_vp9() {
        let c = Caps::assumed();
        assert!(!c.vp9);
        assert_eq!(c.vp9_row, (0, 0, 0));
    }

    /// 10-bit VP9 is claimed only on the webOS 4 family (the ACB path it was measured on); an unknown
    /// release, webOS 5+ and the assumed profile all say 8.
    #[test]
    fn vp9_bit_depth_is_ten_only_where_it_was_measured() {
        assert_eq!(vp9_bit_depth_for(0), 8, "unknown release");
        for major in 1..=4 {
            assert_eq!(vp9_bit_depth_for(major), 10, "webOS {major}");
        }
        for major in [5, 6, 7, 8, 9, 10, 11, 25] {
            assert_eq!(vp9_bit_depth_for(major), 8, "webOS {major}");
        }
        assert_eq!(Caps::assumed().vp9_bit_depth, 8);
        assert_eq!(parse(REAL).unwrap().vp9_bit_depth, 8, "parse() alone never claims it; probe() sets it");
    }
    /// C3 is staged: the payload path alone must not opt normal/forced routing in
    /// before the firmware and successful-retry refusal policy is integrated.
    #[test]
    fn opus_is_withheld_until_recovery_is_integrated() {
        let mut table: serde_json::Value = serde_json::from_str(REAL).unwrap();
        table["audioCodecs"].as_array_mut().unwrap().push(serde_json::json!({
            "name": "OPUS", "channels": 8,
        }));
        for caps in [Caps::assumed(), parse(&table.to_string()).unwrap()] {
            assert!(!caps.audio_has("opus"));
            assert!(!caps.forced_feeds_audio("opus"));
            for channels in [0, 1, 2, 6, 8] {
                assert!(!caps.audio_supports("opus", channels));
            }
        }
    }

    #[test]
    fn opus_candidate_requires_a_valid_audio_table_and_never_exceeds_stereo() {
        assert!(!Caps::assumed().native_opus_supports(2));
        let caps = parse(REAL).unwrap();
        assert!(caps.native_opus_supports(1) && caps.native_opus_supports(2));
        for channels in [-1, 0, 3, 6, 8] { assert!(!caps.native_opus_supports(channels)); }
        let mut table: serde_json::Value = serde_json::from_str(REAL).unwrap();
        table["audioCodecs"] = serde_json::json!([]);
        assert!(!parse(&table.to_string()).unwrap().native_opus_supports(1));
        table["audioCodecs"] = serde_json::json!([{"name":"AAC", "channels":6}, {"name":"Opus", "channels":1}]);
        let mono = parse(&table.to_string()).unwrap();
        assert!(mono.native_opus_supports(1) && !mono.native_opus_supports(2));
    }

    #[test]
    fn audio_ranks_only_remove_and_require_positive_exclusion_evidence() {
        let table = parse(REAL).unwrap();
        for conf in ["", "[other]\navdec_dca=0", "[rank]\navdec_dca=unknown", "[rank]\n#avdec_dca=0"] {
            let mut caps = table.clone();
            apply_audio_restrictions(&mut caps, "unmeasured", conf);
            assert_eq!(caps, table, "unknown ranks cannot alter capabilities");
        }
        let mut caps = table.clone();
        apply_audio_restrictions(&mut caps, "unmeasured", "[rank]\navdec_dca=0\nopusdec=0\n[sw_decoder]\navdec_opus=-1");
        assert!(!caps.audio_has("dts") && !caps.forced_feeds_audio("dts"));
        assert!(!caps.native_opus_supports(1));
        let mut on = table.clone();
        apply_audio_restrictions(&mut on, "unmeasured", "[rank]\nopusdec=0\n[sw_decoder]\navdec_opus=256");
        assert_eq!(on, table, "one enabled decoder suffices; positive ranks add nothing");
        assert_eq!(parse_gst_ranks("[rank]\n opusdec = 0\n[sw_decoder]\nopusdec=64").get("opusdec"), Some(&64));
    }

    /// webOS 11 (a 2025 QNED, 11.0.0) ranks its libav fallbacks off and decodes AAC, AC-3 and
    /// E-AC-3 with OpenMAX decoders the file never names. Those software ranks alone must not
    /// withdraw the codecs — AC-3 is what the converter writes, so withdrawing it refused every
    /// conversion. A hardware decoder that IS named and ranked off still withdraws its codec.
    #[test]
    fn software_ranks_alone_never_withdraw_a_hardware_audio_codec() {
        let table = parse(REAL).unwrap();
        let webos11 = "[rank]\navenc_ac3=0\navenc_eac3=0\n[sw_decoder]\navdec_aac=0\navdec_ac3=0\navdec_eac3=0\nvorbisdec=0\n";
        let mut caps = table.clone();
        apply_audio_restrictions(&mut caps, "queue-qausui", webos11);
        for codec in ["aac", "ac3", "eac3"] {
            assert_eq!(caps.audio_has(codec), table.audio_has(codec), "{codec} stays as the table says");
            assert!(!caps.native_audio_limits.contains_key(codec), "{codec}");
        }
        assert_eq!(caps.native_audio_limits.get("vorbis"), Some(&0), "a software-only codec is still read from its ranks");

        let mut off = table.clone();
        apply_audio_restrictions(&mut off, "unmeasured", "[rank]\nac3_audiodec=0\n[sw_decoder]\navdec_ac3=0\navdec_eac3=0");
        assert_eq!(off.native_audio_limits.get("ac3"), Some(&0), "a named hardware decoder ranked off withdraws");
        let mut fallback = table.clone();
        apply_audio_restrictions(&mut fallback, "unmeasured", "[rank]\nac3_audiodec=0\n[sw_decoder]\navdec_ac3=256");
        assert!(!fallback.native_audio_limits.contains_key("ac3"), "a software decoder ranked on still suffices");
    }

    #[test]
    fn dv_first_picture_c1_and_cx_families_take_only_an_idr() {
        for codename in ["kisscurl-koli", "Kisscurl-Koli", "jhericurl-jervisbay"] {
            let mut c = Caps::assumed();
            assert_eq!(c.dv_first_picture, DvFirstPicture::AnyIrap, "a table read promises any IRAP");
            assert!(apply_dv_first_picture(&mut c, codename), "{codename}");
            assert_eq!(c.dv_first_picture, DvFirstPicture::IdrOnly, "{codename}");
            // The row takes away nothing else.
            assert_eq!(c, Caps { dv_first_picture: DvFirstPicture::IdrOnly, ..Caps::assumed() });
        }
    }

    #[test]
    fn dv_first_picture_5_6_2_and_unknown_families_take_any_irap() {
        for codename in ["jhericurl-jimna", "goldilocks2-grampians", "unmeasured", ""] {
            let mut c = Caps::assumed();
            assert!(!apply_dv_first_picture(&mut c, codename), "{codename:?}");
            assert_eq!(c.dv_first_picture, DvFirstPicture::AnyIrap, "{codename:?}");
        }
    }

    /// Issue #50: dts_restore_plus binds a gstcool.conf with `adecswitch=320`. Its DTS decoder is
    /// trusted only when the caller says so (the `dtsrestore` trigger), and never changes a set
    /// whose own DTS decoder LG ranks in.
    #[test]
    fn dts_restore_plus_keeps_dts_only_when_trusted_and_only_where_lg_ranked_it_out() {
        // LG's own lines on a webOS 25 set without DTS, and a C3 (webOS 11.2) that has it.
        const NO_DTS: &str = "[rank]\ndts_audiodec=0\n[sw_decoder]\navdec_dca=0\n";
        const C3: &str = "[rank]\ndts_audiodec=290\n[sw_decoder]\navdec_dca=0\n";
        const RESTORED: &str = "[rank]\ndts_audiodec=0\n[sw_decoder]\navdec_dca=0\navdec_truehd=310\nadecswitch=320\n";
        assert!(!dts_restore_active(NO_DTS) && !dts_restore_active(C3));
        assert!(dts_restore_active(RESTORED));
        assert!(!dts_restore_active("[sw_decoder]\nadecswitch=0\n"), "rank 0 is its kill switch");
        let has_dts = |conf: &str, trust: bool| {
            let mut caps = parse(REAL).unwrap();
            apply_audio_restrictions_with(&mut caps, "unmeasured", conf, trust);
            caps.audio_has("dts")
        };
        assert!(parse(REAL).unwrap().audio_has("dts"), "the fixture's table lists DTS");
        assert!(!has_dts(NO_DTS, true), "no dts_restore_plus: LG's ranks stand");
        assert!(has_dts(C3, false), "LG's own decoder: nothing to restore");
        assert!(!has_dts(RESTORED, false), "untrusted: unchanged until a tester confirms it");
        assert!(has_dts(RESTORED, true));
    }

    #[test]
        fn dts_passthrough_admits_any_width_past_the_table_ranks_and_refusals() {
        let mut caps = parse(REAL).unwrap();
        apply_audio_restrictions(&mut caps, "unmeasured", "[rank]\navdec_dca=0");
        caps.native_audio_limits.insert("dts".into(), 0);
        assert!(!caps.audio_supports("dts", 6) && !caps.forced_feeds_audio("dts"));
        let on = caps.clone().with_dts_passthrough();
        assert!(on.audio_has("dts"));
        for channels in [2, 6, 8] {
            assert!(on.audio_supports("dts", channels), "{channels}");
            assert!(on.forced_supports_audio("dts", channels), "{channels}");
        }
        // Only the core is fed, so the declared width is clamped to it (`fed_audio_channels`).
        assert!(on.audio_supports("dts", 9));
        assert_eq!(on.clone().with_dts_passthrough(), on, "idempotent");
        let mut no_dts = Caps::assumed();
        no_dts.audio.clear();
        assert_eq!(no_dts.with_dts_passthrough().audio, "dts");
    }

    #[test]
    fn c1_exclusions_apply_to_force_and_never_create_a_candidate() {
        let mut caps = parse(REAL).unwrap();
        // Model the future shipping set: a hard exclusion must still constrain Force.
        caps.audio.push_str(",opus,vorbis");
        apply_audio_restrictions(&mut caps, "KISSCURL-KOLI", "");
        assert!(caps.native_opus_supports(2));
        assert!(!caps.native_opus_supports(6));
        assert!(!caps.forced_supports_audio("opus", 6));
        assert!(!caps.forced_feeds_audio("vorbis"));
        let once = caps.clone();
        apply_audio_restrictions(&mut caps, "kisscurl-koli", "");
        assert_eq!(caps, once, "policy is idempotent");
        caps.native_audio_limits.insert("aac".into(), 2);
        assert!(caps.forced_supports_audio("aac", 2));
        assert!(!caps.forced_supports_audio("aac", 6));
        assert!(!caps.forced_supports_audio("aac", 0));
        let mut missing = Caps::assumed();
        apply_audio_restrictions(&mut missing, "kisscurl-koli", "[rank]\nopusdec=256");
        assert!(!missing.native_opus_supports(1), "ranks and exclusions cannot invent a table");
    }


    fn opus_caps() -> Caps {
        let mut caps = parse(REAL).unwrap();
        caps.audio.push_str(",opus");
        caps
    }

    #[test]
    fn a_learned_refusal_narrows_like_the_static_rows_and_only_removes() {
        let caps = opus_caps();
        assert!(caps.audio_supports("opus", 2));
        let stereo = caps.without_audio("OPUS", 2);
        assert!(!stereo.audio_has("opus") && !stereo.forced_feeds_audio("opus"));
        assert!(!stereo.native_opus_supports(1));
        let surround = caps.without_audio("ac3", 6);
        assert!(surround.audio_supports("ac3", 2) && !surround.audio_supports("ac3", 6));
        assert!(!surround.forced_supports_audio("ac3", 6), "Force observes the narrowing");
        assert!(!caps.without_audio("ac3", 0).audio_has("ac3"), "unknown width removes the codec");
        assert_eq!(stereo.without_audio("opus", 2), stereo, "idempotent");
        assert_eq!(caps.without_audio("vorbis", 2).audio, caps.audio, "an absent codec is already without");
        let narrowed = caps.without_audio("eac3", 6);
        assert_eq!(narrowed.without_audio("eac3", 8), narrowed, "a wider refusal never raises a lower limit");
    }

    #[test]
    fn stored_rows_apply_only_on_the_build_that_watched_them() {
        let caps = opus_caps();
        let row = |build: &str| Refusal { codec: "opus".into(), channels: 2, build: build.into() };
        assert!(!caps.minus(&[row("6.5.3-47")], "6.5.3-47").audio_has("opus"));
        assert_eq!(caps.minus(&[row("6.5.3-46")], "6.5.3-47"), caps, "another build is not evidence");
        assert_eq!(caps.minus(&[row("")], "6.5.3-47"), caps, "an untagged row is not evidence");
        assert_eq!(caps.minus(&[row("")], ""), caps, "an unnamed set applies nothing");
        let _boot = caps_on_this_thread_for_test(caps.clone());
        {
            let _fw = firmware_on_this_thread_for_test("kisscurl-koli", "6.5.3-47");
            assert!(!effective_caps(&[row("6.5.3-47")]).audio_has("opus"));
            assert_eq!(*effective_caps(&[]), caps);
            assert_eq!(learning_firmware(), Some(("kisscurl-koli".into(), "6.5.3-47".into())));
        }
        let _fw = firmware_on_this_thread_for_test("", "");
        assert_eq!(learning_firmware(), None);
        assert_eq!(*effective_caps(&[row("6.5.3-47")]), caps);
        assert_eq!(*super::caps(), caps, "the boot snapshot never moves");
    }

    #[test]
    fn opus_wide_fixture_override_is_explicit_and_never_changes_normal_caps() {
        let mut caps = parse(REAL).unwrap();
        apply_audio_restrictions(&mut caps, "kisscurl-koli", "");
        for channels in [6, 8] {
            assert!(!caps.native_opus_supports(channels));
            assert!(!caps.opus_fixture_supports(channels, false));
            assert!(caps.opus_fixture_supports(channels, true));
            assert!(!caps.audio_supports("opus", channels));
            assert!(!caps.forced_supports_audio("opus", channels));
            assert!(!Caps::assumed().opus_fixture_supports(channels, true));
        }
        assert!(!caps.opus_fixture_supports(9, true));
        apply_audio_restrictions(&mut caps, "kisscurl-koli", "[rank]\nopusdec=0");
        assert!(!caps.opus_fixture_supports(6, true));
    }


    /// The audio the app converts itself: TrueHD and friends ride a direct play as AC-3 only when
    /// the bundled converter loaded AND the set decodes AC-3.
    #[test]
    fn converted_audio_needs_the_converter_and_an_ac3_decoder() {
        let on = Caps { audio_converter: true, ..Caps::assumed() };
        assert!(on.converts_audio("truehd"));
        assert!(on.converts_audio("FLAC"), "any spelling");
        assert!(on.audio_supports("truehd", 8));
        assert!(on.audio_supports("pcm_s24le", 6));
        assert!(on.audio_supports("flac", 0), "an unknown width is the converter's to check");
        assert!(!on.audio_supports("truehd", 9), "nothing past 7.1");
        assert!(!on.converts_audio("aac"), "native audio is never converted");
        assert!(!on.converts_audio("opus"), "Opus keeps its own staged feed");
        let off = Caps::assumed();
        assert!(!off.converts_audio("truehd"));
        assert!(!off.audio_supports("truehd", 6));
        let no_ac3 = Caps { audio_converter: true, audio: "aac".into(), ..Caps::assumed() };
        assert!(!no_ac3.converts_audio("truehd"), "AC-3 is what the pipeline is fed");
    }

    /// A refused conversion narrows exactly like a refused native feed, so the recovery's retry and
    /// a learned row both send the track to the server.
    #[test]
    fn a_refusal_narrows_converted_audio_too() {
        let on = Caps { audio_converter: true, ..Caps::assumed() };
        let header = on.without_audio("truehd", 0);
        assert!(!header.converts_audio("truehd"));
        assert!(!header.audio_supports("truehd", 2));
        let wide = on.without_audio("truehd", 8);
        assert!(!wide.audio_supports("truehd", 8));
        assert!(wide.audio_supports("truehd", 2));
        assert!(wide.audio_supports("flac", 8), "only the refused codec");
    }

    #[test]
    fn force_feeds_converted_audio_as_well() {
        let on = Caps { audio_converter: true, ..Caps::assumed() };
        assert!(on.forced_feeds_audio("truehd"));
        assert!(on.forced_supports_audio("truehd", 8));
        assert!(!Caps::assumed().forced_feeds_audio("truehd"));
    }
}
