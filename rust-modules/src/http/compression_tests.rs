//! Compressed API answers over both transports, against loopback servers.
use super::*;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ASK: &str = "Accept-Encoding: gzip";
const JSON: &[u8] = br#"{"Items":[{"Id":"a","Genres":["Drama","Drama","Drama","Drama"]}]}"#;

fn gz(bytes: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(bytes).unwrap();
    e.finish().unwrap()
}

fn sized(status: &str, extra: &str, body: &[u8]) -> Vec<u8> {
    let mut r = format!("HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
    r.extend_from_slice(body);
    r
}

/// `body` in 7-byte chunks, so the gzip stream crosses chunk boundaries everywhere.
fn chunked(extra: &str, body: &[u8]) -> Vec<u8> {
    let mut r = format!("HTTP/1.1 200 OK\r\n{extra}Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n").into_bytes();
    for c in body.chunks(7) {
        r.extend_from_slice(format!("{:x}\r\n", c.len()).as_bytes());
        r.extend_from_slice(c);
        r.extend_from_slice(b"\r\n");
    }
    r.extend_from_slice(b"0\r\n\r\n");
    r
}

const GZIP: &str = "Content-Encoding: gzip\r\n";

#[derive(Clone, Copy, Debug)]
enum Transport { Plain, Tls }

/// The request one plaintext connection sent, after answering it with `reply`.
fn plain_server(reply: Vec<u8>) -> (i32, Arc<Mutex<Vec<u8>>>, std::thread::JoinHandle<()>) {
    let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = srv.local_addr().unwrap().port() as i32;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let h = std::thread::spawn(move || {
        if let Ok((mut s, _)) = srv.accept() {
            let mut req = [0u8; 4096];
            let n = s.read(&mut req).unwrap_or(0);
            log.lock().unwrap().extend_from_slice(&req[..n]);
            let _ = s.write_all(&reply);
        }
    });
    (port, seen, h)
}

/// Run `f` against a server answering `reply` over `transport`; `None` without a libcurl.
fn against<R>(transport: Transport, reply: Vec<u8>, f: impl FnOnce(&Origin) -> R) -> Option<(R, String)> {
    match transport {
        Transport::Plain => {
            let (port, seen, h) = plain_server(reply);
            let out = f(&Origin::http("127.0.0.1", port));
            h.join().unwrap();
            let request = String::from_utf8_lossy(&seen.lock().unwrap()).into_owned();
            Some((out, request))
        }
        Transport::Tls => {
            if !nj_net::net::curl_ready() {
                return None;
            }
            let cert = nj_net::net::mint_cert(&["127.0.0.1"]);
            let _ca = nj_net::net::TestCaGuard::install(&cert.pem, "gzip");
            let server = nj_net::net::spawn_replying(Arc::new(cert), reply);
            let origin = Origin::parse(&format!("https://127.0.0.1:{}", server.port)).unwrap();
            let out = f(&origin);
            let request = server.requests.lock().unwrap().first().map(|r| String::from_utf8_lossy(r).into_owned()).unwrap_or_default();
            Some((out, request))
        }
    }
}

/// One API request (the Jellyfin control plane's door) that asks for gzip.
fn api(transport: Transport, method: Method, reply: Vec<u8>) -> Option<Option<Reply>> {
    against(transport, reply, |o| request_with_body(o, "/Items?limit=1", method, &[ACCEPT_JSON, ASK], &[]))
        .map(|(reply, request)| {
            assert_eq!(request.matches(ASK).count(), 1, "{transport:?}: {request}");
            reply
        })
}

fn body_of(transport: Transport, reply: Vec<u8>) -> Option<Option<(i32, Vec<u8>)>> {
    answer_to(transport, Method::Get, reply)
}

/// What a request that is never asked twice makes of one answer: the decoder's own verdict.
fn verdict_on(transport: Transport, reply: Vec<u8>) -> Option<Option<(i32, Vec<u8>)>> {
    answer_to(transport, Method::Post, reply)
}

fn answer_to(transport: Transport, method: Method, reply: Vec<u8>) -> Option<Option<(i32, Vec<u8>)>> {
    api(transport, method, reply).map(|r| r.map(|r| (r.status, r.body)))
}

fn each_transport(mut f: impl FnMut(Transport)) {
    let _g = nj_base::testlock::serial();
    nj_net::net::global_init();
    for t in [Transport::Plain, Transport::Tls] {
        f(t);
    }
}

#[test]
fn a_gzip_answer_is_decompressed_with_either_framing() {
    each_transport(|t| {
        for reply in [sized("200 OK", GZIP, &gz(JSON)), chunked(GZIP, &gz(JSON)),
            sized("200 OK", "content-encoding:  GZIP \r\n", &gz(JSON))]
        {
            if let Some(got) = body_of(t, reply) {
                assert_eq!(got, Some((200, JSON.to_vec())), "{t:?}");
            }
        }
    });
}

#[test]
fn an_uncompressed_answer_to_a_gzip_request_is_taken_as_it_is() {
    each_transport(|t| {
        for extra in ["", "Content-Encoding: identity\r\n"] {
            if let Some(got) = body_of(t, sized("200 OK", extra, JSON)) {
                assert_eq!(got, Some((200, JSON.to_vec())), "{t:?} {extra}");
            }
        }
    });
}

#[test]
fn any_other_content_coding_is_not_decoded() {
    each_transport(|t| {
        for extra in ["Content-Encoding: br\r\n", "Content-Encoding: deflate\r\n", "Content-Encoding: gzip, br\r\n",
            "Content-Encoding: gzip\r\nContent-Encoding: gzip\r\n"]
        {
            if let Some(got) = verdict_on(t, sized("200 OK", extra, &gz(JSON))) {
                assert_eq!(got, None, "{t:?} {extra}");
            }
        }
    });
}

#[test]
fn a_truncated_or_damaged_gzip_body_is_not_decoded() {
    let whole = gz(JSON);
    let cut = whole[..whole.len() - 5].to_vec();
    let mut bad_crc = whole.clone();
    let n = bad_crc.len();
    bad_crc[n - 6] ^= 0xff;
    let mut trailing = whole.clone();
    trailing.extend_from_slice(b"junk");
    // Content-Length promises the whole stream and the connection ends early.
    let mut short = sized("200 OK", GZIP, &whole);
    short.truncate(short.len() - 9);
    let mut short_chunked = chunked(GZIP, &whole);
    short_chunked.truncate(short_chunked.len() - 20);
    let cases = [
        ("cut stream", sized("200 OK", GZIP, &cut)),
        ("cut chunked stream", chunked(GZIP, &cut)),
        ("bad checksum", sized("200 OK", GZIP, &bad_crc)),
        ("trailing bytes", sized("200 OK", GZIP, &trailing)),
        ("not gzip at all", sized("200 OK", GZIP, JSON)),
        ("empty", sized("200 OK", GZIP, b"")),
        ("short of Content-Length", short),
        ("connection lost mid-chunk", short_chunked),
    ];
    each_transport(|t| {
        for (name, reply) in cases.iter() {
            if let Some(got) = verdict_on(t, reply.clone()) {
                assert_eq!(got, None, "{t:?} {name}");
            }
        }
    });
}

#[test]
fn the_body_limit_counts_decompressed_bytes() {
    let big = vec![b' '; 200_000];
    let packed = gz(&big);
    assert!(packed.len() < 1000);
    each_transport(|t| {
        for (max, fits) in [(big.len(), true), (big.len() - 1, false), (1000, false)] {
            let got = against(t, sized("200 OK", GZIP, &packed), |o| {
                request_probe(o, "/Items", Method::Get, &[ASK], max, 5).ok().map(|r| r.body.len())
            });
            if let Some((got, _)) = got {
                assert_eq!(got, fits.then_some(big.len()), "{t:?} max={max}");
            }
        }
    });
}

#[test]
fn an_api_answer_cannot_expand_without_bound() {
    let big = vec![0u8; compression::MAX_API_BYTES + 1];
    let packed = gz(&big);
    let _g = nj_base::testlock::serial();
    if let Some(got) = body_of(Transport::Plain, sized("200 OK", GZIP, &packed)) {
        assert!(got.is_none());
    }
}

#[test]
fn an_error_answer_keeps_its_status_and_decodes_its_body() {
    each_transport(|t| {
        for status in ["401 Unauthorized", "404 Not Found", "500 Internal Server Error"] {
            if let Some(got) = body_of(t, sized(status, GZIP, &gz(JSON))) {
                let code: i32 = status[..3].parse().unwrap();
                // The plaintext arm never reads a refused request's body.
                let body = match t { Transport::Plain => Vec::new(), Transport::Tls => JSON.to_vec() };
                assert_eq!(got, Some((code, body)), "{t:?} {status}");
            }
        }
        if let Some(got) = body_of(t, sized("204 No Content", GZIP, b"")) {
            assert_eq!(got, Some((204, Vec::new())), "{t:?}");
        }
    });
}

#[test]
fn a_request_that_did_not_ask_is_handed_the_bytes_as_sent() {
    let packed = gz(JSON);
    each_transport(|t| {
        let got = against(t, sized("200 OK", GZIP, &packed), |o| {
            request_with_body(o, "/Items", Method::Get, &[ACCEPT_JSON], &[]).map(|r| r.body)
        });
        if let Some((got, request)) = got {
            assert_eq!(got.as_deref(), Some(packed.as_slice()), "{t:?}");
            assert!(!request.to_ascii_lowercase().contains("accept-encoding"), "{t:?} {request}");
        }
    });
}

/// Answers one connection per reply, in order; returns what each connection sent.
fn replies_in_turn(replies: Vec<Vec<u8>>, f: impl FnOnce(&Origin)) -> Vec<String> {
    let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = srv.local_addr().unwrap().port() as i32;
    srv.set_nonblocking(true).unwrap();
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop = done.clone();
    let server = std::thread::spawn(move || {
        let mut seen = Vec::new();
        let mut replies = replies.into_iter();
        while !stop.load(std::sync::atomic::Ordering::Acquire) {
            let Ok((mut s, _)) = srv.accept() else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            s.set_nonblocking(false).unwrap();
            let mut req = [0u8; 4096];
            let n = s.read(&mut req).unwrap_or(0);
            seen.push(String::from_utf8_lossy(&req[..n]).into_owned());
            let _ = s.write_all(&replies.next().unwrap_or_default());
        }
        seen
    });
    f(&Origin::http("127.0.0.1", port));
    done.store(true, std::sync::atomic::Ordering::Release);
    server.join().unwrap()
}

fn send(o: &Origin, method: Method) -> Option<(i32, Vec<u8>)> {
    request_with_body(o, "/Items?limit=1", method, &[ACCEPT_JSON, ASK], &[]).map(|r| (r.status, r.body))
}

/// An answer this app cannot decode: a damaged gzip stream, or a coding it did not ask for.
fn undecodable() -> [Vec<u8>; 3] {
    [sized("200 OK", GZIP, JSON), sized("200 OK", "Content-Encoding: br\r\n", JSON), chunked(GZIP, &gz(JSON)[..20])]
}

#[test]
fn a_read_whose_answer_cannot_be_decoded_is_asked_once_more_without_gzip() {
    let _g = nj_base::testlock::serial();
    for bad in undecodable() {
        let seen = replies_in_turn(vec![bad, sized("200 OK", "", JSON)], |o| {
            assert_eq!(send(o, Method::Get), Some((200, JSON.to_vec())));
        });
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(seen[0].contains(ASK) && !seen[1].to_ascii_lowercase().contains("accept-encoding"), "{seen:?}");
        assert_eq!(seen[0].replace(&format!("{ASK}\r\n"), ""), seen[1], "nothing else changes");
    }
}

#[test]
fn the_second_answer_is_the_last_whatever_it_is() {
    let _g = nj_base::testlock::serial();
    let coded = sized("200 OK", "Content-Encoding: br\r\n", JSON);
    let seen = replies_in_turn(vec![coded.clone(), coded.clone(), coded], |o| {
        // Not asked for this time, so the bytes come back as sent and fail to parse upstream.
        assert_eq!(send(o, Method::Get), Some((200, JSON.to_vec())));
    });
    assert_eq!(seen.len(), 2, "{seen:?}");
}

#[test]
fn writes_refusals_and_lost_connections_are_not_sent_again() {
    let _g = nj_base::testlock::serial();
    let damaged = sized("200 OK", GZIP, JSON);
    for method in [Method::Post, Method::Delete, Method::Put] {
        let seen = replies_in_turn(vec![damaged.clone(), damaged.clone()], |o| assert_eq!(send(o, method), None));
        assert_eq!(seen.len(), 1, "{seen:?}");
    }
    let mut short = sized("200 OK", GZIP, &gz(JSON));
    short.truncate(short.len() - 9);
    // Lost between two chunks: every chunk that arrived is whole, the last one never does.
    let mut open = chunked(GZIP, &gz(JSON)[..14]);
    open.truncate(open.len() - b"0\r\n\r\n".len());
    for (reply, answer) in [(sized("503 Service Unavailable", GZIP, JSON), Some(503)), (short, None), (open, None),
        (Vec::new(), None)] {
        let seen = replies_in_turn(vec![reply, damaged.clone()], |o| {
            assert_eq!(send(o, Method::Get).map(|r| r.0).filter(|&s| s != 0), answer);
        });
        assert_eq!(seen.len(), 1, "{seen:?}");
    }
}
