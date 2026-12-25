//! Lossless audio to an eARC receiver without root, where LG's audiosink has a pass-through mode
//! (tested on an LG G6, webOS 26 release 11.2.0, with an LG soundbar on eARC).
//! Kodi's route (xbmc/xbmc#30556): the app plays the bitstream through LG's audiosink in its own
//! GStreamer pipeline, which the set's audio service then routes to eARC untouched
//! (`docs/audio-bypass.md`; which TVs have what it needs: `docs/lg-audio-stacks.md`).
//!
//! The title's Load declares no audio, so Starfish plays the picture alone. The demuxer packs the
//! track as for the DD+ carrier ([`super::es_carrier`]: TrueHD as MAT and DTS-HD as type IV on the
//! 8-channel 192 kHz carrier, a DTS row's core on a 2-channel one at four times its rate) and queues each 32 ms
//! chunk as the AU of the audio lane;
//! `engine::feed_audio_lane` hands each one to [`push`] instead of Starfish's Feed, with the
//! timestamp it would have been fed with. `src/audio_bypass.c` plays them on Starfish's clock and
//! base time, each at its running time in Starfish's video segment, so the pump's priming, feed
//! pacing, pause and seek drive the sound as they drive the picture.
//!
//! Main thread: [`arm`] before the Load (the demuxer then packs for the bypass), [`tick`] every pump
//! frame (attaches once the Load has returned and made its pipeline, then follows Starfish's
//! pipeline), [`flush`] on an in-place seek, [`stop`] at teardown. The stream is registered with the
//! audio service from GStreamer's streaming thread right before its first buffer reaches the sink
//! ([`nj_bypass_connect`], as LG's own player does it) and unregistered after [`stop`].
//!
//! **Armed by the owner's choice.** A row of Settings → Audio output set to *GStreamer* or
//! *PCM via GStreamer* arms the bypass for that format on a set that passes the audio check
//! (`devcaps::readiness`; elsewhere the route is greyed out). A bitstream that cannot go out on the
//! output read at the start goes as PCM instead (`route::audio_output::gst_passthrough`); the
//! receiver's formats are not checked. A receiver that cannot take one plays silence, the event log
//! says where it stopped (`bypass:` lines), and the owner picks another route
//! (`docs/audio-bypass.md`).
//!
//! The eARC output is left as the audio service sets it: Kodi writes the ALSA control `Sndout EARC
//! Outputtype` back to mixed PCM around each pipeline, and this app writes no ALSA control. It stays
//! in pass-through after a bypass until the next playback sets it, which then plays normally.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

use nj_base::task::MainThread;

use super::{log, sink};

/// What this set's GStreamer offers the bypass (`FACT_*` in `src/audio_bypass.c`), for the audio
/// check (`devcaps::readiness`). Any thread; worked out once. Asks the installed sink
/// itself, not [`sink`], whose release fence answers nothing: the facts do not touch the playback.
pub(crate) fn gst_facts() -> u32 {
    nj_platform::tv::sink::installed().audio_bypass_facts()
}

/// The stream being played, from [`arm`]. `pipeline_id` is its own id with the audio service, not
/// the Starfish Load's media id: registered under the media id, the stream was gone from the audio
/// service again during playback (`UMI/getStatus` listed no pipeline 12 s in, and the soundbar got
/// silence; an LG G6, webOS 26, 2026-12-14), as the media framework manages that id itself.
#[derive(Clone)]
struct Stream {
    truehd: bool,
    atmos: bool,
    /// Multichannel PCM ([`arm_pcm`]), not a bitstream on the carrier.
    pcm: bool,
    pipeline_id: String,
}

/// A pipeline id of the bypass's own for one playback: 31 hex digits, unique in this process.
fn own_pipeline_id() -> String {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mixed = nanos ^ (u128::from(std::process::id()) << 96) ^ (u128::from(SEQ.fetch_add(1, Ordering::Relaxed)) << 80);
    format!("{:031x}", mixed & ((1u128 << 124) - 1))
}

static STREAM: Mutex<Option<Stream>> = Mutex::new(None);
/// The audio service client that registered the stream, held until the stream is removed: the
/// service drops a pipeline when the client that registered it leaves the bus.
static BUS: Mutex<Option<Box<dyn nj_platform::tv::AudioSession>>> = Mutex::new(None);
static ATTACHED: AtomicBool = AtomicBool::new(false);
/// libpf's pipeline count before this playback's Load: attach only to a pipeline made after it.
static PIPELINES_BEFORE: AtomicU32 = AtomicU32::new(0);
/// This playback sends PCM, not the carrier: the AUs are interleaved samples from the converter.
static PCM: AtomicBool = AtomicBool::new(false);
/// The PCM format was handed to the pipeline for this playback.
static FORMAT_SET: AtomicBool = AtomicBool::new(false);

