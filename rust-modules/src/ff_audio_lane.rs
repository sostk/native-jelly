//! The audio half of a demuxed stream: what each audio packet becomes before it is queued for the
//! pipeline. [`AudioLane::open`] decides it once per opened stream from the selected track and the
//! audio the Load declared ([`AudioRoute`]); [`AudioLane::push`] turns one packet into the access
//! units the audio lane feeds — the packet verbatim, ADTS-framed AAC, a DTS core or its IEC 61937
//! burst, the AC-3 frames the converter finished, or a carrier frame — and hands each to the
//! caller, which owns the queue, the push gate and the headroom.
//!
//! The progressive demuxer (`ff::demux`) and the segmented HLS demuxer (`ff::hls_demux_segment`,
//! one lane across all segments) call it. Every refusal publishes the same
//! `SHARED` flags, with the same log line, as it did written inline there. An `open` refusal is the
//! open recovery's to convert on the server (`native_audio_header_refused`). In `push`, a converter
//! failure, a DTS core wider than 5.1 and a core no IEC 61937 burst fits are the open recovery's
//! too while nothing has been fed, and an I/O failure after that; a TrueHD unit MAT cannot pack, a
//! DTS-HD frame no type IV burst fits and a DTS packet without a complete core are always an I/O
//! failure.

use super::*;

/// What the Load declared for this stream's audio, and what Settings → Audio output asked of it.
pub(super) struct AudioRoute<'a> {
    pub(super) acodec: &'a str,
    pub(super) achannels: i64,
    /// The DTS carrier rate the Load declared, 0 for no bursts.
    pub(super) dts_iec_rate: u32,
    /// Settings → Audio output sends this track to the server (`AudioRoute::ServerTranscode`).
    pub(super) audio_to_server: bool,
    pub(super) convert: &'a audio_convert::ConvertPlan,
}

/// How one packet went. The caller releases the packet in every case.
pub(super) enum AudioStep {
    /// Every access unit the packet made was handed over (possibly none: the converter filling a
    /// frame, a carrier waiting for its next burst).
    Fed,
    /// An MPEG-TS ADTS frame the frame clock cannot place, dropped.
    Skipped,
    /// The caller's hand-off asked to stop.
    Stopped,
    /// The track cannot be fed past this packet; when `publish` is true, the flags and the log
    /// line are already published.
    Refused,
}

pub(super) struct AudioLane {
    converter: Option<audio_convert::Converter>,
    thd_carrier: bool,
    mat: crate::player::es_carrier::Mat,
    core_noted: bool,
    aac_adts: Option<(u8, u8)>,
    ts_adts_audio: bool,
    dts_audio: bool,
    dts_iec: bool,
    dts_iec_rate: u32,
    dts_burst_buf: Vec<u8>,
    es_carrier: bool,
    carrier: crate::player::es_carrier::Packer,
    carrier_bypass: bool,
    adts_clock: AdtsClock,
    /// False for isolated ABR candidate lanes: never mutate process-global `SHARED` flags or
    /// published Info-card formats until promoted on commit.
    publish: bool,
}

impl AudioLane {
    /// Decide how the selected audio track (`acp`, `None` when the stream has none) is fed. `Err`
    /// is a refusal; when `publish` is true, its flags and log line are already published.
    pub(super) unsafe fn open(acp: Option<*mut AVCodecParameters>, route: &AudioRoute) -> Result<AudioLane, ()> {
        Self::open_with_publish(acp, route, true)
    }

    pub(super) unsafe fn open_candidate(acp: Option<*mut AVCodecParameters>, route: &AudioRoute) -> Result<AudioLane, ()> {
        Self::open_with_publish(acp, route, false)
    }

