//! Segmented HLS through the audio and video lanes, against real MPEG-TS segments.
//!
//! **What is real here.** The segments (H.264 or HEVC with AAC, AC-3 or E-AC-3, written by the
//! `ffmpeg` command line tool's HLS muxer), a loopback HTTP server, the bundled FFmpeg's host
//! build, `hls_demux_segment` and its lanes, and — for the format change — the whole `hls_demux`
//! worker under the route's synthetic ABR fixture (for a candidate, with the `abrpin` dev trigger
//! choosing the rung). No main thread answers the stream's facts: the answer the engine would give
//! is given in advance (`player::load_facts`).
//!
//! `#[ignore]`d like the other real-FFmpeg tests. Run them with:
//! `cd rust-modules && NJ_FFMPEG_DIR=<dir holding libav*-plx.*> CARGO_INCREMENTAL=0
//! cargo +nightly test --lib ff::hls_lanes_tests -- --ignored`

use super::image_subtitle_tests::bind_host_ffmpeg;
use super::late_audio_tests::{tool_present, Scratch};
use super::*;
use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;

/// Serves the files of one directory, the query ignored: `<dir>/<parent>/<name>` when the request
/// path's last two components name such a file (one rung of the ABR fixture), else `<dir>/<name>`
/// by the last component; anything else is a 404. Every request path is logged.
struct DirServer {
    port: u16,
    stop: std::sync::Arc<AtomicBool>,
    requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl DirServer {
    fn start(dir: &Path) -> DirServer {
        let dir = dir.to_path_buf();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).expect("set_nonblocking");
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let accept_stop = stop.clone();
        let log = requests.clone();
        std::thread::spawn(move || {
            while !accept_stop.load(Ordering::Acquire) {
                match nj_base::testnet::accept(&listener) {
                    Ok((mut s, _)) => {
                        let dir = dir.clone();
                        let log = log.clone();
                        std::thread::spawn(move || serve_file(&mut s, &dir, &log));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(1))
                    }
                    Err(_) => break,
                }
            }
        });
        DirServer { port, stop, requests }
    }

    /// The paths requested so far, query removed, in arrival order.
    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for DirServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn serve_file(s: &mut std::net::TcpStream, dir: &Path, log: &std::sync::Mutex<Vec<String>>) {
    let _ = s.set_nonblocking(false);
    let mut head = Vec::new();
    let mut tmp = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => head.extend_from_slice(&tmp[..n]),
        }
    }
    let text = String::from_utf8_lossy(&head);
    let path = text.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("");
    log.lock().unwrap().push(path.to_owned());
    let mut components = path.rsplit('/');
    let name = components.next().unwrap_or("");
    let parent = components.next().unwrap_or("");
    let nested = dir.join(parent).join(name);
    let file = if !parent.is_empty() && nested.is_file() { nested } else { dir.join(name) };
    let body = std::fs::read(file).ok().filter(|_| !name.is_empty());
    let reply = match &body {
        Some(body) => format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()),
        None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
    };
    if s.write_all(reply.as_bytes()).is_ok() {
        if let Some(body) = body {
            let _ = s.write_all(&body);
        }
    }
    let _ = s.flush();
}

/// The ffmpeg CLI and ffprobe are installed; `false` (a skip) on a developer machine without them.
fn tools(tag: &str) -> bool {
    if tool_present("ffmpeg") && tool_present("ffprobe") {
        return true;
    }
    assert!(std::env::var_os("CI").is_none(), "{tag}: ffmpeg / ffprobe are missing under CI");
    eprintln!("SKIP {tag}: the ffmpeg / ffprobe command line tools are not installed");
    false
}

/// One rung of `seconds` of 25 fps video (`size`) and 48 kHz audio, cut into 2 s MPEG-TS segments
/// named `<prefix>N.ts` in `dir`. `video` / `audio` are the encoder arguments.
fn rung(dir: &Path, prefix: &str, size: &str, seconds: u32, video: &[&str], audio: &[&str]) {
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args(["-f", "lavfi", "-i", &format!("testsrc=s={size}:r=25:d={seconds}")])
        .args(["-f", "lavfi", "-i", &format!("sine=frequency=440:sample_rate=48000:duration={seconds}")])
        .args(["-map", "0:v", "-map", "1:a"])
        .args(video)
        .args(["-g", "25", "-keyint_min", "25", "-sc_threshold", "0", "-pix_fmt", "yuv420p"])
        .args(audio)
        .args(["-f", "hls", "-hls_time", "2", "-hls_list_size", "0", "-hls_segment_type", "mpegts"])
        .args(["-hls_segment_filename", dir.join(format!("{prefix}%d.ts")).to_str().unwrap()])
        .arg(dir.join(format!("{prefix}.m3u8")))
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg could not write the {prefix} rung");
}