/// The playback being started plays its sound through the bypass: pack for it, and remember libpf's
/// pipeline count so [`tick`] attaches to this Load's pipeline.
pub(crate) fn arm(truehd: bool, atmos: bool, dts_core_rate: Option<u32>) {
    super::es_carrier::set_bypass(truehd, dts_core_rate);
    PCM.store(false, Ordering::Release);
    FORMAT_SET.store(false, Ordering::Release);
    PIPELINES_BEFORE.store(sink().audio_bypass_pipelines(), Ordering::Release);
    ATTACHED.store(false, Ordering::Release);
    *STREAM.lock().unwrap_or_else(|e| e.into_inner()) = Some(Stream { truehd, atmos, pcm: false, pipeline_id: own_pipeline_id() });
    // The carrier as `set_bypass` set it: the values the pipeline's caps are built from.
    let (rate, channels) = super::es_carrier::bypass_format();
    log(&format!(
        "bypass: armed for {}{} ({channels} channels, {rate} Hz, Load without audio)",
        if truehd { "TrueHD as MAT" } else if channels == 2 { "the DTS core as type I-III" } else { "DTS as type IV" },
        if atmos { ", Atmos" } else { "" }
    ));
}

/// The playback being started plays its LPCM track (`what`, for the log) through the bypass as
/// multichannel PCM: the converter reads it into interleaved 32-bit samples at the source's rate
/// and channels (`ff::audio_convert::ConvertPlan::bypass_pcm`) instead of encoding AC-3, and the pipeline takes
/// them as raw PCM, as Kodi's xbmc/xbmc#30556 does. Measured behind the `lpcm-bypass` debug
/// trigger first.
pub(crate) fn arm_pcm(what: &str) {
    crate::ff::audio_convert::PCM_RATE.store(0, Ordering::Release);
    crate::ff::audio_convert::PCM_CHANNELS.store(0, Ordering::Release);
    PCM.store(true, Ordering::Release);
    FORMAT_SET.store(false, Ordering::Release);
    PIPELINES_BEFORE.store(sink().audio_bypass_pipelines(), Ordering::Release);
    ATTACHED.store(false, Ordering::Release);
    *STREAM.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(Stream { truehd: false, atmos: false, pcm: true, pipeline_id: own_pipeline_id() });
    log(&format!("bypass: armed for {what} as multichannel PCM (the source's rate and channels, Load without audio)"));
}

/// Is the playback's sound going through the bypass?
pub(crate) fn on() -> bool {
    super::es_carrier::bypass() || PCM.load(Ordering::Acquire)
}

/// Has the armed bypass attached to the Load's pipeline ([`tick`])? Until it has, [`push`] answers
/// BufferFull and no sound reaches the sink.
pub(crate) fn attached() -> bool {
    ATTACHED.load(Ordering::Acquire)
}

/// Every pump frame. `loaded`: the Load has returned (the engine is past `Stage::Loading`).
pub(crate) fn tick(mt: &MainThread, loaded: bool) {
    if !on() {
        return;
    }
    if !ATTACHED.load(Ordering::Acquire) {
        if !loaded || sink().audio_bypass_pipelines() == PIPELINES_BEFORE.load(Ordering::Acquire) {
            return;
        }
        // SAFETY: main thread, after this playback's Load returned and made the newest pipeline.
        if unsafe { sink().audio_bypass_attach(mt) } == 0 {
            return;
        }
        ATTACHED.store(true, Ordering::Release);
    }
    // SAFETY: main thread, attached.
    unsafe { sink().audio_bypass_tick(mt) };
}

