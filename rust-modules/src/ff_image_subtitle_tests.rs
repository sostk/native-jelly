//! Subtitles through the FFmpeg the app SHIPS — the component list is the seam under test.
//!
//! Every other `ff` test stays off `av_*`, because the host suite has no FFmpeg to call. This one
//! cannot: what it grades is a property of `ci/build-ffmpeg.sh`'s configure line, which no pure
//! function can see. So it loads the host build of that same FFmpeg (`HOST=1 ci/build-ffmpeg.sh`,
//! staged into `pkg/` by `make check-ffmpeg`) and is `#[ignore]`d everywhere else — an honest
//! "not run" in `make check`, never a pass that executed nothing.

use super::*;

/// Where the host FFmpeg was staged: `NJ_FFMPEG_DIR` (what `make check-ffmpeg` passes), else the
/// checkout's own `pkg/`.
fn host_ffmpeg_dir() -> std::path::PathBuf {
    std::env::var_os("NJ_FFMPEG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../pkg"))
}

/// Bind the staged host FFmpeg through the app's own loader (`load_libraries`: dependency order,
/// one directory, libswresample after the three), and hold the build to the ABI table this file's
/// offsets were checked against. libswresample is required here: it ships in every build, and a
/// staged FFmpeg without it would leave the converter's resampling untested.
pub(super) fn bind_host_ffmpeg() {
    let dir = host_ffmpeg_dir();
    assert!(load_libraries(Some(&dir)), "no host FFmpeg in {} — run `make check-ffmpeg`", dir.display());
    assert!(swresample_ready(), "no libswresample in {} — run `make check-ffmpeg`", dir.display());
    let majors = unsafe {
        (
            avformat_version() >> 16,
            avcodec_version() >> 16,
            avutil_version() >> 16,
        )
    };
    assert_eq!(
        majors,
        (63, 63, 61),
        "the staged FFmpeg is not the one ff.rs is built for"
    );
}