    unsafe fn open_with_publish(acp: Option<*mut AVCodecParameters>, route: &AudioRoute, publish: bool) -> Result<AudioLane, ()> {
        let AudioRoute { acodec, achannels, dts_iec_rate, audio_to_server, convert } = *route;
        if nj_platform::devcaps::audio_codec_id(&acodec) == "opus" {
            let valid = if let Some(cp) = acp {
                let name = std::ffi::CStr::from_ptr(avcodec_get_name((*cp).codec_id)).to_string_lossy();
                let header = if !(*cp).extradata.is_null() && (19..=4096).contains(&(*cp).extradata_size) {
                    std::slice::from_raw_parts((*cp).extradata, (*cp).extradata_size as usize)
                } else {
                    &[]
                };
                opus_stream_matches_load(&name, (*cp).ch_layout.nb_channels, header, achannels)
            } else {
                false
            };
            if !valid {
                crate::player::log("ff: Opus stream disagrees with the Load layout; refusing audio feed");
                // Before `demux_failed`: the pump reads the pair, and an unsupported source
                // header must never be read as the decoder's refusal.
                if publish {
                    SHARED.native_audio_header_refused.store(true, Ordering::Release);
                    SHARED.demux_failed.store(true, Ordering::Release);
                }
                return Err(());
            }
        }
        // Audio the television cannot decode, which the route carries for the converter
        // and the Load declared as AC-3 (`ff_audio_convert.rs`). A track it cannot open is
        // refused before anything is fed, through the door a refused Opus header uses, so
        // the open recovery converts it on the server instead.
        let mut converter: Option<audio_convert::Converter> = None;
        // Lossless audio: TrueHD on the HBR carrier is packed as MAT, never converted.
        let thd_carrier = acp.is_some() && crate::player::es_carrier::truehd_on();
        let mat = crate::player::es_carrier::Mat::default();
        if thd_carrier {
            crate::player::log("ff: TrueHD as MAT bursts on the HBR carrier");
        }
        if acp.is_some() && FEED_AUDIO.load(Ordering::Relaxed) && audio_to_server {
            crate::player::log("ff: audio track to the server (Settings → Audio output); refusing audio feed");
            if publish {
                SHARED.native_audio_header_refused.store(true, Ordering::Release);
                SHARED.demux_failed.store(true, Ordering::Release);
            }
            return Err(());
        }
        let wants_conversion = |_: &_| {
            FEED_AUDIO.load(Ordering::Relaxed) && audio_convert::wants_conversion(&acodec, &convert) && !thd_carrier
        };
        if let Some(cp) = acp.filter(wants_conversion) {
            match audio_convert::Converter::open(cp, &convert) {
                Ok(c) => {
                    crate::player::log(&format!("ff: audio convert on: {}", c.desc));
                    converter = Some(c);
                }
                Err(why) => {
                    crate::player::log(&format!("ff: audio convert refused: {why}"));
                    if publish {
                        SHARED.native_audio_header_refused.store(true, Ordering::Release);
                        SHARED.demux_failed.store(true, Ordering::Release);
                    }
                    return Err(());
                }
            }
        }
        // What goes out (the Info card's *Output format*): the converter's output, or the
        // stream as it is. A DTS core sent alone replaces it at its first frame.
        if publish {
            if let Some(acp) = acp {
                match &converter {
                    Some(c) => crate::player::set_audio_format(Some(c.output())),
                    None => {
                        crate::player::fill_audio_format((*acp).ch_layout.nb_channels.max(0) as u32, (*acp).sample_rate.max(0) as u32);
                    }
                }
            }
        }
        let core_noted = false;
        // AAC needs ADTS framing for LG's decoder (mp4/mkv carry raw AAC). Precompute the
        // per-frame ADTS fields (freq index + channel config) for the selected audio stream;
        // None => not AAC (or a non-standard rate) => fed verbatim.
        let aac_adts: Option<(u8, u8)> = if let Some(acp) = acp {
            if (*acp).codec_id == AV_CODEC_ID_AAC {
                adts_params(acp)
            } else {
                None
            }
        } else {
            None
        };
        // AAC that arrives ALREADY ADTS-framed (MPEG-TS): fed verbatim, its frames timed
        // by [`AdtsClock`] where the PES did not stamp them.
        let ts_adts_audio = aac_adts.is_none()
            && acp.is_some_and(|acp| (*acp).codec_id == AV_CODEC_ID_AAC);
        let dts_audio = acp.is_some_and(|acp| std::ffi::CStr::from_ptr(avcodec_get_name(
            (*acp).codec_id
        )).to_bytes() == b"dts");
        // `dts_iec_rate` is the carrier rate the Load declared, 0 for no bursts.
        let dts_iec = dts_audio && dts_iec_rate != 0;
        // The audio queue copies each burst before the next packet reuses this buffer.
        let dts_burst_buf = Vec::new();
        // Lossless audio: the engine declared AC3 PLUS; feed silent E-AC-3 and queue the
        // DTS-HD frames for player::es_carrier's ES-renderer swap.
        let es_carrier = dts_iec && crate::player::es_carrier::on();
        let carrier = crate::player::es_carrier::Packer::default();
        // The audio bypass (`player::bypass`) plays the packed chunks itself: each carrier
        // frame's AU is its own chunk, taken as it is packed, instead of a silent E-AC-3 frame.
        let carrier_bypass = (es_carrier || thd_carrier) && crate::player::es_carrier::bypass();
        if es_carrier {
            crate::player::log("ff: DTS-HD frames as IEC 61937 type IV bursts, 3 per carrier frame");
        }
        if carrier_bypass {
            crate::player::log("ff: each carrier frame's AU carries its packed chunk (audio bypass)");
        }
        if dts_audio && !es_carrier {
            crate::player::log("ff: DTS core extraction on (DTS-HD extensions discarded)");
        }
        if dts_iec && !es_carrier {
            crate::player::log("ff: DTS core as IEC 61937 bursts in S16LE stereo PCM");
        }
        if let Some((fi, ch)) = aac_adts {
            crate::player::log(&format!(
                "ff: AAC → ADTS reframing on (freq_idx={fi} ch={ch})"
            ));
        }
        Ok(AudioLane {
            converter,
            thd_carrier,
            mat,
            core_noted,
            aac_adts,
            ts_adts_audio,
            dts_audio,
            dts_iec,
            dts_iec_rate,
            dts_burst_buf,
            es_carrier,
            carrier,
            carrier_bypass,
            adts_clock: AdtsClock::default(),
            publish,
        })
    }