const H264: &[&str] = &["-c:v", "libx264", "-preset", "ultrafast"];
const HEVC: &[&str] = &["-c:v", "libx265", "-preset", "ultrafast", "-x265-params", "keyint=25:min-keyint=25:no-open-gop=1:scenecut=0:repeat-headers=1:log-level=error"];
/// HEVC whose VPS and SPS carry no timing information, so the bitstream states no frame rate.
const HEVC_NO_TIMING: &[&str] = &["-c:v", "libx265", "-preset", "ultrafast", "-x265-params", "keyint=25:min-keyint=25:no-open-gop=1:scenecut=0:repeat-headers=1:log-level=error:vui-timing-info=0"];

fn audio_args(codec: &str) -> Vec<&str> {
    match codec {
        "aac" => vec!["-c:a", "aac", "-ac", "2", "-b:a", "128k"],
        "ac3" => vec!["-c:a", "ac3", "-ac", "6", "-b:a", "384k"],
        "eac3" => vec!["-c:a", "eac3", "-ac", "6", "-b:a", "384k"],
        other => panic!("no encoder arguments for {other}"),
    }
}

/// How many packets of `kind` (`a` or `v`) ffprobe reads from `file`.
fn packets(file: &Path, kind: &str) -> usize {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", kind, "-count_packets"])
        .args(["-show_entries", "stream=nb_read_packets", "-of", "csv=p=0"])
        .arg(file)
        .output()
        .expect("run ffprobe");
    // ffprobe 7 lists the stream once per program it belongs to as well: take the first line.
    let text = String::from_utf8_lossy(&out.stdout);
    match text.lines().find(|line| !line.trim().is_empty()).unwrap_or("").trim() {
        // ffprobe writes no count for a stream it read no packet of.
        "N/A" => 0,
        count => count.parse().expect("a packet count"),
    }
}

/// The process-wide demuxer state a run reads, set as the engine sets it at a start.
fn arm_demuxer() {
    bind_host_ffmpeg();
    super::ABI_OK.store(true, Ordering::Relaxed);
    FEED_AUDIO.store(true, Ordering::Relaxed);
    SHARED.demux_failed.store(false, Ordering::Relaxed);
    SHARED.demux_io_failed.store(false, Ordering::Relaxed);
    SHARED.load_handoff.reset();
}

/// The answer the engine gives a stream of `acodec` with `channels`.
fn decide(acodec: &str, channels: i64) {
    SHARED.load_handoff.decide_in_advance(crate::player::load_facts::LaneDecision {
        acodec: acodec.into(),
        achannels: channels,
        ..Default::default()
    });
}

/// Demuxes segments in order through one set of lanes, as `hls_demux` does.
struct Segments {
    server: DirServer,
    auth: crate::hls::InheritedAuth,
    timeline: crate::hls::SegmentTimeline,
    lanes: Option<HlsLanes>,
    aq: Box<AuQueue>,
    hs: Box<HttpStream>,
    sequence: u64,
    /// The variant's frame rate; the tests set its playlist `FRAME-RATE`.
    fps: VariantFps,
}

impl Segments {
    fn over(dir: &Path) -> Segments {
        let server = DirServer::start(dir);
        let master = crate::hls::Resource {
            origin: crate::catalog::Origin::http("127.0.0.1", i32::from(server.port)),
            path: "/hls/master.m3u8?X-Plex-Token=fixture".into(),
        };
        let auth = crate::hls::InheritedAuth::capture(&master).expect("fixture credential");
        Segments {
            server,
            auth,
            timeline: crate::hls::SegmentTimeline::default(),
            lanes: None,
            aq: crate::aq::aq_new(1 << 20),
            hs: nj_net::stream::http_stream_boxed(),
            sequence: 0,
            fps: VariantFps::default(),
        }
    }

