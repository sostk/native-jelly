//! The video half of a demuxed stream: what each video packet becomes before it is queued for the
//! pipeline. [`VideoLane::check`] refuses a stream the pipeline cannot be fed (the Load is declared
//! from the same stream afterwards, `player::load_facts`); [`VideoLane::open`] prepares the framing once per opened stream; [`VideoLane::frame`]
//! turns one packet into the access unit Starfish decodes — Annex-B with the parameter sets
//! prepended at each keyframe (a Dolby Vision Profile 7 converted to 8.1 on the way), an AV1
//! Section-5 temporal unit, or a VP9 frame as it is.
//!
//! The progressive demuxer (`ff::demux`) and the segmented HLS demuxer (`ff::hls_demux_segment`,
//! which refreshes the parameter sets per segment with [`VideoLane::refresh_params`]) call it; they
//! own the queues and the headroom.

use super::*;

pub(super) struct VideoLane {
    is_hevc: bool,
    is_av1: bool,
    is_vp9: bool,
    dv_conversion: DvP7Conversion,
    param_blob: Vec<u8>,
    nal_framing: NalFraming,
    av1_cfg: Vec<u8>,
    av1_framing: Av1Framing,
    aubuf: Vec<u8>,
    publish: bool,
}

impl VideoLane {
    /// The framing of the video stream `vcp` (named `cname`), or `None` — already logged — for a
    /// stream the pipeline cannot be fed.
    pub(super) unsafe fn check(vcp: *mut AVCodecParameters, cname: &str) -> Option<VideoFraming> {
        Self::check_with_publish(vcp, cname, true)
    }

    pub(super) unsafe fn check_candidate(vcp: *mut AVCodecParameters, cname: &str) -> Option<VideoFraming> {
        Self::check_with_publish(vcp, cname, false)
    }

    unsafe fn check_with_publish(vcp: *mut AVCodecParameters, cname: &str, publish: bool) -> Option<VideoFraming> {
        let Some(framing) = VideoFraming::of_codec_id((*vcp).codec_id) else {
            crate::player::log(&format!(
                "ff: no framing for video codec {cname} (codec_id={}); refusing the stream",
                (*vcp).codec_id
            ));
            if publish {
                SHARED.demux_failed.store(true, Ordering::Release);
            }
            return None;
        };
        Some(framing)
    }

    /// Prepare the framing of `vcp`. `None` — already logged — when the route expects a Dolby
    /// Vision Profile 7 conversion (`expected_p7`) the container's configuration does not allow.
    pub(super) unsafe fn open(framing: VideoFraming, vcp: *mut AVCodecParameters, expected_p7: bool) -> Option<VideoLane> {
        Self::open_with_publish(framing, vcp, expected_p7, true)
    }

    pub(super) unsafe fn open_candidate(framing: VideoFraming, vcp: *mut AVCodecParameters, expected_p7: bool) -> Option<VideoLane> {
        Self::open_with_publish(framing, vcp, expected_p7, false)
    }