    /// Turn one packet of the selected track (stream `ast`) into its access units and hand each,
    /// with its content time, to `emit`, which answers `true` to stop. `nothing_fed`: no audio AU
    /// has been fed since the open or the last seek (see the module doc for which refusals read it).
    pub(super) unsafe fn push(
        &mut self,
        pkt: *mut AVPacket,
        ast: *mut AVStream,
        nothing_fed: bool,
        mut emit: impl FnMut(i64, &[u8]) -> bool,
    ) -> AudioStep {
        let pts = if self.ts_adts_audio && self.converter.is_none() {
            // Already ADTS-framed (MPEG-TS): a frame the PES did not stamp takes
            // the frame clock's time ([`AdtsClock`]); one it cannot place is dropped.
            let frame: &[u8] = if (*pkt).data.is_null() {
                &[]
            } else {
                std::slice::from_raw_parts((*pkt).data, (*pkt).size.max(0) as usize)
            };
            match self.adts_clock.stamp(pts_ns_opt(pkt, ast), frame) {
                Some(t) => t,
                None => {
                    return AudioStep::Skipped;
                }
            }
        } else {
            pts_ns(pkt, ast)
        };
        // The access units this packet becomes, each with its content time: one
        // reframed or verbatim packet for audio the pipeline decodes, or the AC-3
        // frames the converter finished (none while it fills a frame).
        let mut converted: Vec<(i64, Vec<u8>)> = Vec::new();
        let framed: Option<Vec<u8>> = if let Some(conv) = self.converter.as_mut() {
            if let Err(why) = conv.push(pkt, pts_ns_opt(pkt, ast), &mut converted) {
                crate::player::log(&format!("ff: audio convert: {why}; refusing audio feed"));
                if self.publish {
                    if nothing_fed {
                        // Nothing fed yet: the open recovery's to convert on the server.
                        SHARED.native_audio_header_refused.store(true, Ordering::Release);
                    } else {
                        SHARED.demux_io_failed.store(true, Ordering::Release);
                    }
                    SHARED.demux_failed.store(true, Ordering::Release);
                }
                return AudioStep::Refused;
            }
            None
        } else if let Some((freq_idx, chan_cfg)) = self.aac_adts {
            // prepend a 7-byte ADTS header so LG's decoder can frame the raw AAC
            let plen = (*pkt).size as usize;
            let mut framed = Vec::with_capacity(7 + plen);
            framed.extend_from_slice(&adts_header(freq_idx, chan_cfg, plen));
            framed.extend_from_slice(std::slice::from_raw_parts((*pkt).data, plen));
            Some(framed)
        } else {
            None
        };
        let raw: &[u8] = if (*pkt).data.is_null() {
            &[]
        } else {
            std::slice::from_raw_parts((*pkt).data, (*pkt).size.max(0) as usize)
        };
        // A DTS core: borrowed from the packet, or rebuilt from a byte-swapped or
        // 14-bit packed one.
        let mut carrier_au: Option<(i64, &[u8])> = None;
        let mut mat_aus: Vec<(i64, &[u8])> = Vec::new();
        if self.thd_carrier {
            match self.mat.au(raw, pts) {
                Ok(ts) => mat_aus = ts.into_iter().map(|t| (t, crate::player::es_carrier::SILENT_EAC3)).collect(),
                Err(()) => {
                    crate::player::log("ff: TrueHD unit not packable as MAT; refusing audio feed");
                    if self.publish {
                        SHARED.demux_failed.store(true, Ordering::Release);
                        SHARED.demux_io_failed.store(true, Ordering::Release);
                    }
                    return AudioStep::Refused;
                }
            }
        }
        if self.es_carrier {
            if !self.core_noted && self.publish && crate::player::es_carrier::core_only() {
                self.core_noted = true;
                if let Some(f) = dts_core_packet(raw).as_deref().and_then(dts_core_format) {
                    crate::player::set_audio_format(Some(f));
                }
            }
            let core_len = dts_core_packet(raw).map_or(0, |c| c.len());
            match self.carrier.frame(raw, core_len, pts) {
                Ok(first) => carrier_au = first.map(|t| (t, crate::player::es_carrier::SILENT_EAC3)),
                Err(()) => {
                    crate::player::log("ff: DTS-HD frame fits no type IV burst; refusing audio feed");
                    if self.publish {
                        SHARED.demux_failed.store(true, Ordering::Release);
                        SHARED.demux_io_failed.store(true, Ordering::Release);
                    }
                    return AudioStep::Refused;
                }
            }
        }
        let dts_core: Option<std::borrow::Cow<'_, [u8]>> =
            if self.converter.is_none() && framed.is_none() && self.dts_audio && !self.es_carrier {
                let Some(core) = dts_core_packet(raw) else {
                    crate::player::log("ff: DTS packet has no complete supported core; refusing audio feed");
                    if self.publish {
                        SHARED.demux_failed.store(true, Ordering::Release);
                        SHARED.demux_io_failed.store(true, Ordering::Release);
                    }
                    return AudioStep::Refused;
                };
                // The planner admitted this track by its CORE's width
                // (devcaps::fed_audio_channels); the core's own header proves it.
                let fits = dts_core_channels(&core)
                    .is_some_and(|ch| ch <= nj_platform::devcaps::DTS_CORE_MAX_CHANNELS);
                if !fits {
                    crate::player::log(&format!(
                        "ff: DTS core declares {:?} channels, wider than the decoder's 5.1; refusing audio feed",
                        dts_core_channels(&core)));
                    if self.publish {
                        if nothing_fed {
                            // Nothing fed yet: the open recovery's to convert on the server.
                            SHARED.native_audio_header_refused.store(true, Ordering::Release);
                        } else {
                            SHARED.demux_io_failed.store(true, Ordering::Release);
                        }
                        SHARED.demux_failed.store(true, Ordering::Release);
                    }
                    return AudioStep::Refused;
                }
                if !self.core_noted && self.publish {
                    self.core_noted = true;
                    if let Some(f) = dts_core_format(&core) {
                        crate::player::set_audio_format(Some(f));
                    }
                }
                Some(core)
            } else {
                None
            };
        let dts_burst = match dts_core.as_deref() {
            Some(core) if self.dts_iec => {
                let Some(burst) = dts_iec61937(core, self.dts_iec_rate, &mut self.dts_burst_buf) else {
                    crate::player::log("ff: DTS core does not fit an IEC 61937 burst; refusing audio feed");
                    if self.publish {
                        if nothing_fed {
                            // An unsupported source, not decoder evidence: the open
                            // recovery converts on the server, as for the converter.
                            SHARED.native_audio_header_refused.store(true, Ordering::Release);
                        } else {
                            SHARED.demux_io_failed.store(true, Ordering::Release);
                        }
                        SHARED.demux_failed.store(true, Ordering::Release);
                    }
                    return AudioStep::Refused;
                };
                Some(burst)
            }
            _ => None,
        };
        let single: Option<&[u8]> = if self.converter.is_some() {
            None
        } else if let Some(framed) = framed.as_deref() {
            Some(framed)
        } else if let Some(burst) = dts_burst {
            Some(burst)
        } else if let Some(core) = dts_core.as_deref() {
            Some(core)
        } else {
            Some(raw) // AUDIO lane, verbatim
        };
        let carried: Vec<(i64, Vec<u8>)> = if self.carrier_bypass {
            carrier_au
                .iter()
                .chain(mat_aus.iter())
                .map(|(t, _)| (*t, crate::player::es_carrier::take_chunk().unwrap_or_default()))
                .collect()
        } else {
            Vec::new()
        };
        let aus: Vec<(i64, &[u8])> = match single {
            _ if self.carrier_bypass => carried.iter().map(|(t, b)| (*t, b.as_slice())).collect(),
            _ if self.es_carrier => carrier_au.into_iter().collect(),
            _ if self.thd_carrier => mat_aus,
            Some(au) => vec![(pts, au)],
            None => converted.iter().map(|(t, b)| (*t, b.as_slice())).collect(),
        };
        for (pts, au) in aus {
            if emit(pts, au) {
                return AudioStep::Stopped;
            }
        }
        AudioStep::Fed
    }

    pub(super) fn promote_active(&mut self) {
        self.publish = true;
    }

    /// A seek or lane reset: drop every frame in flight, so nothing from before it is fed after.
    pub(super) unsafe fn reset(&mut self) {
        if let Some(conv) = self.converter.as_mut() {
            conv.reset();
        }
        self.core_noted = false;
        self.dts_burst_buf.clear();
        self.carrier.reset();
        self.mat.reset();
        self.adts_clock.reset();
        crate::player::es_carrier::clear();
    }
}
