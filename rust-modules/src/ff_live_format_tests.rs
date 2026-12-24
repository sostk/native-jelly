//! A LIVE channel whose audio changes format mid-stream, demuxed through the real `ff::demux`:
//! an ad break muxed with AC-3 into an AAC channel, or the reverse. Broadcasters do it two ways,
//! and FFmpeg 9.0.2 answers them differently (measured on n9.0.2):
//!
//! - **a new PID** in an updated PMT: a new `AVStream` appears with its codec already set, the
//!   programme's stream list moves to it, and the old stream simply stops delivering;
//! - **the same PID** with another `stream_type`: the selected stream's `codecpar` changes in place.
//!
//! Neither is signalled (no event flag, no `NEW_EXTRADATA`), so the demuxer must notice the change
//! itself. What the Load declared must never be fed anything else: the old format is played out
//! (every access unit before the switch is fed, then the lanes end as at a true end of stream),
//! and once the pipeline has played it out the demuxer asks for a fresh Load
//! (`AutomaticRouteIntent::StreamFormatChanged`), which is declared from the reopened stream.
//!
//! A FILE, delivered with its length, is not checked mid-stream: a recording whose AC-3 switches
//! between 2.0 and 5.1 is fed on to its end.
//!
//! **Real here:** the fixtures (two segments the `ffmpeg` CLI encodes, concatenated byte for byte
//! as a broadcaster splices them, with `-tables_version` moving the PMT version), the unsized
//! chunked HTTP delivery of a live channel (the body is never finished: the server holds the
//! connection open after the last byte, as a tuner does), the bundled FFmpeg, `ff::demux`, the
//! production `AuQueue` caps and the route's intent queue. **Not real:** the consumer, which pops
//! both lanes as fast as they fill and stands in for the pipeline's end of stream
//! (`Shared::pipeline_eos`) once both lanes have ended.
//!
//! Like `ff_live_tests`, it needs the host FFmpeg libraries and the `ffmpeg` / `ffprobe` CLIs, so
//! it is `#[ignore]`d in the plain suite (`make check-ffmpeg` runs it; `NJ_FFMPEG_DIR` names the
//! libraries).

use super::*;
use super::image_subtitle_tests::bind_host_ffmpeg;
use super::late_audio_tests::{tool_present, FileServer, Scratch};
use std::io::{Read, Write};
use std::os::raw::c_long;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Seconds of the first format, then of the second. The first is longer than the open's probe
/// ([`UNSIZED_PROBE`]: 3 s of stream time), so the Load is declared from the first format alone.
const FIRST_SECS: u32 = 6;
const SECOND_SECS: u32 = 4;
/// The video PID both segments share, and the first segment's audio PID.
const VIDEO_PID: u32 = 0x100;
const AUDIO_PID: u32 = 0x101;
/// The audio PID of a segment that moves to a new one.
const NEW_AUDIO_PID: u32 = 0x102;

