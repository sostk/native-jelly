//! Whether this television can run the app's own GStreamer audio routes, and whether it decodes
//! DTS, checked once per App start without side effects. Settings greys out the GStreamer routes
//! where it fails (`devcaps::unmet`), and a stored one sends its track to the server. Which LG TVs
//! have each part: `docs/lg-audio-stacks.md`.
//!
//! What "without side effects" means here: GStreamer is asked about factories and classes, never
//! to make an element (`nj_bypass_facts` in `src/audio_bypass.c`); the set's own audio libraries
//! and converter device are looked at by the port without loading or opening them
//! (`tv::audio_libraries`, `webos::audio_libraries`).

use std::sync::OnceLock;

/// The bits `nj_bypass_facts` returns (`FACT_*` in `src/audio_bypass.c`).
const FACT_GST: u32 = 1;
const FACT_SINK: u32 = 2;
const FACT_DTS_DECODER: u32 = 4;
const FACT_LG_DECODERS: u32 = 8;

/// What the start-up check found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Readiness {
    /// Every GStreamer and GLib function the bypass calls resolved, and `gst_init` succeeded.
    pub gst: bool,
    /// LG's `audiosink` class has its `pcm-bypass` and `pcm-multi-ch` properties.
    pub sink: bool,
    /// A DTS decoder is registered with a rank above zero.
    pub dts_decoder: bool,
    /// LG's decoder plugin (`lgaudiodec`) is registered: one `<codec>_audiodec` per codec the set
    /// decodes, its `aac_audiodec` always among them.
    pub lg_decoders: bool,
    /// libaabase defines `module_appsrc_push_event` and libaudcommon the `aud_event_value_*`
    /// functions the format event goes through.
    pub lg_events: bool,
    /// libpf calls `gst_pipeline_new` through its PLT, so the app's export sees Starfish's pipeline.
    pub libpf_hook: bool,
    /// `/dev/lg/audio_uimc` (the sample-rate converter's control) is writable.
    pub converter: bool,
}

impl Readiness {
    /// Both GStreamer routes (pass-through and LPCM) have everything they need.
    pub fn gst_routes(&self) -> bool {
        self.gst && self.sink && self.lg_events && self.libpf_hook && self.converter
    }
}

static READINESS: OnceLock<Readiness> = OnceLock::new();
/// The player's question to GStreamer (`nj_bypass_facts`): devcaps may not name the video sink.
static FACTS: OnceLock<fn() -> u32> = OnceLock::new();

/// Run the check on a thread of its own, so the App's start does not wait for GStreamer to load.
/// `facts` asks this set's GStreamer (`player::bypass::gst_facts`).
pub fn start(facts: fn() -> u32) {
    let _ = FACTS.set(facts);
    let _ = std::thread::Builder::new().name("nj-readiness".into()).spawn(|| {
        get();
    });
}

/// The check's result, worked out here (and waited for by any other caller) if [`start`]'s thread
/// has not finished it yet.
pub fn get() -> Readiness {
    *READINESS.get_or_init(check)
}

fn check() -> Readiness {
    // Never started (a host test, a controlled boot): no GStreamer to ask.
    let facts = FACTS.get().map_or(0, |ask| ask());
    let libs = crate::tv::audio_libraries();
    let r = Readiness {
        gst: facts & FACT_GST != 0,
        sink: facts & FACT_SINK != 0,
        dts_decoder: facts & FACT_DTS_DECODER != 0,
        lg_decoders: facts & FACT_LG_DECODERS != 0,
        lg_events: libs.lg_events,
        libpf_hook: libs.libpf_hook,
        converter: libs.converter,
    };
    nj_base::eventlog::log(&format!(
        "audio: start-up check: GStreamer {}, audiosink {}, LG event functions {}, libpf hook {}, converter {}, DTS decoder {}, LG decoders {} -> GStreamer routes {}",
        yes(r.gst),
        yes(r.sink),
        yes(r.lg_events),
        yes(r.libpf_hook),
        yes(r.converter),
        yes(r.dts_decoder),
        yes(r.lg_decoders),
        if r.gst_routes() { "available" } else { "unavailable" },
    ));
    r
}

fn yes(v: bool) -> &'static str {
    if v { "yes" } else { "no" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gstreamer_routes_need_every_check() {
        let all = Readiness { gst: true, sink: true, dts_decoder: false, lg_decoders: true, lg_events: true, libpf_hook: true, converter: true };
        assert!(all.gst_routes(), "the DTS decoder is not one of them");
        for off in [
            Readiness { gst: false, ..all },
            Readiness { sink: false, ..all },
            Readiness { lg_events: false, ..all },
            Readiness { libpf_hook: false, ..all },
            Readiness { converter: false, ..all },
        ] {
            assert!(!off.gst_routes(), "{off:?}");
        }
    }
}
