//! What the demuxer found in the stream it opened, and the hand-off that makes the Starfish Load
//! wait for it.
//!
//! The Load names the stream's codecs before a byte is fed, and it is declared from the stream the
//! app actually opened — never from what the route predicted the server would send. So a streamed
//! start runs in two phases (`engine::start_bufferfeed`): the demux thread opens the container,
//! publishes [`StreamFacts`] here and waits; the pump, while the Engine is loading, takes them,
//! writes them into the route (`route::adopt_stream_facts`), asks for the sound output where the
//! track's route depends on it (`engine::facts_ready`), builds the payload, issues the Load and
//! answers with the [`LaneDecision`] the demux thread opens its audio and video lanes with.
//!
//! [`LoadFacts`] is the part of the facts the Load is built from, and its `==` is the stream's
//! identity for the Load: a stream whose `LoadFacts` differ from the loaded ones needs a fresh
//! Load. It carries no bitrate, which is no part of a format.

use std::sync::{Condvar, Mutex};

/// The stream facts the Load is built from (see the module doc for why `==` is its identity).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LoadFacts {
    /// The video codec as FFmpeg names it (`h264`, `hevc`, `av1`, `vp9`).
    pub(crate) vcodec: String,
    /// The video frame rate: the bitstream's VUI timing, else an HLS variant's `FRAME-RATE`, else
    /// the container's or the probe's average (`ff::stream_facts`); 0 when none says. HLS takes it
    /// once per variant, at its first segment.
    pub(crate) fps: f64,
    /// The container's Dolby Vision configuration record, `Dovi::NONE` without one.
    pub(crate) dovi: crate::metadata::Dovi,
    /// The selected audio track's codec as FFmpeg names it (`eac3`, `ac3`, `aac`, `dts`, …), empty
    /// for a stream without audio.
    pub(crate) acodec: String,
    /// Dolby Atmos in the audio bitstream: E-AC-3 JOC, or TrueHD with its Atmos substream.
    pub(crate) atmos: bool,
    /// A DTS track with an HD extension (HRA, MA, DTS:X), by the parser's profile.
    pub(crate) dts_hd: bool,
    pub(crate) channels: i64,
    /// Sample rate in Hz.
    pub(crate) rate: i64,
}

impl LoadFacts {
    /// The stream's codec family, which ABR adapts within (`abr::CodecFamily`): its video and
    /// audio codec, without what else the Load declares.
    pub(crate) fn codec_family(&self) -> crate::abr::CodecFamily {
        crate::abr::CodecFamily { video: self.vcodec.clone(), audio: self.acodec.clone() }
    }
}

/// Everything the demuxer reports about the opened stream: the Load's part and what is no part of
/// a format (the raster, which a rung may change inside one declaration, and the bitrate).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StreamFacts {
    pub(crate) load: LoadFacts,
    pub(crate) width: i32,
    pub(crate) height: i32,
    /// The audio track's bitrate in bit/s, 0 when unknown.
    pub(crate) audio_bit_rate: i64,
}

impl StreamFacts {
    /// The facts as one log line. Carries no URL.
    pub(crate) fn log_line(&self) -> String {
        let l = &self.load;
        format!(
            "stream facts: v={} {}x{} fps={:.3} dv={} a={} {}ch {}Hz {}kbps atmos={} dts_hd={}",
            l.vcodec,
            self.width,
            self.height,
            l.fps,
            if l.dovi.present { format!("P{}/{}", l.dovi.profile, l.dovi.bl_compat) } else { "-".to_owned() },
            if l.acodec.is_empty() { "-" } else { l.acodec.as_str() },
            l.channels,
            l.rate,
            self.audio_bit_rate / 1000,
            l.atmos as i32,
            l.dts_hd as i32,
        )
    }
}