    fn demux(&mut self, name: &str, audio_hint: &str) -> HlsSegmentOutput {
        let segment = crate::hls::Segment {
            sequence: self.sequence,
            duration: std::time::Duration::from_secs(2),
            resource: crate::hls::Resource {
                origin: crate::catalog::Origin::http("127.0.0.1", i32::from(self.server.port)),
                path: format!("/hls/{name}"),
            },
            map: None,
        };
        self.sequence += 1;
        let mut clock = self.timeline.begin(segment.duration).expect("timeline");
        let mut net = HlsNet { hs: &mut *self.hs, curl: None };
        let output = unsafe {
            hls_demux_segment(
                &segment,
                &self.auth,
                &mut clock,
                &mut *self.aq,
                &mut net,
                audio_hint,
                &mut self.lanes,
                &mut self.fps,
                SegmentAcquisition::for_cursor(None),
                Vec::new(),
                None,
            )
        };
        let output = match output {
            Ok(output) => output,
            Err(error) => panic!("{name}: the segment failed: {error:?}"),
        };
        self.timeline.commit(clock);
        output
    }
}

impl Drop for Segments {
    fn drop(&mut self) {
        nj_net::stream::http_close(&mut *self.hs);
        crate::aq::aq_destroy(&mut *self.aq);
    }
}

/// The NAL units of an Annex-B access unit.
fn nals(au: &[u8]) -> Vec<&[u8]> {
    nal_units(au, NalFraming::AnnexB).collect()
}

/// **Each audio codec the server sends over HLS TS reaches the audio lane** — the AAC-only check is
/// gone. Three 2 s segments per codec: every packet becomes one access unit, the declaration comes
/// from the stream (`LoadFacts`), every segment begins with a keyframe, and the audio timeline is
/// continuous across the segment boundaries.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn aac_ac3_and_eac3_segments_feed_through_one_audio_lane() {
    if !tools("hls-lanes") {
        return;
    }
    let _serial = nj_base::testlock::serial();
    for (codec, channels, frame_ms) in [("aac", 2, 1024.0 / 48.0), ("ac3", 6, 32.0), ("eac3", 6, 32.0)] {
        arm_demuxer();
        let scratch = Scratch::new(&format!("hls-lanes-{codec}"));
        rung(&scratch.0, "seg", "320x240", 6, H264, &audio_args(codec));
        decide(codec, channels);
        let mut segments = Segments::over(&scratch.0);
        let mut audio_pts: Vec<Vec<i64>> = Vec::new();
        for n in 0..3 {
            let name = format!("seg{n}.ts");
            let output = segments.demux(&name, codec);
            assert!(!output.format_changed, "{codec} {name}: one rung keeps its format");
            let video: Vec<&HlsAu> = output.aus.iter().filter(|au| au.es == 1).collect();
            let audio: Vec<&HlsAu> = output.aus.iter().filter(|au| au.es == 2).collect();
            let file = scratch.0.join(&name);
            assert_eq!(video.len(), packets(&file, "v"), "{codec} {name}: one video AU per packet");
            assert_eq!(audio.len(), packets(&file, "a"), "{codec} {name}: one audio AU per packet");
            assert_eq!(video[0].key, crate::aq::AU_KEY, "{codec} {name}: the segment begins with a keyframe");
            audio_pts.push(audio.iter().map(|au| au.pts_ns).collect());
        }
        let loaded = &segments.lanes.as_ref().expect("the first segment opened the lanes").loaded;
        // The bundled FFmpeg has no AAC decoder, so an MPEG-TS AAC track's layout comes from its
        // ADTS header (`stream_facts::adts_layout`); AC-3's parser reads both.
        assert_eq!((loaded.acodec.as_str(), loaded.channels, loaded.rate), (codec, channels, 48_000));
        assert_eq!(loaded.vcodec, "h264");
        assert!(!loaded.atmos, "an ffmpeg-made {codec} track carries no Atmos");
        // `SegmentClock` anchors each segment's first audio frame at the segment's boundary and
        // keeps its spacing inside the segment (normalised to whole milliseconds). Across a
        // boundary the encoder's frames need not line up with the cut — a segment's audio may run a
        // few milliseconds past it (AAC's priming) — so the step there lies between minus one frame and
        // two frames.
        let frame_ns = (frame_ms * 1e6) as i64;
        for (n, pts) in audio_pts.iter().enumerate() {
            assert_eq!(pts[0], n as i64 * 2_000_000_000, "{codec}: segment {n}'s audio starts at its boundary");
            for pair in pts.windows(2) {
                let step = pair[1] - pair[0];
                assert!((frame_ns - 1_000_000..=frame_ns + 1_000_000).contains(&step), "{codec}: audio step {step} ns at {} ns", pair[0]);
            }
        }
        for pair in audio_pts.windows(2) {
            let step = pair[1][0] - pair[0].last().expect("audio in every segment");
            assert!((-frame_ns - 1_000_000..=2 * frame_ns + 1_000_000).contains(&step), "{codec}: boundary step {step} ns at {} ns", pair[1][0]);
        }
        assert!(!SHARED.demux_failed.load(Ordering::Relaxed), "{codec}: nothing was refused");
    }
}

