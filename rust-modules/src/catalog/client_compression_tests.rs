//! Which of the app's requests ask the server for a compressed answer.
use super::*;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

/// A server that records every request head and answers each connection with an empty JSON
/// object, until told to stop.
struct Recorder {
    port: i32,
    heads: Arc<Mutex<Vec<String>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Recorder {
    fn start() -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port() as i32;
        listener.set_nonblocking(true).unwrap();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (log, stopping) = (heads.clone(), stop.clone());
        let handle = std::thread::spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                let Ok((mut s, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    continue;
                };
                s.set_nonblocking(false).unwrap();
                s.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut seen = Vec::new();
                let mut buf = [0u8; 4096];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => seen.extend_from_slice(&buf[..n]),
                    }
                }
                log.lock().unwrap().push(String::from_utf8_lossy(&seen).into_owned());
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
            }
        });
        Recorder { port, heads, stop, handle: Some(handle) }
    }

    /// The head of the one request `send` made.
    fn head_of(&self, send: impl FnOnce()) -> String {
        self.heads.lock().unwrap().clear();
        send();
        let heads = self.heads.lock().unwrap();
        assert_eq!(heads.len(), 1, "one request: {heads:?}");
        heads[0].clone()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = self.handle.take().unwrap().join();
    }
}

/// Every kind of request the app's clients make to their server (the libcurl media source, which
/// sits above this layer, has its own twin in `curlio`), with the setting on and off: only the API's
/// reads ask for gzip (a write is never sent twice, so it never risks an answer it would have to
/// ask for again), and switching it changes nothing else in any request.
#[test]
fn only_api_requests_ask_for_gzip_and_only_while_the_setting_is_on() {
    use crate::catalog::session::{self, Session};
    let _g = nj_base::testlock::serial();
    assert!(nj_net::net::global_init());
    let _session = session::TempSession::new("gzip-requests");
    let server = Recorder::start();
    let origin = crate::catalog::Origin::http("127.0.0.1", server.port);
    crate::jf::seat::register_with(&origin, Default::default());
    let client = Client::new(ServerId::from_raw(9), "", origin.clone(), "tok", "cid-42");
    let jf = client.jf().expect("a Jellyfin seat");
    let c_host = std::ffi::CString::new("127.0.0.1").unwrap();
    let media = |path: &str| {
        let path = std::ffi::CString::new(path).unwrap();
        let range = c"Range: bytes=0-\r\n";
        let mut hs = nj_net::stream::http_stream_boxed();
        nj_net::stream::http_open(&mut *hs, c_host.as_ptr(), server.port, path.as_ptr(), range.as_ptr(), "GET");
        nj_net::stream::http_close(&mut *hs);
    };

    type Kind<'a> = (&'a str, bool, Box<dyn Fn() + 'a>);
    let kinds: Vec<Kind<'_>> = vec![
        ("lists and details", true, Box::new(|| drop(jf.get::<serde_json::Value>("/Items?limit=50")))),
        ("playback info", false, Box::new(|| drop(jf.reply("/Items/a/PlaybackInfo", Method::Post, Some(b"{}"))))),
        ("preferences", false, Box::new(|| drop(jf.reply("/Users/Configuration", Method::Post, Some(b"{}"))))),
        ("playback report", false, Box::new(|| { jf.status("/Sessions/Playing", Method::Post, None); })),
        ("delete", false, Box::new(|| { jf.status("/Videos/ActiveEncodings", Method::Delete, None); })),
        ("sign-in", false, Box::new(|| drop(client.jf_send("/Users/AuthenticateByName", Method::Post, &[crate::http::ACCEPT_JSON], Some(b"{}"))))),
        ("poster or backdrop", false, Box::new(|| drop(client.fetch_built_outcome("/Items/a/Images/Primary?tag=t")))),
        ("trickplay tile", false, Box::new(|| drop(jf.preview_bytes("/Videos/a/Trickplay/320/0.jpg", 1024)))),
        ("font list and file", false, Box::new(|| drop(jf.fallback_fonts()))),
        ("external subtitle", false, Box::new(|| drop(client.sidecar_subtitle("/Videos/a/a/Subtitles/2/0/Stream.ass", "ass")))),
        ("bulk read", false, Box::new(|| drop(client.body_2xx_bulk("/Videos/a/master.m3u8", &[])))),
        ("video, plaintext socket", false, Box::new(|| media("/Videos/a/stream.mkv?static=true"))),
        ("HLS playlist and segment", false, Box::new(|| media("/videos/a/hls1/main/0.ts"))),
        ("subtitle stream", false, Box::new(|| media("/Videos/a/a/Subtitles/2/subtitles.m3u8"))),
        ("discovery probe", false, Box::new(|| drop(crate::http::request_probe(&origin, "/System/Info/Public", Method::Get, &[crate::http::ACCEPT_JSON], 65536, 5)))),
    ];
    for (name, api, send) in &kinds {
        let mut heads = Vec::new();
        for on in [false, true] {
            session::save(&Session { client_id: "c".into(), compress_library_data: Some(on), ..Default::default() });
            heads.push(server.head_of(send));
        }
        let [off, on] = [&heads[0], &heads[1]];
        assert!(!off.to_ascii_lowercase().contains("accept-encoding"), "{name} off: {off}");
        if *api {
            assert_eq!(on.matches("Accept-Encoding: gzip\r\n").count(), 1, "{name} on: {on}");
            assert_eq!(&on.replace("Accept-Encoding: gzip\r\n", ""), off, "{name}: nothing else changes");
        } else {
            assert_eq!(on, off, "{name}");
        }
    }
}