/// What the main thread decided for the stream's lanes, handed back to the demux thread with the
/// Load it issued: the audio the payload declared and what Settings → Audio output asked of it, and
/// whether the video route expects a Dolby Vision Profile 7 conversion.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LaneDecision {
    /// The audio codec the Load declared the track as (the route's, in the app's spelling).
    pub(crate) acodec: String,
    pub(crate) achannels: i64,
    /// The DTS carrier rate the Load declared, 0 for no bursts.
    pub(crate) dts_iec_rate: u32,
    /// Settings → Audio output sends this track to the server.
    pub(crate) audio_to_server: bool,
    pub(crate) convert: crate::ff::audio_convert::ConvertPlan,
    pub(crate) expected_p7: bool,
}

enum Slot {
    /// No stream opened yet for this start.
    Idle,
    /// The demux thread published these and waits for the main thread.
    Facts(StreamFacts),
    /// The main thread took the facts and is building the Load.
    Taken,
    /// The main thread's answer, not yet collected by the demux thread.
    Decided(LaneDecision),
    /// Nothing will be fed: the main thread refused the stream, or a teardown is stopping the
    /// demuxer.
    Closed,
    /// The demux thread collected its answer.
    Done,
}

/// One start's hand-off between the demux thread and the main thread (module doc). Lives on
/// `SHARED`; [`Self::reset`] at every start, [`Self::close`] at every teardown before the demux
/// thread is joined, so a teardown wakes a demuxer parked in [`Self::exchange`].
pub(crate) struct LoadHandoff {
    slot: Mutex<Slot>,
    cv: Condvar,
}

