//! The Starfish Load is declared from the stream the demuxer actually opened, not from what the
//! route predicted the server would send.
//!
//! **The failure under test.** For a conversion, the route used to describe the server's output
//! from the request it made: the codec list the URL names (`AudioCodec=ac3`) told the planner the
//! audio would arrive as AC-3, and the engine declared `"AC3"` from that before a byte had been
//! read. The server decides what it sends — it copies an E-AC-3 track the list does not even name
//! when the rung's bitrate allows — so the Load described one codec while the demuxer fed another:
//! the audio ES is left unconfigured and, through audioSync, the video sink stalls with it.
//!
//! **What is real here.** The file (an H.264 + 5.1 E-AC-3 Matroska written by the `ffmpeg` CLI),
//! the loopback HTTP transport, the bundled FFmpeg's host build, `ff::demux`, the engine's start and
//! the pump that drives it, over the host sink (`ffi_host`). The route is planted as the planner
//! left it for that URL: a progressive conversion whose stream codecs read `h264` / `ac3`.
//!
//! `#[ignore]`d like the other real-FFmpeg tests, and needs `hostsim` for the host sink. Run it with:
//! `cd rust-modules && NJ_FFMPEG_DIR=<dir holding libav*-plx.*> CARGO_INCREMENTAL=0
//! cargo +nightly test --lib --features hostsim ff::load_facts_tests -- --ignored`

use super::image_subtitle_tests::bind_host_ffmpeg;
use super::late_audio_tests::{tool_present, FileServer, Scratch};
use super::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// How long the start gets to issue its Load: an open of a ~1 MB loopback file, well under a
/// second when healthy.
const LOAD_DEADLINE: Duration = Duration::from_secs(10);

/// Write a 2 s Matroska: 320x240 H.264 and 5.1 E-AC-3 at 48 kHz.
fn generate_eac3(dir: &Path) -> PathBuf {
    let out = dir.join("eac3.mkv");
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args(["-f", "lavfi", "-i", "testsrc=s=320x240:r=25:d=2"])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=2"])
        .args(["-map", "0:v", "-map", "1:a"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "25"])
        .args(["-c:a", "eac3", "-ac", "6", "-b:a", "384k"])
        .arg(&out)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg could not write the fixture");
    out
}

/// Write a 2 s Matroska: 320x240 H.264 and no audio track.
fn generate_silent(dir: &Path) -> PathBuf {
    let out = dir.join("silent.mkv");
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args(["-f", "lavfi", "-i", "testsrc=s=320x240:r=25:d=2"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "25"])
        .arg(&out)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg could not write the fixture");
    out
}

/// Puts the process-wide player state back however the test leaves.
struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        crate::player::ffi_host::force_clocksink_for_test(false);
        crate::player::ffi_host::reset_native_lifecycle_for_test();
        // The stop parks the native object for a frame poll these tests never run.
        SHARED.test_force_native_idle();
        SHARED.reset_session();
        crate::route::reset_player_control_for_test(crate::route::idle_session_for_test());
    }
}

/// Start the engine over `url` with the route `ps` holds, pump until it has issued its Load, and
/// return the payload and the audio declaration code (`dg_load_a`), then stop.
fn declared_load(ps: &mut crate::route::PlaybackSession, url: &str) -> (String, i32) {
    crate::route::set_url(ps, url);
    crate::player::ffi_host::force_clocksink_for_test(true);
    let mut pa = crate::player::adapter::PlayerAdapter::new(unsafe { nj_base::task::MainThread::assume() });
    let outcome = crate::player::start_bufferfeed_tracked(ps, &mut pa);
    assert!(
        matches!(outcome, crate::player::BufferfeedStartOutcome::Launched(_)),
        "the start did not launch: {outcome:?}"
    );
    let started = Instant::now();
    let payload = loop {
        let payload = pa.engine().map_or_else(String::new, |e| e.payload.to_string_lossy().into_owned());
        if !payload.is_empty() {
            break payload;
        }
        assert!(!SHARED.demux_failed.load(Ordering::Relaxed), "the Load was refused");
        assert!(started.elapsed() < LOAD_DEADLINE, "no Load was issued within {LOAD_DEADLINE:?}");
        crate::player::pump(ps, &mut pa, started.elapsed().as_millis() as u32);
        std::thread::sleep(Duration::from_millis(5));
    };
    let code = SHARED.dg_load_a.load(Ordering::Relaxed);
    crate::player::stop_bufferfeed(ps, &mut pa);
    (payload, i32::from(code))
}

