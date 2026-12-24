//! A LIVE channel, demuxed through the real `ff::demux`: an endless MPEG-TS body with no length,
//! served the way Jellyfin serves `/LiveTv/LiveStreamFiles/<id>/stream.ts` (measured against a
//! Jellyfin 12.0.0 M3U tuner, 2026-12-02): `200 OK`, `Content-Type: video/mp2t`,
//! `Transfer-Encoding: chunked`, and a `Range` request answered with the same `200` from the live
//! edge, so nothing can be sought and nothing is ever complete.
//!
//! **Real here:** the stream (the `ffmpeg` CLI encoding a test pattern in real time, `-re`, exactly
//! as a tuner delivers it), the HTTP framing, the bundled FFmpeg, `ff::demux` and the production
//! `AuQueue` caps. **Not real:** the consumer, which pops both lanes as fast as they fill.
//!
//! Like `ff_late_audio_tests`, it needs the host FFmpeg libraries and the `ffmpeg` CLI, so it is
//! `#[ignore]`d in the plain suite (`make check-ffmpeg` runs it; `NJ_FFMPEG_DIR` names the libraries).

use super::*;
use super::image_subtitle_tests::bind_host_ffmpeg;
use std::io::{Read, Write};
use std::os::raw::c_long;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn tool_present(name: &str) -> bool {
    Command::new(name).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// One live channel: every request gets its own real-time encoder, as a tuner open does. Counts
/// requests, since a live body that the client keeps reopening is a failure of its own.
struct LiveServer {
    port: u16,
    stop: Arc<AtomicBool>,
    requests: Arc<AtomicUsize>,
}

impl LiveServer {
    fn start() -> LiveServer {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).expect("set_nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(AtomicUsize::new(0));
        let (accept_stop, count) = (stop.clone(), requests.clone());
        std::thread::spawn(move || {
            while !accept_stop.load(Ordering::Acquire) {
                match nj_base::testnet::accept(&listener) {
                    Ok((mut s, _)) => {
                        let (stop, count) = (accept_stop.clone(), count.clone());
                        std::thread::spawn(move || serve_live(&mut s, &stop, &count));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
                    Err(_) => break,
                }
            }
        });
        LiveServer { port, stop, requests }
    }
}

impl Drop for LiveServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn serve_live(s: &mut std::net::TcpStream, stop: &AtomicBool, count: &AtomicUsize) {
    let _ = s.set_nonblocking(false);
    let mut head = Vec::new();
    let mut tmp = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => head.extend_from_slice(&tmp[..n]),
        }
    }
    count.fetch_add(1, Ordering::AcqRel);
    // A Range header is ignored, as Jellyfin ignores it on a live stream.
    let header = "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nTransfer-Encoding: chunked\r\n\r\n";
    if s.write_all(header.as_bytes()).is_err() {
        return;
    }
    let mut enc = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-re"])
        .args(["-f", "lavfi", "-i", "testsrc2=size=640x360:rate=25"])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-g", "50", "-pix_fmt", "yuv420p"])
        .args(["-c:a", "aac", "-b:a", "128k", "-f", "mpegts", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("run ffmpeg");
    let mut out = enc.stdout.take().expect("encoder stdout");
    let mut buf = vec![0u8; 64 * 1024];
    while !stop.load(Ordering::Acquire) {
        let n = match out.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let mut chunk = format!("{n:x}\r\n").into_bytes();
        chunk.extend_from_slice(&buf[..n]);
        chunk.extend_from_slice(b"\r\n");
        if s.write_all(&chunk).is_err() {
            break;
        }
    }
    let _ = enc.kill();
    let _ = enc.wait();
}

/// `ff::demux` over two lanes, popped by a stand-in consumer; torn down like `engine::teardown`.
struct LiveRun {
    video: Box<AuQueue>,
    audio: Box<AuQueue>,
    hs: Box<HttpStream>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[derive(Debug, Default)]
struct Seen {
    video_aus: usize,
    audio_aus: usize,
    first_video_pts: Option<i64>,
    last_video_pts: Option<i64>,
    first_audio_pts: Option<i64>,
    last_audio_pts: Option<i64>,
    max_audio_pts: i64,
    zero_audio_pts: usize,
}

impl LiveRun {
    fn start(port: u16) -> LiveRun {
        let (video_cap, audio_cap) = crate::player::engine::aq_caps();
        let mut video = crate::aq::aq_new(video_cap as c_long);
        let mut audio = crate::aq::aq_new(audio_cap as c_long);
        let mut hs = nj_net::stream::http_stream_boxed();
        let (vp, ap, hp) = (
            SendPtr(&mut *video as *mut AuQueue),
            SendPtr(&mut *audio as *mut AuQueue),
            SendPtr(&mut *hs as *mut HttpStream),
        );
        let origin = crate::catalog::Origin::http("127.0.0.1", port as i32);
        // No main thread answers the stream's facts here (`player::load_facts`).
        SHARED.load_handoff.decide_in_advance(crate::player::load_facts::LaneDecision {
            acodec: "aac".into(),
            achannels: 2,
            ..Default::default()
        });
        let thread = std::thread::spawn(move || {
            demux(origin, "/LiveTv/LiveStreamFiles/0123/stream.ts".into(), "aac".into(), 0, None, None, None, vp, ap, hp)
        });
        LiveRun { video, audio, hs, thread: Some(thread) }
    }

    fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    /// Pop both lanes for `wall`, recording what arrived.
    fn consume(&mut self, wall: Duration, seen: &mut Seen) {
        let until = Instant::now() + wall;
        while Instant::now() < until {
            let mut any = false;
            for video in [true, false] {
                let lane: &mut AuQueue = if video { &mut self.video } else { &mut self.audio };
                let node = crate::aq::aq_pop(lane, std::ptr::null_mut());
                if node.is_null() {
                    continue;
                }
                any = true;
                let (_es, _key, pts, _len, _data) = unsafe { crate::aq::au_fields(node) };
                unsafe { libc::free(node as *mut c_void) };
                if video {
                    seen.video_aus += 1;
                    seen.first_video_pts.get_or_insert(pts);
                    seen.last_video_pts = Some(pts);
                } else {
                    seen.audio_aus += 1;
                    seen.first_audio_pts.get_or_insert(pts);
                    seen.last_audio_pts = Some(pts);
                    seen.max_audio_pts = seen.max_audio_pts.max(pts);
                    if pts <= 0 {
                        seen.zero_audio_pts += 1;
                    }
                }
            }
            if !any {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

impl Drop for LiveRun {
    fn drop(&mut self) {
        crate::aq::aq_abort(&mut *self.video);
        crate::aq::aq_abort(&mut *self.audio);
        nj_net::stream::http_shutdown(&mut *self.hs);
        if let Some(t) = self.thread.take() {
            let until = Instant::now() + Duration::from_secs(10);
            while !t.is_finished() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            if t.is_finished() {
                let _ = t.join();
            } else if !std::thread::panicking() {
                panic!("the demuxer did not stop within 10 s of its lanes being aborted");
            }
        }
    }
}

fn prepare(tag: &str) -> Option<(LiveServer, LiveRun)> {
    if !tool_present("ffmpeg") {
        assert!(std::env::var_os("CI").is_none(), "{tag}: ffmpeg is missing under CI");
        eprintln!("SKIP {tag}: the ffmpeg command line tool is not installed");
        return None;
    }
    bind_host_ffmpeg();
    super::ABI_OK.store(true, Ordering::Relaxed);
    SHARED.seek_to_ns.store(-1, Ordering::Relaxed);
    SHARED.desired_audio_idx.store(-1, Ordering::Relaxed);
    SHARED.demux_failed.store(false, Ordering::Relaxed);
    SHARED.demux_io_failed.store(false, Ordering::Relaxed);
    FEED_AUDIO.store(true, Ordering::Relaxed);
    let server = LiveServer::start();
    let run = LiveRun::start(server.port);
    Some((server, run))
}

/// **A live channel starts promptly and plays on.** The first video AU arrives within 6 s (the
/// probe is bounded: [`UNSIZED_PROBE`]); over 12 s of wall time both lanes keep receiving access
/// units whose timestamps advance with the clock, none stamped 0 ([`AdtsClock`]); the coded raster
/// is known; the demuxer is still running at the end (a live body never ends); and the channel was
/// opened once: nothing tried to read a size, seek to the end or reopen a body that cannot be sought.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn a_live_channel_keeps_delivering_access_units() {
    // The demuxer reads process-wide state another real-demux test also drives: the Load hand-off
    // (`player::load_facts`) and the raster it publishes.
    let _serial = nj_base::testlock::serial();
    let Some((server, mut run)) = prepare("live") else { return };
    let mut seen = Seen::default();
    let t0 = Instant::now();
    while seen.video_aus == 0 && t0.elapsed() < Duration::from_secs(12) {
        run.consume(Duration::from_millis(50), &mut seen);
    }
    let startup = t0.elapsed();
    eprintln!("live: first video AU after {} ms of wall time", startup.as_millis());
    run.consume(Duration::from_secs(12).saturating_sub(t0.elapsed()), &mut seen);
    eprintln!("live: {seen:?} requests={} finished={}", server.requests.load(Ordering::Acquire), run.finished());
    assert!(!run.finished(), "the demuxer ended on a live body that never ends");
    // `UNSIZED_PROBE` bounds the probe to ~3 s of stream time (2.8 s measured); FFmpeg's defaults
    // delivered nothing in 12 s. 6 s leaves a loaded host room without hiding that regression.
    assert!(startup < Duration::from_secs(6), "the first picture took {startup:?} on a live channel");
    let video_span = seen.last_video_pts.unwrap_or(0) - seen.first_video_pts.unwrap_or(0);
    let audio_span = seen.last_audio_pts.unwrap_or(0) - seen.first_audio_pts.unwrap_or(0);
    assert!(video_span >= 8_000_000_000, "video advanced only {video_span} ns in 12 s of a live channel");
    assert!(audio_span >= 8_000_000_000, "audio advanced only {audio_span} ns in 12 s of a live channel");
    assert_eq!(seen.zero_audio_pts, 0, "audio AUs stamped 0: the frames a PES did not stamp lost their time");
    assert_eq!(server.requests.load(Ordering::Acquire), 1, "a live channel is opened once");
    let (w, h) = SHARED.video_raster();
    assert!(w > 0 && h > 0, "the probe ended before the video's parameter sets: raster {w}x{h}");
    let first = seen.first_video_pts.unwrap_or(0);
    eprintln!("live: first video AU at stream time {first} ns");
}