/// **A subtitle track muxed by mkvmerge is zlib-compressed, and the bundled FFmpeg must undo it.**
///
/// mkvmerge's default for `S_HDMV/PGS` and `S_VOBSUB` tracks is Matroska ContentCompression with
/// zlib, so that is what nearly every disc remux in the wild carries. libavformat's matroska
/// demuxer only inflates it when FFmpeg was configured WITH zlib; `--disable-autodetect` had
/// quietly dropped it, and without it the demuxer logs "Unsupported encoding type" and hands the
/// decoder the still-compressed bytes (`78 da …`). pgssubdec parses those as segments, finds no
/// display set, and returns got=0 on every packet — playback is perfect and not one `image cue`
/// is ever produced, which is exactly what the television showed on two different libraries.
///
/// The fix is in the demuxer, so it is graded for every consumer of a compressed track, not only
/// the one that was reported. The fixture's five tracks, in file order:
///   0. PGS, compressed as mkvmerge writes it by default;
///   1. the same PGS with `--compression 0:none` — the shape ffmpeg's own muxer produces, and the
///      only one the synthetic harness media ever exercised (the control);
///   2. VobSub transcoded from that PGS, compressed (mkvmerge's default for VobSub too);
///   3. the same VobSub uncompressed (its control);
///   4. an SRT forced to `--compression 0:zlib` — text tracks take the demux loop's payload path,
///      not a decoder, so for them the proof is the packet bytes themselves.
///
/// Regenerate from `tests/fixtures/`:
/// `python3 -c 'import make_fixtures as m, pathlib; m.pgs_build(pathlib.Path("s.sup"), 9)'`
/// (one cue at 0 s, cleared at 8 s); `ffmpeg -f sup -i s.sup -map 0 -c:s dvdsub -s 1920x1080 v.mkv`;
/// an SRT `t.srt` holding one cue `ZLIB TEXT CUE`; then `mkvmerge -o mkv_zlib_subs.mkv --no-date
/// --disable-track-statistics-tags s.sup --compression 0:none s.sup v.mkv --compression 0:none
/// v.mkv --compression 0:zlib t.srt`.
///
/// The image tracks go through the app's own decode path — `open_sub_decoder`, `decode_bitmap_cue`,
/// `rect_to_indexed`, `sub_canvas`, `push_subtitle_bitmap` — keyed by file-order ordinal as the demux
/// loop keys them.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg — run by `make check-ffmpeg`"]
fn mkvmerge_zlib_subtitle_tracks_decode_like_uncompressed_ones() {
    let _g = nj_base::testlock::serial();
    bind_host_ffmpeg();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/fixtures/mkv_zlib_subs.mkv")
        .canonicalize()
        .expect("fixture present");
    let url = CString::new(path.to_str().unwrap()).unwrap();

    SHARED.sub_bitmaps.lock().unwrap().clear();
    SHARED.playpos_ns.store(0, Ordering::Relaxed);
    let mut text_payloads: Vec<Vec<u8>> = Vec::new();
    unsafe {
        let mut fmt: *mut AVFormatContext = std::ptr::null_mut();
        assert!(
            avformat_open_input(
                &mut fmt,
                url.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ) >= 0,
            "open the fixture"
        );
        let streams = (*fmt).streams;
        // (stream index, kind, decoder) in FILE order — the demux loop's `sub_streams`
        let mut subs: Vec<(c_int, SubKind, *mut AVCodecContext)> = Vec::new();
        for i in 0..(*fmt).nb_streams {
            let cp = stream_codecpar(*streams.add(i as usize));
            if (*cp).codec_type == AVMEDIA_TYPE_SUBTITLE {
                let k = sub_kind((*cp).codec_id);
                let dec = if k == SubKind::Bitmap {
                    let d = open_sub_decoder(cp);
                    assert!(
                        !d.is_null(),
                        "the bundled build decodes subtitle stream #{i}"
                    );
                    d
                } else {
                    std::ptr::null_mut()
                };
                subs.push((i as c_int, k, dec));
            }
        }
        let kinds: Vec<bool> = subs.iter().map(|(_, k, _)| *k == SubKind::Bitmap).collect();
        assert_eq!(
            kinds,
            [true, true, true, true, false],
            "the fixture's five tracks"
        );

        let pkt = av_packet_alloc();
        while av_read_frame(fmt, pkt) >= 0 {
            let si = (*pkt).stream_index;
            if let Some(pos) = subs.iter().position(|(s, _, _)| *s == si) {
                let (_, kind, dec) = subs[pos];
                if kind == SubKind::Bitmap {
                    decode_bitmap_cue(dec, pkt, pos as c_int, *streams.add(si as usize));
                } else {
                    let n = (*pkt).size.max(0) as usize;
                    text_payloads.push(std::slice::from_raw_parts((*pkt).data, n).to_vec());
                }
            }
            av_packet_unref(pkt);
        }
        let mut p = pkt;
        av_packet_free(&mut p);
        for (_, _, dec) in subs.iter_mut() {
            if !dec.is_null() {
                avcodec_free_context(dec);
            }
        }
        avformat_close_input(&mut fmt);
    }

    let v = SHARED.sub_bitmaps.lock().unwrap();
    let cues = |track: i32| -> Vec<(i64, i64, usize)> {
        v.iter()
            .filter(|c| c.track == track)
            .map(|c| (c.start_ns, c.end_ns, c.rects.len()))
            .collect()
    };
    let canvas = |track: i32| v.iter().find(|c| c.track == track).map(|c| (c.cw, c.ch));
    let (pgs_zlib, pgs_plain, vob_zlib, vob_plain) = (cues(0), cues(1), cues(2), cues(3));
    let pgs_canvas = canvas(0);
    drop(v);
    SHARED.sub_bitmaps.lock().unwrap().clear();

    // the controls: uncompressed tracks decode, so the fixture and the decode path are sound
    assert_eq!(
        pgs_plain.len(),
        1,
        "uncompressed PGS: its one cue, got {pgs_plain:?}"
    );
    assert_eq!(
        vob_plain.len(),
        1,
        "uncompressed VobSub: its one cue, got {vob_plain:?}"
    );
    // the regression: the same display sets, zlib-compressed the way mkvmerge writes them
    assert_eq!(
        pgs_zlib, pgs_plain,
        "the zlib-compressed PGS track must decode to the same cues as the uncompressed one"
    );
    assert_eq!(
        pgs_canvas,
        Some((1920, 1080)),
        "the PGS cue carries its authoring canvas"
    );
    assert_eq!(
        vob_zlib, vob_plain,
        "the zlib-compressed VobSub track must decode to the same cues as the uncompressed one"
    );
    // ...and a compressed TEXT track reaches the payload path as text, not as `78 da …`
    assert_eq!(text_payloads.len(), 1, "the SRT track's one packet");
    assert_eq!(
        String::from_utf8_lossy(&text_payloads[0]),
        "ZLIB TEXT CUE",
        "the zlib-compressed SRT packet must arrive inflated"
    );
}