/// One audio-lane AU (a packed chunk, [`super::es_carrier::take_chunk`]) at the Starfish feed
/// timestamp `pts`: the reply byte of a Feed, `b'O'` taken, `b'B'` not now.
pub(crate) fn push(mt: &MainThread, au: &[u8], pts: i64) -> u8 {
    thread_local! {
        static CHUNK: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    if !ATTACHED.load(Ordering::Acquire) {
        return b'B';
    }
    if PCM.load(Ordering::Acquire) {
        if !FORMAT_SET.load(Ordering::Acquire) {
            let rate = crate::ff::audio_convert::PCM_RATE.load(Ordering::Acquire);
            let channels = crate::ff::audio_convert::PCM_CHANNELS.load(Ordering::Acquire);
            if rate == 0 || channels == 0 {
                return b'B';
            }
            // SAFETY: main thread, before the first push makes the pipeline.
            unsafe { sink().audio_bypass_format(mt, true, rate, channels) };
            FORMAT_SET.store(true, Ordering::Release);
            log(&format!("bypass: PCM {channels} channels at {rate} Hz, S32LE"));
        }
        // SAFETY: main thread; `au` is readable for the call, which copies it.
        let reply = unsafe { sink().audio_bypass_push(mt, au.as_ptr(), au.len() as u32, pts) } as u8;
        if reply == b'E' {
            log("bypass: the audio pipeline refused a PCM chunk");
        }
        return reply;
    }
    if !FORMAT_SET.swap(true, Ordering::AcqRel) {
        // SAFETY: main thread, before the first push makes the pipeline.
        let (rate, channels) = super::es_carrier::bypass_format();
        unsafe { sink().audio_bypass_format(mt, false, rate, channels) };
        log(&format!("bypass: the bitstream on a {channels}-channel {rate} Hz carrier"));
    }
    CHUNK.with_borrow_mut(|chunk| {
        if !super::es_carrier::expand(au, chunk) {
            log(&format!("bypass: an audio AU of {} bytes is no packed chunk; silence sent", au.len()));
            chunk.clear();
            chunk.resize(super::es_carrier::bypass_chunk(), 0);
        }
        // SAFETY: main thread; `chunk` is readable for the call, which copies it.
        let reply = unsafe { sink().audio_bypass_push(mt, chunk.as_ptr(), chunk.len() as u32, pts) } as u8;
        if reply == b'E' {
            log("bypass: the audio pipeline refused a chunk");
        }
        reply
    })
}

/// An in-place seek: what is queued belongs to the old position.
pub(crate) fn flush(mt: &MainThread) {
    if ATTACHED.load(Ordering::Acquire) {
        // SAFETY: main thread, attached.
        unsafe { sink().audio_bypass_flush(mt) };
    }
}

/// Teardown: stop the pipeline, and remove the stream from the audio service on a worker, through
/// the client that registered it, which then leaves the bus.
pub(crate) fn stop(mt: &MainThread) {
    let stream = STREAM.lock().unwrap_or_else(|e| e.into_inner()).take();
    PCM.store(false, Ordering::Release);
    if !ATTACHED.swap(false, Ordering::AcqRel) {
        return;
    }
    // SAFETY: main thread, attached; nothing reaches the pipeline after this.
    let connected = unsafe { sink().audio_bypass_close(mt) };
    log(&format!("bypass: stopped (the sink took a buffer: {connected})"));
    let bus = BUS.lock().unwrap_or_else(|e| e.into_inner()).take();
    let (Some(stream), Some(bus)) = (stream, bus) else { return };
    let spawned = nj_base::task::spawn_small("bypass unregister", move || {
        log_answers(&bus.disconnect(&stream.pipeline_id));
    });
    if !spawned {
        log("bypass: no worker for UMI/disconnect and UMI/unregister");
    }
}

fn log_answers(answers: &[nj_platform::tv::AudioAnswer]) {
    for (method, answer) in answers {
        match answer {
            Ok(reply) => log(&format!("bypass: {method} accepted: {}", reply.chars().take(300).collect::<String>())),
            Err(why) => log(&format!("bypass: {method} refused: {why}")),
        }
    }
}

/// Called by `src/audio_bypass.c` on GStreamer's streaming thread when the first buffer reaches the
/// sink, after it configured the sink's converter and before the buffer goes on: register and
/// connect the stream. Blocking, three bus round trips, as in LG's own player.
#[no_mangle]
pub extern "C" fn nj_bypass_connect() {
    let _ = std::panic::catch_unwind(|| {
        let Some(stream) = STREAM.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            log("bypass: first buffer with no stream armed");
            return;
        };
        let bus = match nj_platform::tv::audio_session() {
            Ok(bus) => bus,
            Err(why) => {
                log(&format!("bypass: no audio service client ({why}); the stream is not registered"));
                return;
            }
        };
        // TrueHD and DTS-HD on the 8-channel carrier; decoded PCM with the channels the converter opened.
        let channels = if stream.pcm { crate::ff::audio_convert::PCM_CHANNELS.load(Ordering::Acquire).max(2) } else { super::es_carrier::bypass_format().1 };
        log_answers(&bus.connect(&nj_platform::tv::AudioStream {
            pipeline_id: stream.pipeline_id.clone(), truehd: stream.truehd, atmos: stream.atmos, channels }));
        *BUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(bus);
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn each_playback_gets_its_own_pipeline_id() {
        let (a, b) = (super::own_pipeline_id(), super::own_pipeline_id());
        assert_ne!(a, b);
        assert!(a.len() == 31 && a.chars().all(|c| c.is_ascii_hexdigit()), "{a}");
    }
}
