//! Whether this television can run the app's own GStreamer audio routes, checked at most once per
//! App run and without side effects: at App start where a saved row's route needs GStreamer, else
//! when Settings → Audio output first opens. Settings greys out the GStreamer routes where it
//! fails or has not finished (`devcaps::unmet`), and a stored one sends its track to the server.
//! Which LG TVs have each part: `docs/lg-audio-stacks.md`.
//!
//! What "without side effects" means here: GStreamer is asked about factories and classes, never
//! to make an element (`nj_bypass_facts` in `src/audio_bypass.c`); the set's own audio libraries,
//! sink plugin file and converter device are looked at by the port without loading or opening them
//! (`tv::audio_libraries`, `webos::audio_libraries`). GStreamer is asked only where every one of
//! those file checks passes: elsewhere no GStreamer route can be offered, and the check neither
//! initialises GStreamer nor loads LG's plugin.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use crate::tv::AudioLibraries;

/// The bits `nj_bypass_facts` returns (`FACT_*` in `src/audio_bypass.c`).
const FACT_GST: u32 = 1;
const FACT_SINK: u32 = 2;

/// What the check found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Readiness {
    /// Every GStreamer and GLib function the bypass calls resolved, and `gst_init` succeeded.
    pub gst: bool,
    /// LG's `audiosink` class has its `pcm-bypass` and `pcm-multi-ch` properties.
    pub sink: bool,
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

/// The check's result, and whether a thread was started to work it out.
struct Check {
    result: OnceLock<Readiness>,
    started: AtomicBool,
}

impl Check {
    const fn new() -> Self {
        Self { result: OnceLock::new(), started: AtomicBool::new(false) }
    }

    /// Work `check` out on a thread of its own, once.
    fn start(&'static self, check: impl FnOnce() -> Readiness + Send + 'static) {
        if self.started.swap(true, Ordering::Relaxed) {
            return;
        }
        let _ = std::thread::Builder::new().name("nj-readiness".into()).spawn(move || {
            self.result.get_or_init(check);
            // Wakes the UI: rows built without the result are rebuilt ([`finished`]).
            nj_machine::idle::invalidate();
        });
    }

    fn get(&self, wait: bool, check: impl FnOnce() -> Readiness) -> Readiness {
        if wait {
            *self.result.get_or_init(check)
        } else {
            self.result.get().copied().unwrap_or_default()
        }
    }
}

static CHECK: Check = Check::new();
/// The player's question to GStreamer (`nj_bypass_facts`): devcaps may not name the video sink.
static FACTS: OnceLock<fn() -> u32> = OnceLock::new();

/// Hand the check its question to this set's GStreamer (`player::bypass::gst_facts`), at App start.
pub fn provide(facts: fn() -> u32) {
    let _ = FACTS.set(facts);
}

/// Run the check, if it has not been started: on a thread of its own, so that neither the App's
/// start nor a page waits for GStreamer to load. Where there is no GStreamer question
/// ([`provide`] was not called: the simulator, a controlled boot, a host test) it is worked out
/// here, so that those runs stay deterministic.
pub fn start() {
    if FACTS.get().is_some() {
        CHECK.start(check);
    } else {
        CHECK.get(true, check);
    }
}

/// The check's result. With `wait` (a saved row's route needs GStreamer), one that is not there yet
/// is waited for, or worked out here; without it, this never blocks and answers
/// [`Readiness::default`] until the check has finished.
pub fn get(wait: bool) -> Readiness {
    CHECK.get(wait, check)
}

/// Whether the check has finished.
pub fn finished() -> bool {
    #[cfg(any(test, feature = "test-support"))]
    if HELD.with(std::cell::Cell::get) {
        return false;
    }
    CHECK.result.get().is_some()
}