/// A muxer can copy GBK bytes into a nominally UTF-8 SubRip track. Exercise the
/// bundled demuxer's actual packets and language metadata, without a server.
#[test]
#[ignore = "requires the bundled host FFmpeg; run make check-ffmpeg"]
fn legacy_subrip_packets_decode_using_the_container_language() {
    let _guard = nj_base::testlock::serial();
    bind_host_ffmpeg();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/fixtures/gbk-subrip.mkv").canonicalize().unwrap();
    let url = CString::new(path.to_str().unwrap()).unwrap();
    unsafe {
        let mut fmt = std::ptr::null_mut();
        assert!(avformat_open_input(&mut fmt, url.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut()) >= 0);
        let streams = (*fmt).streams;
        assert_eq!((*fmt).nb_streams, 1);
        assert!(sub_kind((*stream_codecpar(*streams)).codec_id) == SubKind::Plain);
        let language = stream_tag(*streams, c"language");
        assert_eq!(language.as_deref(), Some("chi"));
        let charset = crate::player::sub_charset::TrackCharset::new(language.as_deref());
        let pkt = av_packet_alloc();
        assert!(!pkt.is_null());
        let mut cues = Vec::new();
        while av_read_frame(fmt, pkt) >= 0 {
            let raw = std::slice::from_raw_parts((*pkt).data, (*pkt).size as usize);
            cues.push(crate::player::sub_charset::subtitle_text(raw, &charset).into_owned());
            av_packet_unref(pkt);
        }
        let mut pkt = pkt;
        av_packet_free(&mut pkt);
        avformat_close_input(&mut fmt);
        assert_eq!(cues, ["你好，世界！这是中文字幕。", "简体中文测试"]);
    }
}

/// A refused Dolby Vision P7 conversion leaves `demux` after the image-subtitle decoders are open;
/// they must be freed on that exit too. `expected_p7` over a file with no Dolby Vision record is
/// the refusal's "route and container disagree" case. The file is H.264 plus the zlib fixture's
/// first PGS track, written by the `ffmpeg` command line tool.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg — run by `make check-ffmpeg`"]
fn a_refused_p7_stream_frees_its_image_subtitle_decoders() {
    use super::late_audio_tests::{tool_present, FileServer, Scratch};
    let _g = nj_base::testlock::serial();
    if !tool_present("ffmpeg") {
        assert!(std::env::var_os("CI").is_none(), "ffmpeg is missing under CI");
        eprintln!("SKIP: the ffmpeg command line tool is not installed");
        return;
    }
    bind_host_ffmpeg();
    super::ABI_OK.store(true, Ordering::Relaxed);
    SHARED.seek_to_ns.store(-1, Ordering::Relaxed);
    SHARED.dg_load_v.store(0, Ordering::Relaxed);

    let scratch = Scratch::new("p7-subs");
    let file = scratch.0.join("p7_refused.mkv");
    let status = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args(["-f", "lavfi", "-i", "color=s=320x240:r=25:d=1", "-i"])
        .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/mkv_zlib_subs.mkv"))
        .args(["-map", "0:v", "-map", "1:0", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:s", "copy"])
        .arg(&file)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg could not write the fixture");
    let server = FileServer::start(&file);

    let (video_cap, audio_cap) = crate::player::engine::aq_caps();
    let mut video = crate::aq::aq_new(video_cap as _);
    let mut audio = crate::aq::aq_new(audio_cap as _);
    let mut hs = nj_net::stream::http_stream_boxed();
    let opened = SUB_DECODERS_OPENED.load(Ordering::Relaxed);
    let freed = SUB_DECODERS_FREED.load(Ordering::Relaxed);
    SHARED.load_handoff.decide_in_advance(crate::player::load_facts::LaneDecision {
        acodec: "aac".into(),
        expected_p7: true,
        ..Default::default()
    });
    demux(
        crate::catalog::Origin::http("127.0.0.1", server.port as i32),
        "/library/parts/1/file.mkv".into(),
        "aac".into(),
        0,
        None,
        None,
        None,
        SendPtr(&mut *video),
        SendPtr(&mut *audio),
        SendPtr(&mut *hs),
    );
    assert_eq!(SUB_DECODERS_OPENED.load(Ordering::Relaxed) - opened, 1, "the PGS track's decoder");
    assert_eq!(SUB_DECODERS_FREED.load(Ordering::Relaxed) - freed, 1, "freed on the refused exit");
}