    unsafe fn open_with_publish(framing: VideoFraming, vcp: *mut AVCodecParameters, expected_p7: bool, publish: bool) -> Option<VideoLane> {
        // Hand-roll length-prefix -> Annex-B + prepend VPS/SPS/PPS at every keyframe (the
        // format Starfish decodes). FFmpeg's hevc_mp4toannexb does NOT reliably prepend the
        // parameter sets on this 3.3 build (it leaves the keyframe starting with SEI), so we
        // build the AU from the codecpar extradata; libavformat still owns demux + seeking.
        // AV1 is framed by av1_packet_to_tu as Section-5 temporal units with the av1C config
        // in-band on keyframes, because the TV pipeline is given no codec_data for AV1.
        let is_hevc = framing == VideoFraming::AnnexB { hevc: true };
        // A Dolby Vision Profile 7 with a cross-compatible base layer is converted to
        // Profile 8.1 while it is fed (`packet_to_annexb` drops the enhancement layer and
        // rewrites the RPUs), so the pipeline is handed the single-layer stream the Load
        // payload declares (`crate::metadata::Dovi::converts_to_p81`). Armed whether or
        // not a node was sent: undeclared, what remains is the HDR10 base layer.
        let file_dv = dovi_conf(vcp);
        let dv_p7 = is_hevc && file_dv.is_some_and(|d| dovi_converts_to_p81(&d));
        // The route may have declared P8 for a server-described P7. A missing or
        // contradictory container record must not feed an unconverted dual layer
        // under that declaration. End both queues through the normal demux exit.
        let needs_conversion = expected_p7
            || file_dv.is_some_and(|d| d.dv_profile == 7 || d.el_present_flag != 0);
        if needs_conversion && !dv_p7 {
            crate::player::log("ff: refused P7 conversion — container configuration disagrees with route");
            return None;
        }
        if dv_p7 {
            crate::player::log(
                "ff: Dolby Vision P7 -> P8.1 conversion armed (EL dropped, RPUs rewritten)",
            );
        }
        let dv_conversion = DvP7Conversion::new(dv_p7);
        let is_av1 = framing == VideoFraming::Av1;
        let is_vp9 = framing == VideoFraming::Vp9;
        let (param_blob, nal_framing) = if is_av1 || is_vp9 {
            (Vec::new(), NalFraming::AnnexB)
        } else {
            parse_extradata(
                (*vcp).extradata,
                (*vcp).extradata_size.max(0) as usize,
                is_hevc,
            )
        };
        let av1_ed: &[u8] = if (*vcp).extradata.is_null() || (*vcp).extradata_size <= 0 {
            &[]
        } else {
            std::slice::from_raw_parts((*vcp).extradata, (*vcp).extradata_size as usize)
        };
        let av1_cfg = if is_av1 { parse_av1c(av1_ed) } else { Vec::new() };
        let av1_framing = if is_av1 {
            Av1Framing::from_trigger(nj_base::devtrig::read("av1obu").as_deref())
        } else {
            Av1Framing::DEFAULT
        };
        #[cfg(feature = "devtriggers")]
        {
            if is_av1 && av1_framing != Av1Framing::DEFAULT {
                crate::player::log(&format!(
                    "ff: av1obu trigger: td={} seq={} raw={}",
                    av1_framing.td, av1_framing.seq, av1_framing.raw
                ));
            }
        }
        // A VP9 stream's PQ is in the container only; hand it to the pump, which writes it into
        // the sourceInfo envelope ACB is sent. Always replaced, so a previous stream's colour
        // cannot outlive it.
        if publish {
            *SHARED.container_hdr.lock().unwrap() = if is_vp9 { Some(container_hdr(vcp)) } else { None };
        }
        crate::player::log(&format!(
            "ff: param_sets={} bytes nal_framing={:?} is_hevc={} is_av1={} is_vp9={} av1_cfg={}B",
            param_blob.len(),
            nal_framing,
            is_hevc,
            is_av1,
            is_vp9,
            av1_cfg.len()
        ));
        let aubuf: Vec<u8> = Vec::with_capacity(4 * 1024 * 1024);
        Some(VideoLane { is_hevc, is_av1, is_vp9, dv_conversion, param_blob, nal_framing, av1_cfg, av1_framing, aubuf, publish })
    }

    pub(super) fn promote_active(&mut self) {
        self.publish = true;
    }

    /// Take the parameter sets `vcp` (the same codec, from another opened context) carries in its
    /// extradata, when it carries any: each HLS segment opens its own context, whose probe reads
    /// the sets in band, and a rung switch changes them. An empty extradata keeps the current
    /// parameter sets while still updating `nal_framing` (switching fMP4 length-prefix to TS Annex-B).
    pub(super) unsafe fn refresh_params(&mut self, vcp: *mut AVCodecParameters) {
        if self.is_av1 || self.is_vp9 {
            return;
        }
        let (blob, framing) = parse_extradata((*vcp).extradata, (*vcp).extradata_size.max(0) as usize, self.is_hevc);
        self.nal_framing = framing;
        if !blob.is_empty() {
            self.param_blob = blob;
        }
    }

    /// Frame one video packet: what kind of keyframe it is, and the access unit to feed.
    pub(super) unsafe fn frame(&mut self, pkt: *mut AVPacket) -> (Keyframe, &[u8]) {
        // What kind of keyframe this packet is, if one: only a length-prefixed HEVC
        // packet can be a non-IDR IRAP ([`Keyframe`]); every other framing answers a bool.
        let kf = if self.is_av1 {
            let pkt_bytes: &[u8] = if (*pkt).data.is_null() {
                &[]
            } else {
                std::slice::from_raw_parts((*pkt).data, (*pkt).size.max(0) as usize)
            };
            Keyframe::of(av1_packet_to_tu(
                pkt_bytes,
                (*pkt).flags & AV_PKT_FLAG_KEY != 0,
                &self.av1_cfg,
                self.av1_framing,
                &mut self.aubuf,
            ))
        } else if self.is_vp9 {
            let pkt_bytes: &[u8] = if (*pkt).data.is_null() {
                &[]
            } else {
                std::slice::from_raw_parts((*pkt).data, (*pkt).size.max(0) as usize)
            };
            Keyframe::of(vp9_packet_to_frame(pkt_bytes, (*pkt).flags & AV_PKT_FLAG_KEY != 0, &mut self.aubuf))
        } else {
            packet_to_annexb(
                (*pkt).data,
                (*pkt).size.max(0) as usize,
                self.nal_framing,
                self.is_hevc,
                &mut self.dv_conversion,
                (*pkt).flags & AV_PKT_FLAG_KEY != 0,
                &self.param_blob,
                &mut self.aubuf,
            )
        };
        (kf, &self.aubuf)
    }
}