/// **A rung switch that changes the HEVC parameter sets feeds the new ones.** Rung A is 320x240,
/// rung B 640x360: the same `LoadFacts` (no fresh Load), different SPS. The first access unit after
/// the switch begins with the parameter sets of B's own segment, not the ones the lane opened with.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn an_hevc_rung_switch_carries_the_new_parameter_sets() {
    if !tools("hls-hevc-switch") {
        return;
    }
    let _serial = nj_base::testlock::serial();
    arm_demuxer();
    let scratch = Scratch::new("hls-hevc-switch");
    rung(&scratch.0, "a", "320x240", 4, HEVC, &audio_args("aac"));
    rung(&scratch.0, "b", "640x360", 4, HEVC, &audio_args("aac"));
    decide("aac", 2);
    let mut segments = Segments::over(&scratch.0);
    let a = segments.demux("a0.ts", "aac");
    let b = segments.demux("b1.ts", "aac");
    assert!(!b.format_changed, "a raster change is no new Load");
    assert_eq!((b.video_width, b.video_height), (640, 360));
    let first_sps = |output: &HlsSegmentOutput| -> Vec<u8> {
        let au = output.aus.iter().find(|au| au.es == 1).expect("a video AU");
        nals(&au.data).into_iter().find(|nal| (nal[0] >> 1) & 0x3f == 33).expect("an SPS").to_vec()
    };
    let b_au = b.aus.iter().find(|au| au.es == 1).expect("a video AU");
    let b_sps: Vec<&[u8]> = nals(&b_au.data).into_iter().filter(|nal| (nal[0] >> 1) & 0x3f == 33).collect();
    assert_eq!((nals(&b_au.data)[0][0] >> 1) & 0x3f, 32, "the AU begins with a VPS");
    assert_ne!(first_sps(&a), first_sps(&b), "the rungs' SPS differ");
    assert_eq!(
        first_sps(&b),
        b_sps.last().expect("B's in-band SPS").to_vec(),
        "the parameter sets prepended to B's first keyframe are B's own"
    );
}

/// Demuxes `count` segments `<prefix>N.ts` of `dir` as one variant whose master playlist declares
/// `playlist_fps` (0: no FRAME-RATE), asserts that none of them changes the Load's format, and
/// returns the frame rate the Load was declared with.
fn variant_fps(dir: &Path, prefix: &str, count: usize, playlist_fps: f64) -> f64 {
    arm_demuxer();
    decide("aac", 2);
    let mut segments = Segments::over(dir);
    segments.fps.playlist = playlist_fps;
    for n in 0..count {
        let output = segments.demux(&format!("{prefix}{n}.ts"), "aac");
        assert!(!output.format_changed, "{prefix}{n}.ts: one variant keeps its frame rate");
    }
    segments.lanes.as_ref().expect("the lanes").loaded.fps
}

/// 101 frames at 25 fps: two 2 s segments and a tail segment holding frame 100 alone — the shape
/// of a film's last segment, from which the probe measures a rate that is not the stream's.
const TAIL: &[&str] = &["-t", "4.04"];

/// **With FRAME-RATE: the playlist fills in only where the bitstream states no rate.** RFC 8216
/// makes FRAME-RATE optional and a maximum, so it is the gap filler after the SPS's VUI timing
/// (`codecpar.framerate`) and before a probe's measurement. The HEVC rung carries no VUI timing and
/// its playlist declares 30.000 — set apart from the measured 25 so the source is visible — and the
/// Load declares 30 on every segment, the one-frame tail included. The H.264 rung's SPS says 25, and
/// a playlist declaring 50.000 does not override it.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn the_playlists_frame_rate_fills_in_where_the_bitstream_states_none() {
    if !tools("hls-fps-playlist") {
        return;
    }
    let _serial = nj_base::testlock::serial();
    let scratch = Scratch::new("hls-fps-playlist");
    rung(&scratch.0, "hevc", "320x240", 5, &[HEVC_NO_TIMING, TAIL].concat(), &audio_args("aac"));
    rung(&scratch.0, "avc", "320x240", 6, H264, &audio_args("aac"));
    assert_eq!(packets(&scratch.0.join("hevc2.ts"), "v"), 1, "the tail segment holds one frame");
    assert_eq!(variant_fps(&scratch.0, "hevc", 3, 30.0), 30.0, "no VUI timing: the playlist's rate");
    assert_eq!(variant_fps(&scratch.0, "avc", 3, 50.0), 25.0, "the SPS's rate comes first");
}