/// One audio format of a channel: the codec and its channel count.
#[derive(Clone, Copy, Debug)]
struct Audio(&'static str, u32);

impl Audio {
    /// How [`format_of`] names this format's access units.
    fn label(self) -> String {
        match self {
            Audio("aac", ch) => format!("aac{ch}"),
            Audio(codec, _) => codec.to_owned(),
        }
    }
}

/// One MPEG-TS segment: H.264 and one audio track in `audio` on `audio_pid`, its PMT at
/// `tables_version`, its timestamps starting `offset` seconds after the first segment's.
fn segment(dir: &Path, name: &str, audio: Audio, audio_pid: u32, tables_version: u32, offset: u32, secs: u32) -> PathBuf {
    let out = dir.join(name);
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args(["-f", "lavfi", "-t", &secs.to_string(), "-i", "testsrc2=size=320x240:rate=25"])
        .args(["-f", "lavfi", "-t", &secs.to_string(), "-i", "sine=frequency=440:sample_rate=48000"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-g", "25", "-pix_fmt", "yuv420p"])
        .args(["-c:a", audio.0, "-b:a", "192k", "-ac", &audio.1.to_string()])
        .args(["-streamid", &format!("0:{VIDEO_PID}"), "-streamid", &format!("1:{audio_pid}")])
        .args(["-mpegts_service_id", "1", "-tables_version", &tables_version.to_string()])
        .args(["-output_ts_offset", &offset.to_string(), "-f", "mpegts"])
        .arg(&out)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg could not write {name}");
    out
}

/// `ffprobe`'s one-value answer for the first audio stream of `path` (an MPEG-TS answer repeats
/// under its programme and may carry a trailing separator).
fn probe_audio(path: &Path, args: &[&str]) -> String {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "a:0"])
        .args(args)
        .args(["-of", "csv=p=0"])
        .arg(path)
        .output()
        .expect("run ffprobe");
    assert!(out.status.success(), "ffprobe could not read {}", path.display());
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    first.split(',').next().unwrap_or_default().to_owned()
}

/// A channel that switches audio from `first` to `second` after [`FIRST_SECS`], the second
/// segment's audio on `second_pid`, its PMT version moved: the bytes, how many audio frames the
/// first segment carries, and the second segment's first audio timestamp in ns.
struct Switch {
    body: Vec<u8>,
    first_frames: usize,
    switch_ns: i64,
}

fn switching_channel(dir: &Path, first: Audio, second: Audio, second_pid: u32) -> Switch {
    let a = segment(dir, "a.ts", first, AUDIO_PID, 0, 0, FIRST_SECS);
    let b = segment(dir, "b.ts", second, second_pid, 1, FIRST_SECS, SECOND_SECS);
    let first_frames = probe_audio(&a, &["-count_packets", "-show_entries", "stream=nb_read_packets"])
        .parse::<usize>()
        .expect("the first segment's audio frame count");
    let switch_s = probe_audio(&b, &["-read_intervals", "%+#1", "-show_entries", "packet=pts_time"])
        .parse::<f64>()
        .expect("the second segment's first audio timestamp");
    let mut body = std::fs::read(&a).expect("read a.ts");
    body.extend(std::fs::read(&b).expect("read b.ts"));
    Switch { body, first_frames, switch_ns: (switch_s * 1e9) as i64 }
}

/// One live channel: the body, chunked, as fast as the client reads it, and then nothing more —
/// the connection stays open, as a tuner's does, until the test ends. Counts requests.
struct LiveServer {
    port: u16,
    stop: Arc<AtomicBool>,
    requests: Arc<std::sync::atomic::AtomicUsize>,
}

impl LiveServer {
    fn start(body: Vec<u8>) -> LiveServer {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).expect("set_nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let body = Arc::new(body);
        let (accept_stop, count) = (stop.clone(), requests.clone());
        std::thread::spawn(move || {
            while !accept_stop.load(Ordering::Acquire) {
                match nj_base::testnet::accept(&listener) {
                    Ok((mut s, _)) => {
                        let (stop, count, body) = (accept_stop.clone(), count.clone(), body.clone());
                        std::thread::spawn(move || serve(&mut s, &body, &stop, &count));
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

fn serve(s: &mut std::net::TcpStream, body: &[u8], stop: &AtomicBool, count: &std::sync::atomic::AtomicUsize) {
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
    let header = "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nTransfer-Encoding: chunked\r\n\r\n";
    if s.write_all(header.as_bytes()).is_err() {
        return;
    }
    for part in body.chunks(64 * 1024) {
        let mut chunk = format!("{:x}\r\n", part.len()).into_bytes();
        chunk.extend_from_slice(part);
        chunk.extend_from_slice(b"\r\n");
        if s.write_all(&chunk).is_err() {
            return;
        }
    }
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The format of one audio access unit, by its sync word: `aac<channels>` by its ADTS header's
/// channel configuration, `ac3`, or `other`.
fn format_of(au: &[u8]) -> String {
    match au {
        [0xFF, b1, b2, b3, ..] if b1 & 0xF0 == 0xF0 => format!("aac{}", ((b2 & 0x01) << 2) | (b3 >> 6)),
        [0x0B, 0x77, ..] => "ac3".to_owned(),
        _ => "other".to_owned(),
    }
}

#[derive(Debug, Default)]
struct Seen {
    video_aus: usize,
    video_after_switch: usize,
    audio_after_switch: usize,
    /// Audio access units by format ([`format_of`]).
    formats: std::collections::BTreeMap<String, usize>,
    /// The first audio AU that is not in the loaded format: its pts and first bytes.
    first_foreign: Option<(i64, String)>,
    lanes_ended: bool,
}

/// `ff::demux` over two lanes, popped by a stand-in consumer; torn down like `engine::teardown`.
struct Run {
    video: Box<AuQueue>,
    audio: Box<AuQueue>,
    hs: Box<HttpStream>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Run {
    fn start(port: u16, loaded: Audio) -> Run {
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
        // No main thread answers the stream's facts here (`player::load_facts`): the Load declares
        // the first segment's audio.
        SHARED.load_handoff.decide_in_advance(crate::player::load_facts::LaneDecision {
            acodec: loaded.0.into(),
            achannels: i64::from(loaded.1),
            ..Default::default()
        });
        let hint = loaded.0.to_owned();
        // The ticket `engine::start_bufferfeed` hands a progressive demuxer.
        let ticket = crate::route::worker_ticket();
        let thread = std::thread::spawn(move || {
            demux(origin, "/LiveTv/LiveStreamFiles/0123/stream.ts".into(), hint, 0, None, None, Some(ticket), vp, ap, hp)
        });
        Run { video, audio, hs, thread: Some(thread) }
    }

    fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    /// Pop both lanes until both have ended or `wall` has passed.
    fn consume(&mut self, wall: Duration, loaded: &str, switch_ns: i64, seen: &mut Seen) {
        let until = Instant::now() + wall;
        let mut ended = [false, false];
        while Instant::now() < until && !(ended[0] && ended[1]) {
            let mut any = false;
            for (i, video) in [true, false].into_iter().enumerate() {
                let lane: &mut AuQueue = if video { &mut self.video } else { &mut self.audio };
                let mut eof: c_int = 0;
                let node = crate::aq::aq_pop(lane, &mut eof);
                if node.is_null() {
                    ended[i] |= eof != 0;
                    continue;
                }
                any = true;
                let (_es, _key, pts, len, data) = unsafe { crate::aq::au_fields(node) };
                let au = unsafe { std::slice::from_raw_parts(data, len.max(0) as usize) };
                if video {
                    seen.video_aus += 1;
                    seen.video_after_switch += usize::from(pts >= switch_ns);
                } else {
                    seen.audio_after_switch += usize::from(pts >= switch_ns);
                    let format = format_of(au);
                    *seen.formats.entry(format.clone()).or_default() += 1;
                    if format != loaded && seen.first_foreign.is_none() {
                        let head: Vec<String> = au.iter().take(8).map(|b| format!("{b:02x}")).collect();
                        seen.first_foreign = Some((pts, head.join(" ")));
                    }
                }
                unsafe { libc::free(node as *mut c_void) };
            }
            if !any {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        seen.lanes_ended = ended[0] && ended[1];
    }
}

impl Drop for Run {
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

/// The process-wide player state a case starts from, put back when it is dropped. The caller holds
/// `testlock::serial`.
fn prepare_player() -> PlayerState {
    bind_host_ffmpeg();
    super::ABI_OK.store(true, Ordering::Relaxed);
    SHARED.reset_session();
    SHARED.seek_to_ns.store(-1, Ordering::Relaxed);
    SHARED.desired_audio_idx.store(-1, Ordering::Relaxed);
    SHARED.demux_failed.store(false, Ordering::Relaxed);
    SHARED.demux_io_failed.store(false, Ordering::Relaxed);
    FEED_AUDIO.store(true, Ordering::Relaxed);
    // A picture is on the panel, so the old format has something to play out.
    SHARED.seen_frame.store(true, Ordering::Relaxed);
    crate::route::reset_player_control_for_test(&crate::route::PlaybackSession::IDLE);
    PlayerState
}

struct PlayerState;

impl Drop for PlayerState {
    fn drop(&mut self) {
        crate::route::reset_player_control_for_test(crate::route::idle_session_for_test());
        SHARED.reset_session();
    }
}

/// Play a channel that switches from `first` to `second` (on `second_pid`) and grade it: the
/// demuxer feeds every access unit of the first format and none of the second, ends both lanes,
/// and — once the pipeline has played them out — asks for a fresh Load.
fn switch_case(tag: &str, first: Audio, second: Audio, second_pid: u32) {
    // Process-wide state other real-demux and route tests drive: the Load hand-off, the route's
    // intent queue and the session flags.
    let _serial = nj_base::testlock::serial();
    if !tool_present("ffmpeg") || !tool_present("ffprobe") {
        assert!(std::env::var_os("CI").is_none(), "{tag}: ffmpeg/ffprobe missing under CI");
        eprintln!("SKIP {tag}: the ffmpeg / ffprobe command line tools are not installed");
        return;
    }
    let state = prepare_player();
    let scratch = Scratch::new(&format!("live-format-{tag}"));
    let channel = switching_channel(&scratch.0, first, second, second_pid);
    let server = LiveServer::start(channel.body);
    let mut run = Run::start(server.port, first);
    let mut seen = Seen::default();
    run.consume(Duration::from_secs(20), &first.label(), channel.switch_ns, &mut seen);
    // Nothing is asked for while the pipeline still plays the old format out.
    std::thread::sleep(Duration::from_millis(300));
    let early = crate::route::claim_route_action();
    if seen.lanes_ended {
        // The pipeline has played out what it was fed.
        SHARED.pipeline_eos.store(true, Ordering::Release);
    }
    let until = Instant::now() + Duration::from_secs(5);
    while !run.finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    let action = crate::route::claim_route_action();
    let count = |a: Audio| seen.formats.get(&a.label()).copied().unwrap_or(0);
    let (old, new) = (count(first), count(second));
    let other = seen.formats.values().sum::<usize>() - old - new;
    let (first, second) = (first.label(), second.label());
    eprintln!(
        "live-format {tag}: {first}->{second} {seen:?} first_frames={} switch_ns={} finished={} requests={} early={:?} intent={:?}",
        channel.first_frames,
        channel.switch_ns,
        run.finished(),
        server.requests.load(Ordering::Acquire),
        early.as_ref().map(|a| &a.intent),
        action.as_ref().map(|a| &a.intent),
    );
    drop(run);
    drop(state);

    assert!(early.is_none(), "{tag}: a reload was asked for before the pipeline played the old format out");
    assert!(
        matches!(
            action.as_ref().map(|a| &a.intent),
            Some(crate::route::RouteIntent::Automatic(crate::route::AutomaticRouteIntent::StreamFormatChanged { .. }))
        ),
        "{tag}: no fresh Load was asked for after the audio became {second}: {seen:?}"
    );
    assert!(seen.lanes_ended, "{tag}: the lanes did not end at the switch, so the old format was never played out");
    assert_eq!(new, 0, "{tag}: {new} {second} access unit(s) fed under the {first} Load: {seen:?}");
    assert_eq!(other, 0, "{tag}: audio access units in neither format: {seen:?}");
    // Every frame of the first format the demuxer delivers is fed. On the same PID FFmpeg closes
    // the old codec's parser without flushing it when the codec changes in place (`demux.c:1435-1439`
    // in 9.0.2), so the one frame an AC-3 parser still holds is lost before it reaches us.
    let lost_in_ffmpeg = usize::from(second_pid == AUDIO_PID && first[..3] != second[..3]);
    assert!(
        old <= channel.first_frames && old + lost_in_ffmpeg >= channel.first_frames,
        "{tag}: {old} of the {} {first} frames before the switch were fed: {seen:?}",
        channel.first_frames
    );
    assert_eq!(server.requests.load(Ordering::Acquire), 1, "{tag}: a live channel is opened once");
}

/// **(a) A new PID.** The ad's AC-3 arrives on PID 0x102 in an updated PMT; PID 0x101's AAC stops.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn aac_to_ac3_on_a_new_pid_is_played_out_then_reloaded() {
    switch_case("new-pid", Audio("aac", 2), Audio("ac3", 2), NEW_AUDIO_PID);
}

/// **(b) The same PID, another `stream_type`.** FFmpeg 9.0.2 changes the stream's codec in place
/// (`mpegts.c:2918`).
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn aac_to_ac3_on_the_same_pid_is_played_out_then_reloaded() {
    switch_case("same-pid", Audio("aac", 2), Audio("ac3", 2), AUDIO_PID);
}

/// **(c) The reverse, AC-3 to AAC, on the same PID.** An AAC stream type makes FFmpeg probe the
/// stream again before it releases its packets (`mpegts.c:972-973`).
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn ac3_to_aac_on_the_same_pid_is_played_out_then_reloaded() {
    switch_case("reverse", Audio("ac3", 2), Audio("aac", 2), AUDIO_PID);
}

/// **(d) The same PID and codec, another layout**: an AAC 2.0 programme and a 5.1 ad (or the
/// reverse) is common on live TV. Nothing about the stream changes but what its ADTS headers say.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn aac_stereo_to_aac_5_1_on_the_same_pid_is_played_out_then_reloaded() {
    switch_case("channels", Audio("aac", 2), Audio("aac", 6), AUDIO_PID);
}

/// A recording remuxed to Matroska whose one AC-3 track is 2.0 for [`FIRST_SECS`] and then 5.1:
/// the file, and how many audio frames it carries.
fn switching_file(dir: &Path) -> (PathBuf, usize) {
    let encode = |name: &str, channels: u32, secs: u32| {
        let out = dir.join(name);
        let status = Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-y"])
            .args(["-f", "lavfi", "-t", &secs.to_string(), "-i", "sine=frequency=440:sample_rate=48000"])
            .args(["-c:a", "ac3", "-b:a", "192k", "-ac", &channels.to_string(), "-f", "ac3"])
            .arg(&out)
            .status()
            .expect("run ffmpeg");
        assert!(status.success(), "ffmpeg could not write {name}");
        std::fs::read(&out).expect("read the AC-3")
    };
    // AC-3 frames are self-contained, so two encodes joined byte for byte are one stream.
    let mut audio = encode("a.ac3", 2, FIRST_SECS);
    audio.extend(encode("b.ac3", 6, SECOND_SECS));
    let joined = dir.join("ab.ac3");
    std::fs::write(&joined, audio).expect("write ab.ac3");
    let out = dir.join("recording.mkv");
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args(["-f", "lavfi", "-t", &(FIRST_SECS + SECOND_SECS).to_string(), "-i", "testsrc2=size=320x240:rate=25"])
        .arg("-i")
        .arg(&joined)
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-g", "25", "-pix_fmt", "yuv420p", "-c:a", "copy"])
        .arg(&out)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg could not write the recording");
    let frames = probe_audio(&out, &["-count_packets", "-show_entries", "stream=nb_read_packets"])
        .parse::<usize>()
        .expect("the recording's audio frame count");
    (out, frames)
}

/// **A file's layout change asks for nothing.** A reload reopens a file at byte 0, so it would
/// meet the same switch again, for ever.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn a_files_ac3_layout_change_is_fed_on_without_a_reload() {
    let _serial = nj_base::testlock::serial();
    if !tool_present("ffmpeg") || !tool_present("ffprobe") {
        assert!(std::env::var_os("CI").is_none(), "file: ffmpeg/ffprobe missing under CI");
        eprintln!("SKIP file: the ffmpeg / ffprobe command line tools are not installed");
        return;
    }
    let state = prepare_player();
    let scratch = Scratch::new("live-format-file");
    let (file, frames) = switching_file(&scratch.0);
    let server = FileServer::start(&file);
    let first = Audio("ac3", 2);
    let mut run = Run::start(server.port, first);
    let mut seen = Seen::default();
    run.consume(Duration::from_secs(20), &first.label(), i64::MAX, &mut seen);
    // A demuxer that stopped at a switch asks for its Load once the pipeline has played out.
    SHARED.pipeline_eos.store(true, Ordering::Release);
    let until = Instant::now() + Duration::from_secs(5);
    while !run.finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    let action = crate::route::claim_route_action();
    let fed = seen.formats.get(&first.label()).copied().unwrap_or(0);
    eprintln!(
        "live-format file: {seen:?} frames={frames} finished={} intent={:?}",
        run.finished(),
        action.as_ref().map(|a| &a.intent),
    );
    drop(run);
    drop(state);

    assert!(action.is_none(), "a reload was asked for in a file: {:?}", action.map(|a| a.intent));
    assert!(seen.lanes_ended, "the file did not play to its end: {seen:?}");
    assert_eq!(fed, frames, "not every audio frame of the file was fed: {seen:?}");
}

/// A live AAC 2.0 channel joined at a damaged frame: the first audio frame is lost, header and
/// all, so the parser hands its bytes on as a leading fragment.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn a_leading_adts_fragment_at_the_open_is_no_format_change() {
    let _serial = nj_base::testlock::serial();
    if !tool_present("ffmpeg") || !tool_present("ffprobe") {
        assert!(std::env::var_os("CI").is_none(), "fragment: ffmpeg/ffprobe missing under CI");
        eprintln!("SKIP fragment: the ffmpeg / ffprobe command line tools are not installed");
        return;
    }
    let state = prepare_player();
    // The open: nothing is on the panel yet, so a suspected change asks for its Load at once.
    SHARED.seen_frame.store(false, Ordering::Relaxed);
    let scratch = Scratch::new("live-format-fragment");
    let first = Audio("aac", 2);
    let path = segment(&scratch.0, "a.ts", first, AUDIO_PID, 0, 0, FIRST_SECS);
    let mut body = std::fs::read(&path).expect("read a.ts");
    blank_first_adts_frame(&mut body);
    let server = LiveServer::start(body);
    let mut run = Run::start(server.port, first);
    let mut seen = Seen::default();
    // The channel never ends, so this runs its whole time: well past what delivering it takes.
    run.consume(Duration::from_secs(8), &first.label(), i64::MAX, &mut seen);
    let action = crate::route::claim_route_action();
    eprintln!(
        "live-format fragment: {seen:?} intent={:?}",
        action.as_ref().map(|a| &a.intent),
    );
    drop(run);
    drop(state);

    assert!(action.is_none(), "a reload was asked for: {:?}", action.map(|a| a.intent));
    assert!(!seen.lanes_ended, "the lanes ended on a channel that is still on: {seen:?}");
    assert_eq!(seen.formats.get("other"), Some(&1), "the open did not meet exactly one fragment: {seen:?}");
    assert!(seen.formats.get(&first.label()).is_some_and(|n| *n > 100), "the channel was not fed: {seen:?}");
}

/// Zero the first ADTS frame on [`AUDIO_PID`], which starts the payload of that PID's first PES
/// packet and ends within its first TS packets. All of it: a sync word left anywhere in those bytes
/// would be read as a header.
fn blank_first_adts_frame(ts: &mut [u8]) {
    let mut left = None;
    let mut started = false;
    for packet in ts.chunks_mut(188) {
        if u32::from(packet[1] & 0x1f) << 8 | u32::from(packet[2]) != AUDIO_PID {
            continue;
        }
        // The TS header and its adaptation field if any, then on the first packet the PES header.
        let mut at = 4 + if packet[3] & 0x20 != 0 { 1 + usize::from(packet[4]) } else { 0 };
        if !started {
            assert!(packet[1] & 0x40 != 0, "the audio PID does not begin with a PES packet");
            at += 9 + usize::from(packet[at + 8]);
            assert_eq!(packet[at], 0xff, "the PES does not start with an ADTS frame");
            let header = &packet[at..at + 7];
            left = Some(usize::from(header[3] & 0x03) << 11 | usize::from(header[4]) << 3 | usize::from(header[5] >> 5));
            started = true;
        }
        let n = left.unwrap_or(0).min(188 - at);
        packet[at..at + n].fill(0);
        left = left.map(|l| l - n);
        if left == Some(0) {
            return;
        }
    }
    panic!("the first audio frame does not end");
}