/// **The regression.** A progressive conversion whose URL asked for `AudioCodec=ac3` and whose
/// stream carries E-AC-3 declares `AC3 PLUS` (diagnostic code 2), not the `AC3` the URL predicted.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg — run by `make check-ffmpeg`"]
fn a_conversion_declares_the_audio_its_stream_carries_not_the_url_prediction() {
    if !tool_present("ffmpeg") {
        assert!(std::env::var_os("CI").is_none(), "ffmpeg is missing under CI");
        eprintln!("SKIP: the ffmpeg command line tool is not installed");
        return;
    }
    let _serial = nj_base::testlock::serial();
    bind_host_ffmpeg();
    super::ABI_OK.store(true, Ordering::Relaxed);
    FEED_AUDIO.store(true, Ordering::Relaxed);
    let _cleanup = Cleanup;
    let mut ps = crate::route::PlaybackSession::IDLE;
    crate::route::reset_player_control_for_test(&ps);
    SHARED.reset_session();
    SHARED.seek_to_ns.store(-1, Ordering::Relaxed);
    SHARED.desired_audio_idx.store(-1, Ordering::Relaxed);

    let scratch = Scratch::new("load-facts-eac3");
    let server = FileServer::start(&generate_eac3(&scratch.0));
    // The route as the planner leaves a progressive conversion of this request: the URL's lists
    // named h264 and ac3, so the stream codecs read h264 / ac3.
    crate::route::install_transcode_for_test(&mut ps, false, false);
    crate::route::set_stream_codecs(&mut ps, "h264", "ac3");
    let url = format!(
        "http://127.0.0.1:{}/Videos/1/stream.mkv?VideoCodec=h264&AudioCodec=ac3",
        server.port
    );
    let (payload, code) = declared_load(&mut ps, &url);
    assert!(
        payload.contains("\"AC3 PLUS\""),
        "the Load must declare the E-AC-3 the stream carries; it declared: {payload}"
    );
    assert_eq!(code, 2, "dg_load_a must read E-AC-3 (2)");
}

/// **A file without an audio track starts.** Its Load declares no audio; it is not refused for
/// naming no codec.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg — run by `make check-ffmpeg`"]
fn a_file_without_an_audio_track_is_loaded_without_audio() {
    if !tool_present("ffmpeg") {
        assert!(std::env::var_os("CI").is_none(), "ffmpeg is missing under CI");
        eprintln!("SKIP: the ffmpeg command line tool is not installed");
        return;
    }
    let _serial = nj_base::testlock::serial();
    bind_host_ffmpeg();
    super::ABI_OK.store(true, Ordering::Relaxed);
    FEED_AUDIO.store(true, Ordering::Relaxed);
    let _cleanup = Cleanup;
    let mut ps = crate::route::PlaybackSession::IDLE;
    crate::route::reset_player_control_for_test(&ps);
    SHARED.reset_session();
    SHARED.seek_to_ns.store(-1, Ordering::Relaxed);
    SHARED.desired_audio_idx.store(-1, Ordering::Relaxed);

    let scratch = Scratch::new("load-facts-silent");
    let server = FileServer::start(&generate_silent(&scratch.0));
    crate::route::install_transcode_for_test(&mut ps, false, false);
    crate::route::set_stream_codecs(&mut ps, "h264", "ac3");
    let url = format!("http://127.0.0.1:{}/Videos/1/stream.mkv", server.port);
    let (payload, code) = declared_load(&mut ps, &url);
    assert!(payload.contains(r#""needAudio":false"#), "{payload}");
    assert!(!payload.contains(r#""audio":"#), "no audio codec is declared: {payload}");
    assert_eq!(code, 0, "dg_load_a must read no audio (0)");
}

/// **A demuxer that refuses before its facts fails the start.** FFmpeg missing from the app
/// directory, or not the ABI this build reads (`ABI_OK` false), makes `ff::demux` refuse at once.
/// The Load waits for the facts that refusal never publishes, so the pump's `load_pending` arm
/// must see the failure (`demux_failed`) or the player stays in Connecting with no error. Needs
/// no FFmpeg: the refusal happens before any is called.
#[test]
fn a_demuxer_refused_by_the_ffmpeg_abi_check_fails_the_start() {
    let _serial = nj_base::testlock::serial();
    let abi = super::ABI_OK.swap(false, Ordering::Relaxed);
    let _cleanup = Cleanup;
    let mut ps = crate::route::PlaybackSession::IDLE;
    crate::route::reset_player_control_for_test(&ps);
    SHARED.reset_session();
    SHARED.seek_to_ns.store(-1, Ordering::Relaxed);
    crate::route::install_transcode_for_test(&mut ps, false, false);
    crate::route::set_stream_codecs(&mut ps, "h264", "ac3");
    // Never dialled: the refusal comes first.
    crate::route::set_url(&mut ps, "http://127.0.0.1:9/Videos/1/stream.mkv");
    crate::player::ffi_host::force_clocksink_for_test(true);
    let mut pa = crate::player::adapter::PlayerAdapter::new(unsafe { nj_base::task::MainThread::assume() });
    let outcome = crate::player::start_bufferfeed_tracked(&mut ps, &mut pa);
    assert!(
        matches!(outcome, crate::player::BufferfeedStartOutcome::Launched(_)),
        "the start did not launch: {outcome:?}"
    );
    let started = Instant::now();
    let mut state = crate::player::state(&ps);
    while started.elapsed() < LOAD_DEADLINE && state != crate::player::PlaybackState::Error {
        crate::player::pump(&mut ps, &mut pa, started.elapsed().as_millis() as u32);
        state = crate::player::state(&ps);
        std::thread::sleep(Duration::from_millis(5));
    }
    let issued = pa.engine().is_some_and(|e| !e.payload.is_empty());
    crate::player::stop_bufferfeed(&mut ps, &mut pa);
    super::ABI_OK.store(abi, Ordering::Relaxed);
    assert!(!issued, "no Load is issued without the stream's facts");
    assert_eq!(state, crate::player::PlaybackState::Error, "the refused demuxer must fail the start, not leave it Connecting");
}