/// **Without FRAME-RATE: the bitstream's rate, else the first segment's measurement.** The H.264
/// rung's SPS carries VUI timing (25); the HEVC rung's carries none, so its first segment's probe
/// measures 25.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn without_a_playlist_frame_rate_the_bitstream_or_the_first_segment_says() {
    if !tools("hls-fps-none") {
        return;
    }
    let _serial = nj_base::testlock::serial();
    let scratch = Scratch::new("hls-fps-none");
    rung(&scratch.0, "avc", "320x240", 6, H264, &audio_args("aac"));
    rung(&scratch.0, "hevc", "320x240", 6, HEVC_NO_TIMING, &audio_args("aac"));
    assert_eq!(variant_fps(&scratch.0, "avc", 3, 0.0), 25.0, "the SPS's rate");
    assert_eq!(variant_fps(&scratch.0, "hevc", 3, 0.0), 25.0, "the first segment's measurement");
}

/// **Without FRAME-RATE, a one-frame tail segment is no format change.** The probe measures twice
/// the rate from a single frame (with no `r_frame_rate`). The frame rate belongs to the variant,
/// taken at its first segment, so the tail keeps the rate the Load declared — whether that came
/// from the SPS (H.264) or from the first segment's measurement (HEVC without VUI timing).
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn a_one_frame_tail_segment_keeps_the_variants_frame_rate() {
    if !tools("hls-fps-tail") {
        return;
    }
    let _serial = nj_base::testlock::serial();
    let scratch = Scratch::new("hls-fps-tail");
    rung(&scratch.0, "avc", "320x240", 5, &[H264, TAIL].concat(), &audio_args("aac"));
    rung(&scratch.0, "hevc", "320x240", 5, &[HEVC_NO_TIMING, TAIL].concat(), &audio_args("aac"));
    for prefix in ["avc", "hevc"] {
        assert_eq!(packets(&scratch.0.join(format!("{prefix}2.ts")), "v"), 1, "{prefix}: the tail holds one frame");
        assert_eq!(variant_fps(&scratch.0, prefix, 3, 0.0), 25.0, "{prefix}: the variant's rate");
    }
}

/// Puts the route and player state back however the test leaves.
struct RouteCleanup;

impl Drop for RouteCleanup {
    fn drop(&mut self) {
        SHARED.reset_session();
        crate::route::reset_player_control_for_test(crate::route::idle_session_for_test());
        crate::route::restore_quality(crate::route::Quality::Original);
    }
}

/// **A stream whose audio changes format asks for a fresh Load.** The synthetic ABR route's
/// playlist lists an AAC segment, then an E-AC-3 one (the server encodes one rung's audio and copies
/// the next's): the worker feeds the first, feeds nothing of the second, publishes
/// `StreamFormatChanged` with its own ticket and ends.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn an_aac_to_eac3_switch_publishes_stream_format_changed() {
    if !tools("hls-format-change") {
        return;
    }
    let _serial = nj_base::testlock::serial();
    let _cleanup = RouteCleanup;
    arm_demuxer();
    let scratch = Scratch::new("hls-format-change");
    rung(&scratch.0, "a", "320x240", 4, H264, &audio_args("aac"));
    rung(&scratch.0, "b", "320x240", 4, H264, &audio_args("eac3"));
    std::fs::write(
        scratch.0.join("master.m3u8"),
        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=720000,RESOLUTION=320x240\nmedia.m3u8\n",
    )
    .unwrap();
    std::fs::write(
        scratch.0.join("media.m3u8"),
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
         #EXTINF:2.000000,\na0.ts\n#EXTINF:2.000000,\nb1.ts\n#EXT-X-ENDLIST\n",
    )
    .unwrap();
    let server = DirServer::start(&scratch.0);

    let mut ps = crate::route::PlaybackSession::IDLE;
    crate::route::reset_player_control_for_test(&ps);
    SHARED.reset_session();
    crate::route::restore_quality(crate::route::Quality::Auto);
    let base = format!("http://127.0.0.1:{}/__abr", server.port);
    let url = crate::route::arm_auto_fixture(&mut ps, &format!("{base}/clip.mp4"), 900_000, &base, Some(crate::abr::Rung::P480), (320, 240))
        .expect("the fixture starts in HLS");
    let (control, ticket) = crate::route::hls_abr_control(&ps).expect("the HLS fixture has adaptive control");
    let stream = crate::catalog::StreamUrl::parse(&url);
    decide("aac", 2);

    let (video_cap, audio_cap) = crate::player::engine::aq_caps();
    let mut video = crate::aq::aq_new(video_cap as c_long);
    let mut audio = crate::aq::aq_new(audio_cap as c_long);
    let mut hs = nj_net::stream::http_stream_boxed();
    let result = hls_demux(
        &stream.origin,
        &stream.path,
        "aac",
        Some((control, ticket.clone())),
        &mut *video,
        &mut *audio,
        &mut *hs,
    );
    let queued_audio = crate::aq::aq_bytes(&mut *audio);
    nj_net::stream::http_close(&mut *hs);
    crate::aq::aq_destroy(&mut *video);
    crate::aq::aq_destroy(&mut *audio);

    assert!(matches!(result, Ok(())), "the worker ends on its own: {result:?}");
    assert!(queued_audio > 0, "the AAC segment was fed");
    let action = crate::route::claim_route_action().expect("the worker published a route action");
    match action.intent {
        crate::route::RouteIntent::Automatic(crate::route::AutomaticRouteIntent::StreamFormatChanged {
            ticket: published,
            position_ns,
        }) => {
            assert_eq!(published, ticket, "published with the worker's own ticket");
            assert_eq!(position_ns, 0, "at the playhead");
        }
        other => panic!("expected StreamFormatChanged, got {other:?}"),
    }
}

