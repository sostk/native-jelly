//! **The brightness an HDR10 film was graded for, at every keyframe.**
//!
//! Two HEVC prefix SEI messages state it: the mastering display (type 137, H.265 D.2.28) and the
//! content light level, MaxCLL and MaxFALL (144, D.2.35). An encode that does not repeat its headers
//! has both in the file's first access unit alone. The television reads them from the stream it is
//! fed and does not keep them: after a resume, and after a seek, its own report of the picture
//! (`videooutput/getStatus`, `videoInfo.sei`, webOS 26) had 0 in every field for such a film, and all
//! the numbers when it was played from the start. It need not keep them: the message lasts until the
//! end of its coded video sequence (D.3.28), and the next IDR begins a new one.
//!
//! So each keyframe that lacks one is given the one that was read last. They go directly before the
//! first slice, after every SEI of the keyframe's own: a buffering period, a picture timing and a
//! decoding unit information message may follow no other kind, and an active parameter sets message
//! must be the first of all (D.3.1). Only these two payloads are taken over, whatever else shared
//! their NAL unit, and each is written as an SEI NAL unit of its own, the way encoders write them.
//!
//! What a stream states at its beginning holds for that stream, whether it is the file, a copy that a
//! server sends beside converted sound, or the server's own encode. Two kinds are fed as they come: a
//! live channel, where another programme follows, and a copy that the server begins in the middle of the
//! film, whose first access unit is not in it.
use super::{nal_units, push_escaped, sei_rbsp, NalFraming};
use crate::player::picture::sei_messages;

const MASTERING_DISPLAY: u8 = 137;
const LIGHT_LEVEL: u8 = 144;

/// The two payloads as they were read last. Both have one fixed size; any other is damage.
#[derive(Default)]
pub(super) struct HdrLevels {
    mastering: Option<[u8; 24]>,
    light: Option<[u8; 4]>,
    logged: bool,
}

impl HdrLevels {
    /// Take over what the access unit `au` states ahead of its first slice: (mastering display, light
    /// level).
    pub(super) fn note(&mut self, au: &[u8], framing: NalFraming) -> (bool, bool) {
        let mut stated = (false, false);
        let kind = |nal: &[u8]| (nal[0] >> 1) & 0x3f;
        for nal in nal_units(au, framing).take_while(|nal| kind(nal) >= 32) {
            let Some(sei) = nal.get(2..).filter(|_| kind(nal) == 39) else { continue };
            for (message, payload) in sei_messages(&sei_rbsp(sei)) {
                if message == usize::from(MASTERING_DISPLAY) {
                    if let Ok(payload) = payload.try_into() {
                        (self.mastering, stated.0) = (Some(payload), true);
                    }
                } else if message == usize::from(LIGHT_LEVEL) {
                    if let Ok(payload) = payload.try_into() {
                        (self.light, stated.1) = (Some(payload), true);
                    }
                }
            }
        }
        stated
    }

    /// What the keyframe `au` has to be given, as Annex-B NAL units: nothing where it states both
    /// itself, or where the stream never stated them.
    pub(super) fn missing(&mut self, au: &[u8], framing: NalFraming) -> Vec<u8> {
        let (mastering, light) = self.note(au, framing);
        let mut out = Vec::new();
        if let Some(payload) = self.mastering.filter(|_| !mastering) {
            push_sei(MASTERING_DISPLAY, &payload, &mut out);
        }
        if let Some(payload) = self.light.filter(|_| !light) {
            push_sei(LIGHT_LEVEL, &payload, &mut out);
        }
        if !out.is_empty() && !std::mem::replace(&mut self.logged, true) {
            crate::player::log(&format!("ff: keyframes are given the HDR10 levels they lack ({} bytes each)", out.len()));
        }
        out
    }
}

/// One prefix SEI NAL unit with one message. Layer 0 and temporal sub-layer 0, as a keyframe's slices.
fn push_sei(message: u8, payload: &[u8], out: &mut Vec<u8>) {
    let mut rbsp = vec![message, payload.len() as u8];
    rbsp.extend_from_slice(payload);
    rbsp.push(0x80);
    out.extend_from_slice(&[0, 0, 0, 1, 39 << 1, 1]);
    push_escaped(&rbsp, out);
}