#[cfg(any(test, feature = "test-support"))]
thread_local!(static HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Make [`finished`] answer no on this thread, so a test can see a page whose check is running.
#[cfg(any(test, feature = "test-support"))]
pub fn hold_for_test(held: bool) {
    HELD.with(|h| h.set(held));
}

fn check() -> Readiness {
    let started = std::time::Instant::now();
    let libs = crate::tv::audio_libraries();
    let (r, asked) = read(libs, FACTS.get().copied());
    let gst = if asked {
        format!("GStreamer {}, audiosink {}", yes(r.gst), yes(r.sink))
    } else {
        "GStreamer not asked".into()
    };
    nj_base::eventlog::log(&format!(
        "audio: check: LG sink plugin {}, LG event functions {}, libpf hook {}, converter {}, {gst} -> GStreamer routes {} ({} ms)",
        yes(libs.sink_plugin),
        yes(r.lg_events),
        yes(r.libpf_hook),
        yes(r.converter),
        if r.gst_routes() { "available" } else { "unavailable" },
        started.elapsed().as_millis(),
    ));
    r
}

/// The file checks' findings, and GStreamer's (`facts`) only where every file check passed; the
/// flag says whether it was asked.
fn read(libs: AudioLibraries, facts: Option<impl FnOnce() -> u32>) -> (Readiness, bool) {
    let files = libs.sink_plugin && libs.lg_events && libs.libpf_hook && libs.converter;
    let facts = facts.filter(|_| files).map(|ask| ask());
    let asked = facts.is_some();
    let facts = facts.unwrap_or(0);
    let r = Readiness {
        gst: facts & FACT_GST != 0,
        sink: facts & FACT_SINK != 0,
        lg_events: libs.lg_events,
        libpf_hook: libs.libpf_hook,
        converter: libs.converter,
    };
    (r, asked)
}

fn yes(v: bool) -> &'static str {
    if v { "yes" } else { "no" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    const ALL_FILES: AudioLibraries = AudioLibraries { lg_events: true, libpf_hook: true, converter: true, sink_plugin: true };

    #[test]
    fn a_caller_that_does_not_wait_neither_asks_gstreamer_nor_waits() {
        static CHECK: Check = Check::new();
        static ASKED: AtomicU32 = AtomicU32::new(0);
        let check = || read(ALL_FILES, Some(|| { ASKED.fetch_add(1, Ordering::SeqCst); FACT_GST })).0;
        // The default configuration: no saved route needs GStreamer.
        assert_eq!(CHECK.get(false, check), Readiness::default());
        assert_eq!(ASKED.load(Ordering::SeqCst), 0);
        // A saved GStreamer route: started, and waited for.
        CHECK.start(check);
        assert!(CHECK.get(true, check).gst);
        assert!(CHECK.get(false, check).gst, "finished: read without waiting");
        assert_eq!(ASKED.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn opening_the_page_again_does_not_check_again() {
        static CHECK: Check = Check::new();
        static ASKED: AtomicU32 = AtomicU32::new(0);
        let check = || read(ALL_FILES, Some(|| { ASKED.fetch_add(1, Ordering::SeqCst); FACT_SINK })).0;
        CHECK.start(check);
        CHECK.start(check);
        while CHECK.result.get().is_none() {
            std::thread::yield_now();
        }
        CHECK.start(check);
        assert!(CHECK.get(true, check).sink);
        assert_eq!(ASKED.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn gstreamer_is_asked_only_where_every_file_check_passes() {
        let facts = || FACT_GST | FACT_SINK;
        let (r, asked) = read(ALL_FILES, Some(facts));
        assert!(asked && r.gst_routes());
        for libs in [
            AudioLibraries { lg_events: false, ..ALL_FILES },
            AudioLibraries { libpf_hook: false, ..ALL_FILES },
            AudioLibraries { converter: false, ..ALL_FILES },
            AudioLibraries { sink_plugin: false, ..ALL_FILES },
        ] {
            let (r, asked) = read(libs, Some(|| -> u32 { panic!("GStreamer asked") }));
            assert!(!asked && !r.gst && !r.sink, "{libs:?}");
        }
        assert!(!read(ALL_FILES, None::<fn() -> u32>).1, "no GStreamer to ask");
    }

    #[test]
    fn the_gstreamer_routes_need_every_check() {
        let all = Readiness { gst: true, sink: true, lg_events: true, libpf_hook: true, converter: true };
        assert!(all.gst_routes());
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