/// A one-variant master whose `CODECS` are `codecs`, and a media playlist of `count` 2 s segments
/// `<prefix>N.ts`, in `dir`.
#[cfg(feature = "devtriggers")]
fn rung_playlists(dir: &Path, codecs: &str, prefix: &str, count: usize) {
    std::fs::write(
        dir.join("master.m3u8"),
        format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=720000,RESOLUTION=320x240,CODECS=\"{codecs}\"\nmedia.m3u8\n"),
    )
    .unwrap();
    let mut media = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n".to_owned();
    for n in 0..count {
        media.push_str(&format!("#EXTINF:2.000000,\n{prefix}{n}.ts\n"));
    }
    media.push_str("#EXT-X-ENDLIST\n");
    std::fs::write(dir.join("media.m3u8"), media).unwrap();
}

/// Arms the `abrpin` dev trigger for the worker this test builds, and removes it however the
/// test leaves.
#[cfg(feature = "devtriggers")]
struct AbrPin;

#[cfg(feature = "devtriggers")]
impl AbrPin {
    fn to(rung: crate::abr::Rung) -> AbrPin {
        std::fs::write(nj_base::devtrig::path("abrpin"), rung.kbps().to_string()).expect("arm abrpin");
        AbrPin
    }
}

#[cfg(feature = "devtriggers")]
impl Drop for AbrPin {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(nj_base::devtrig::path("abrpin"));
    }
}