impl LoadHandoff {
    pub(crate) const fn new() -> Self {
        LoadHandoff { slot: Mutex::new(Slot::Idle), cv: Condvar::new() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A new start: no facts, no answer. Called before the demux thread is spawned.
    pub(crate) fn reset(&self) {
        *self.lock() = Slot::Idle;
    }

    /// Demux thread: publish the opened stream's facts and wait for the main thread's answer.
    /// `None` when nothing is to be fed (refused, or a teardown).
    pub(crate) fn exchange(&self, facts: StreamFacts) -> Option<LaneDecision> {
        let mut slot = self.lock();
        if matches!(*slot, Slot::Idle) {
            *slot = Slot::Facts(facts);
        }
        while matches!(*slot, Slot::Facts(_) | Slot::Taken) {
            slot = self.cv.wait(slot).unwrap_or_else(|e| e.into_inner());
        }
        match std::mem::replace(&mut *slot, Slot::Done) {
            Slot::Decided(decision) => Some(decision),
            other => {
                *slot = other;
                None
            }
        }
    }

    /// Main thread: the facts, once, when the demux thread has published them.
    pub(crate) fn take_facts(&self) -> Option<StreamFacts> {
        let mut slot = self.lock();
        if !matches!(*slot, Slot::Facts(_)) {
            return None;
        }
        match std::mem::replace(&mut *slot, Slot::Taken) {
            Slot::Facts(facts) => Some(facts),
            _ => unreachable!("matched above"),
        }
    }

    /// Main thread: answer the facts taken. `None` refuses the stream; the demuxer ends without
    /// feeding.
    pub(crate) fn decide(&self, decision: Option<LaneDecision>) {
        let mut slot = self.lock();
        if matches!(*slot, Slot::Taken) {
            *slot = decision.map_or(Slot::Closed, Slot::Decided);
        }
        self.cv.notify_all();
    }

    /// Teardown: whatever the demux thread is waiting for will not come.
    pub(crate) fn close(&self) {
        *self.lock() = Slot::Closed;
        self.cv.notify_all();
    }

    /// Tests that drive the demuxer without a main thread: the answer, given before the facts
    /// exist, which [`Self::exchange`] then collects at once.
    #[cfg(test)]
    pub(crate) fn decide_in_advance(&self, decision: LaneDecision) {
        *self.lock() = Slot::Decided(decision);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> LoadFacts {
        LoadFacts {
            vcodec: "hevc".into(),
            fps: 23.976,
            dovi: crate::metadata::Dovi::NONE,
            acodec: "eac3".into(),
            atmos: true,
            dts_hd: false,
            channels: 6,
            rate: 48_000,
        }
    }

    /// **`LoadFacts` is the Load's identity.** Every field changed alone makes the stream another
    /// one for the Load (a fresh Load); what is not in it — the raster and the bitrate — does not.
    /// Only the codecs change its codec family (`abr::CodecFamily`, hls.js's `codecSet`), which ABR
    /// does not leave without an emergency. The destructure is exhaustive on purpose: a field added
    /// to `LoadFacts` does not compile here until it has its line below.
    #[test]
    fn every_load_fact_alone_is_a_new_load_and_the_bitrate_is_not() {
        let loaded = facts();
        let LoadFacts { vcodec, fps, dovi, acodec, atmos, dts_hd, channels, rate } = loaded.clone();
        let changed: Vec<(&str, LoadFacts, bool)> = vec![
            ("vcodec", LoadFacts { vcodec: if vcodec == "h264" { "hevc" } else { "h264" }.into(), ..loaded.clone() }, true),
            ("fps", LoadFacts { fps: fps * 2.0 + 1.0, ..loaded.clone() }, false),
            ("dovi", LoadFacts { dovi: crate::metadata::Dovi { present: !dovi.present, profile: 8, bl_compat: 1, ..dovi }, ..loaded.clone() }, false),
            ("acodec", LoadFacts { acodec: if acodec == "ac3" { "eac3" } else { "ac3" }.into(), ..loaded.clone() }, true),
            ("atmos", LoadFacts { atmos: !atmos, ..loaded.clone() }, false),
            ("dts_hd", LoadFacts { dts_hd: !dts_hd, ..loaded.clone() }, false),
            ("channels", LoadFacts { channels: channels + 2, ..loaded.clone() }, false),
            ("rate", LoadFacts { rate: rate / 2, ..loaded.clone() }, false),
        ];
        for (field, next, new_family) in changed {
            assert_ne!(next, loaded, "{field} alone must make a fresh Load");
            assert_eq!(next.codec_family() != loaded.codec_family(), new_family, "{field}: codec family");
        }
        let stream = StreamFacts { load: loaded.clone(), width: 1920, height: 1080, audio_bit_rate: 640_000 };
        let rung = StreamFacts { width: 1280, height: 720, audio_bit_rate: 384_000, ..stream.clone() };
        assert_ne!(rung, stream);
        assert_eq!(rung.load, stream.load, "a bitrate or raster change alone is no new Load");
    }

    #[test]
    fn the_demuxer_waits_for_the_answer_and_a_close_wakes_it() {
        let handoff = std::sync::Arc::new(LoadHandoff::new());
        let demux = {
            let handoff = handoff.clone();
            std::thread::spawn(move || handoff.exchange(StreamFacts { load: facts(), ..Default::default() }))
        };
        let taken = loop {
            if let Some(f) = handoff.take_facts() {
                break f;
            }
            std::thread::yield_now();
        };
        assert_eq!(taken.load, facts());
        assert!(handoff.take_facts().is_none(), "the facts are taken once");
        let decision = LaneDecision { acodec: "eac3".into(), achannels: 6, ..Default::default() };
        handoff.decide(Some(decision.clone()));
        assert_eq!(demux.join().unwrap(), Some(decision));

        handoff.reset();
        let demux = {
            let handoff = handoff.clone();
            std::thread::spawn(move || handoff.exchange(StreamFacts::default()))
        };
        while handoff.take_facts().is_none() {
            std::thread::yield_now();
        }
        handoff.close();
        assert_eq!(demux.join().unwrap(), None, "a teardown wakes the waiting demuxer with nothing to feed");

        handoff.reset();
        handoff.close();
        assert_eq!(handoff.exchange(StreamFacts::default()), None, "a teardown before the open is not waited out");
    }
}