/// **A candidate whose master names another codec family requests no segment.** On Jellyfin a
/// segment request, not the playlists, is what starts the encoder, so a candidate the controller
/// will discard must be discarded at its master. The playing rung (720) is H.264 + AAC; the
/// `abrpin` dev trigger makes the worker's controller propose the 320 rung, a downshift that is no
/// emergency, whose master declares `CODECS="avc1…,ec-3"`. The loopback server's request log shows
/// the candidate's master requested once and nothing else of the candidate: no variant playlist and
/// no segment. The playing rung is fed to its end.
#[test]
#[cfg(feature = "devtriggers")]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn a_candidate_whose_master_names_another_codec_family_requests_no_segment() {
    if !tools("hls-master-family") {
        return;
    }
    let _serial = nj_base::testlock::serial();
    let _cleanup = RouteCleanup;
    arm_demuxer();
    let scratch = Scratch::new("hls-master-family");
    let (playing, candidate) = (crate::abr::Rung::P480, crate::abr::Rung::P240);
    let playing_dir = scratch.0.join(playing.kbps().to_string());
    let candidate_dir = scratch.0.join(candidate.kbps().to_string());
    std::fs::create_dir_all(&playing_dir).unwrap();
    std::fs::create_dir_all(&candidate_dir).unwrap();
    rung(&playing_dir, "a", "320x240", 12, H264, &audio_args("aac"));
    rung(&candidate_dir, "b", "320x240", 12, H264, &audio_args("eac3"));
    rung_playlists(&playing_dir, "avc1.42c00d,mp4a.40.2", "a", 6);
    rung_playlists(&candidate_dir, "avc1.42c00d,ec-3", "b", 6);
    let server = DirServer::start(&scratch.0);
    let _pin = AbrPin::to(candidate);

    let mut ps = crate::route::PlaybackSession::IDLE;
    crate::route::reset_player_control_for_test(&ps);
    SHARED.reset_session();
    crate::route::restore_quality(crate::route::Quality::Auto);
    let base = format!("http://127.0.0.1:{}/__abr", server.port);
    let url = crate::route::arm_auto_fixture(&mut ps, &format!("{base}/clip.mp4"), 900_000, &base, Some(crate::abr::Rung::P480), (320, 240))
        .expect("the fixture starts in HLS");
    assert!(url.contains(&format!("/{}/master.m3u8", playing.kbps())), "the fixture starts at the playing rung: {url}");
    let (control, ticket) = crate::route::hls_abr_control(&ps).expect("the HLS fixture has adaptive control");
    let stream = crate::catalog::StreamUrl::parse(&url);
    decide("aac", 2);

    let (video_cap, audio_cap) = crate::player::engine::aq_caps();
    let mut video = crate::aq::aq_new(video_cap as c_long);
    let mut audio = crate::aq::aq_new(audio_cap as c_long);
    let mut hs = nj_net::stream::http_stream_boxed();
    let result = hls_demux(
        &stream.origin,
        &stream.path,
        "aac",
        Some((control, ticket)),
        &mut *video,
        &mut *audio,
        &mut *hs,
    );
    nj_net::stream::http_close(&mut *hs);
    crate::aq::aq_destroy(&mut *video);
    crate::aq::aq_destroy(&mut *audio);

    let requests = server.requests();
    let prefix = format!("/__abr/{}/", candidate.kbps());
    let of_candidate: Vec<&String> = requests.iter().filter(|path| path.starts_with(&prefix)).collect();
    eprintln!("candidate requests: {of_candidate:?}");
    assert!(matches!(result, Ok(())), "the worker plays the rung to its end: {result:?}");
    assert!(
        requests.iter().any(|path| path == &format!("/__abr/{}/a5.ts", playing.kbps())),
        "the playing rung was fed to its last segment: {requests:?}",
    );
    // Once: the pin obeys the codec family, so the rung learnt at its master is not proposed again.
    assert_eq!(
        of_candidate.iter().filter(|path| path.ends_with("/master.m3u8")).count(),
        1,
        "the controller proposed the candidate once and its master was read: {requests:?}",
    );
    assert!(
        !of_candidate.iter().any(|path| path.ends_with(".ts")),
        "no segment of a candidate discarded at its master: {of_candidate:?}",
    );
    assert!(
        !of_candidate.iter().any(|path| path.ends_with("/media.m3u8")),
        "nor its variant playlist: {of_candidate:?}",
    );
}

/// **A segment with no audio packet is no format change.** A film's audio may end before its video,
/// so the last segment holds video alone: the track is still listed, but what only its frames or
/// packets state (the MPEG-TS probe's channels and rate, E-AC-3's Atmos) cannot be read. The
/// bundled FFmpeg cannot write an Atmos track, so the E-AC-3 run plants the Load's `atmos` and
/// `dts_hd` as an Atmos stream would have left them.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn a_segment_without_audio_packets_keeps_the_loads_audio_facts() {
    if !tools("hls-silent-tail") {
        return;
    }
    let _serial = nj_base::testlock::serial();
    for (codec, channels) in [("aac", 2), ("ac3", 6), ("eac3", 6)] {
        arm_demuxer();
        let scratch = Scratch::new(&format!("hls-silent-tail-{codec}"));
        // 6 s of video, the audio ending inside the second segment.
        let audio = [audio_args(codec), vec!["-af", "atrim=duration=3.5"]].concat();
        rung(&scratch.0, "seg", "320x240", 6, H264, &audio);
        assert_eq!(packets(&scratch.0.join("seg2.ts"), "a"), 0, "{codec}: the last segment holds video alone");
        decide(codec, channels);
        let mut segments = Segments::over(&scratch.0);
        for n in 0..2 {
            assert!(!segments.demux(&format!("seg{n}.ts"), codec).format_changed, "{codec}: segment {n}");
        }
        let lanes = segments.lanes.as_mut().expect("the lanes");
        if codec == "eac3" {
            lanes.loaded.atmos = true;
            lanes.loaded.dts_hd = true;
        }
        let tail = segments.demux("seg2.ts", codec);
        assert!(!tail.format_changed, "{codec}: a segment without audio packets is the loaded stream");
        assert!(tail.aus.iter().any(|au| au.es == 1), "{codec}: its video is fed");
    }
}

/// **fMP4 HLS segments (`#EXT-X-MAP`) demux cleanly with their init map fed as a prefix** and
/// transfer metrics count only the media segment body (not the cached init bytes).
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn fmp4_segments_with_init_map_feed_through_lanes() {
    if !tools("hls-fmp4") {
        return;
    }
    let _serial = nj_base::testlock::serial();
    for (codec, channels) in [("aac", 2), ("ac3", 6), ("eac3", 6)] {
        arm_demuxer();
        let scratch = Scratch::new(&format!("hls-fmp4-{codec}"));
        let playlist = scratch.0.join("media.m3u8");
        let init_name = "init.mp4";
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=4",
            "-f", "lavfi", "-i",
        ]);
        cmd.arg(if channels == 6 {
            "sine=frequency=440:sample_rate=48000:duration=4,pan=5.1|FL=c0|FR=c0|FC=c0|LFE=c0|BL=c0|BR=c0"
        } else {
            "sine=frequency=440:sample_rate=48000:duration=4,pan=stereo|c0=c0|c1=c0"
        });
        cmd.args(["-c:v", "libx264", "-g", "48", "-keyint_min", "48", "-sc_threshold", "0", "-pix_fmt", "yuv420p"]);
        cmd.args(audio_args(codec));
        cmd.args([
            "-hls_time", "2",
            "-hls_playlist_type", "vod",
            "-hls_segment_type", "fmp4",
            "-hls_fmp4_init_filename", init_name,
            "-hls_segment_filename",
        ]);
        cmd.arg(scratch.0.join("seg%d.m4s"));
        cmd.arg(&playlist);
        let status = cmd.status().expect("ffmpeg fmp4");
        assert!(status.success(), "ffmpeg fmp4 {codec} failed");

        let init_bytes = std::fs::read(scratch.0.join(init_name)).expect("init.mp4");
        assert!(!init_bytes.is_empty(), "{codec}: init.mp4 must be non-empty");
        let text = std::fs::read_to_string(&playlist).expect("media.m3u8");
        let base = crate::hls::Resource {
            origin: crate::catalog::Origin::http("127.0.0.1", 80),
            path: "/hls/media.m3u8".into(),
        };
        let parsed = crate::hls::parse_media(&base, &text).expect("parse fMP4 media playlist");
        assert!(parsed.segments.len() >= 2, "{codec}: expected >=2 fMP4 segments");
        assert!(parsed.segments.iter().all(|s| s.map.is_some()), "{codec}: every segment carries init map");

        decide(codec, channels);
        let mut segments = Segments::over(&scratch.0);
        for (i, seg) in parsed.segments.iter().take(2).enumerate() {
            let name = seg.resource.path.rsplit('/').next().unwrap();
            let seg_len = std::fs::metadata(scratch.0.join(name)).expect("seg meta").len();
            let segment = crate::hls::Segment {
                sequence: i as u64,
                duration: seg.duration,
                resource: crate::hls::Resource {
                    origin: crate::catalog::Origin::http("127.0.0.1", i32::from(segments.server.port)),
                    path: format!("/hls/{name}"),
                },
                map: seg.map.clone(),
            };
            let mut clock = segments.timeline.begin(segment.duration).expect("timeline");
            let mut net = HlsNet { hs: &mut *segments.hs, curl: None };
            let output = unsafe {
                hls_demux_segment(
                    &segment,
                    &segments.auth,
                    &mut clock,
                    &mut *segments.aq,
                    &mut net,
                    codec,
                    &mut segments.lanes,
                    &mut segments.fps,
                    SegmentAcquisition::for_cursor(None),
                    init_bytes.clone(),
                    None,
                )
            }
            .unwrap_or_else(|e| panic!("{codec} {name} failed: {e:?}"));
            segments.timeline.commit(clock);
            assert!(!output.format_changed, "{codec} {name}");
            assert_eq!(output.transfer.bytes, seg_len, "{codec} {name}: transfer.bytes counts body only, not init map");
            assert!(output.aus.iter().any(|au| au.es == 1), "{codec} {name}: video AUs");
            assert!(output.aus.iter().any(|au| au.es == 2), "{codec} {name}: audio AUs");
        }
    }
}
