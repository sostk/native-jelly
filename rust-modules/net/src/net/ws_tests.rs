use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

const MASK: [u8; 4] = [0x37, 0xfa, 0x21, 0x3d];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A server's frame: like [`frame`], without the mask.
fn served(opcode: Opcode, last: bool, payload: &[u8]) -> Vec<u8> {
    let masked = frame(opcode, payload, [0; 4]);
    let head = masked.len() - payload.len() - 4;
    let mut out = masked[..head].to_vec();
    out[0] = if last { 0x80 } else { 0 } | opcode as u8;
    out[1] &= 0x7F;
    out.extend_from_slice(payload);
    out
}

fn read_all(bytes: &[u8]) -> Result<Vec<Message>, String> {
    let mut inbound = Inbound { bytes: bytes.to_vec(), ..Default::default() };
    let mut out = Vec::new();
    while let Some(message) = inbound.next()? {
        out.push(message);
    }
    Ok(out)
}

fn text(s: &str) -> Message {
    Message::Text(s.into())
}

/// The standard's two examples (FIPS 180-4, `abc` and the message that needs a second block).
#[test]
fn sha1_gives_the_standards_digests() {
    assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(hex(&sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
}

/// RFC 6455 section 1.3.
#[test]
fn the_rfcs_key_gives_the_rfcs_answer() {
    assert_eq!(accept_of("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
}

#[test]
fn the_request_names_the_host_the_path_and_the_callers_headers() {
    let head = request_head("https://media.example:8920/jellyfin/socket", "a2V5", &["Authorization: x".into()]).unwrap();
    assert!(head.starts_with("GET /jellyfin/socket HTTP/1.1\r\nHost: media.example:8920\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"), "{head}");
    assert!(head.contains("\r\nSec-WebSocket-Key: a2V5\r\nSec-WebSocket-Version: 13\r\n"), "{head}");
    assert!(head.ends_with("\r\nAuthorization: x\r\n\r\n"), "{head}");
    for (url, host) in [
        ("http://[fd00::5]:8096", "[fd00::5]:8096"),
        // what a proxy that compares the whole value has seen in the app's other requests
        ("https://media.example:443", "media.example"),
        ("https://[fd00::443]:443", "[fd00::443]"),
        ("http://media.example:80", "media.example:80"),
    ] {
        assert!(request_head(url, "k", &[]).unwrap().starts_with(&format!("GET / HTTP/1.1\r\nHost: {host}\r\n")), "{url}");
    }
    assert_eq!(request_head("ftp://media.example/", "k", &[]), None);
}

#[test]
fn only_a_websockets_answer_to_this_request_is_accepted() {
    let key = "dGhlIHNhbXBsZSBub25jZQ==";
    let head = |status: &str, fields: &str| format!("HTTP/1.1 {status}\r\n{fields}\r\n");
    let good = "upgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n";
    assert_eq!(accepted(head("101 Switching Protocols", good).as_bytes(), key), Ok(()));
    for (status, fields) in [
        ("200 OK", good.to_owned()),
        ("403 Forbidden", String::new()),
        ("101 x", good.replace("s3pP", "S3pP")),
        ("101 x", good.replace("WebSocket\r", "h2c\r")),
        ("101 x", good.replace("keep-alive, Upgrade", "keep-alive")),
        ("101 x", format!("{good}Sec-WebSocket-Extensions: permessage-deflate\r\n")),
        ("nonsense", good.to_owned()),
    ] {
        assert!(accepted(head(status, &fields).as_bytes(), key).is_err(), "{status} {fields}");
    }
}

/// RFC 6455 section 5.7, in its order.
#[test]
fn the_rfcs_example_frames() {
    assert_eq!(read_all(&[0x81, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f]), Ok(vec![text("Hello")]));
    assert_eq!(frame(Opcode::Text, b"Hello", MASK), [0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58]);
    assert_eq!(read_all(&[0x01, 0x03, 0x48, 0x65, 0x6c, 0x80, 0x02, 0x6c, 0x6f]), Ok(vec![text("Hello")]));
    assert_eq!(read_all(&[0x89, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f]), Ok(vec![Message::Ping(b"Hello".to_vec())]));
    assert_eq!(frame(Opcode::Pong, b"Hello", MASK), [0x8a, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58]);
    assert_eq!(served(Opcode::Binary, true, &[7; 256])[..4], [0x82, 0x7E, 0x01, 0x00]);
    assert_eq!(served(Opcode::Binary, true, &[7; 65536])[..10], [0x82, 0x7F, 0, 0, 0, 0, 0, 1, 0, 0]);
}

/// Where the length takes another form: sent, and received.
#[test]
fn each_form_of_the_length() {
    for (n, head) in [(125usize, 2usize), (126, 4), (65_535, 4), (65_536, 10)] {
        let payload = "x".repeat(n);
        let sent = frame(Opcode::Text, payload.as_bytes(), MASK);
        assert_eq!(sent.len(), head + 4 + n, "{n}");
        let unmasked: Vec<u8> = sent[head + 4..].iter().zip(MASK.iter().cycle()).map(|(b, m)| b ^ m).collect();
        assert!(unmasked == payload.as_bytes(), "{n}");
        assert_eq!(read_all(&served(Opcode::Text, true, payload.as_bytes())), Ok(vec![Message::Text(payload)]), "{n}");
    }
}

#[test]
fn a_control_frame_between_fragments_does_not_disturb_the_message() {
    let mut bytes = served(Opcode::Text, false, "gr\u{fc}".as_bytes());
    bytes.extend(served(Opcode::Ping, true, b"are you there"));
    bytes.extend(served(Opcode::Continuation, false, b"\xc3"));
    bytes.extend(served(Opcode::Pong, true, b""));
    bytes.extend(served(Opcode::Continuation, true, b"\x9f"));
    bytes.extend(served(Opcode::Close, true, &NORMAL_CLOSURE));
    let whole = vec![Message::Ping(b"are you there".to_vec()), Message::Other, text("gr\u{fc}\u{df}"), Message::Close];
    assert_eq!(read_all(&bytes).as_ref(), Ok(&whole));

    // …and it arrives the same when every byte arrives alone
    let mut inbound = Inbound::default();
    let mut out = Vec::new();
    for byte in bytes {
        inbound.bytes.push(byte);
        out.extend(inbound.next().unwrap());
    }
    assert_eq!(out, whole);
}

#[test]
fn a_server_that_breaks_the_protocol_ends_the_connection() {
    let mut nested = served(Opcode::Text, false, b"a");
    nested.extend(served(Opcode::Text, true, b"b"));
    let huge = [&[0x81, 0x7F][..], &(MAX_MESSAGE as u64 + 1).to_be_bytes()].concat();
    let mut grown = served(Opcode::Text, false, b"a");
    grown.extend([&[0x80, 0x7F][..], &(MAX_MESSAGE as u64).to_be_bytes()].concat());
    for (what, bytes) in [
        ("masked", frame(Opcode::Text, b"a", MASK)),
        ("reserved bit", vec![0xC1, 0x00]),
        ("unknown opcode", vec![0x83, 0x00]),
        ("fragment of nothing", served(Opcode::Continuation, true, b"a")),
        ("message in a message", nested),
        ("fragmented ping", served(Opcode::Ping, false, b"a")),
        ("long ping", served(Opcode::Ping, true, &[0; 126])),
        ("not UTF-8", served(Opcode::Text, true, b"\xff")),
        ("too long", huge),
        ("too long in fragments", grown),
        ("a length past every address", vec![0x81, 0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]),
    ] {
        assert!(read_all(&bytes).is_err(), "{what}");
    }
}

// ---- against a server on the loopback interface, through the real libcurl ----

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

/// One connection's server: it reads the request, answers the upgrade with `first` right behind
/// the response head, and hands the connection to `then`.
fn serve(cert: Option<Arc<TestCert>>, first: Vec<u8>, then: impl FnOnce(&mut dyn Stream) + Send + 'static) -> (u16, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let talk = move |stream: &mut dyn Stream| {
        let mut request = Vec::new();
        let mut byte = [0u8; 1];
        while find(&request, b"\r\n\r\n").is_none() {
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        let request = String::from_utf8(request).unwrap();
        let key = request.lines().find_map(|l| l.strip_prefix("Sec-WebSocket-Key: ")).unwrap();
        let mut answer = format!("HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept_of(key)).into_bytes();
        answer.extend(first);
        stream.write_all(&answer).unwrap();
        stream.flush().unwrap();
        then(stream);
        request
    };
    let server = std::thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        let Some(cert) = cert else { return talk(&mut tcp) };
        let mut config = (*loopback_pms::tls_config(&cert)).clone();
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(Arc::new(config)).unwrap(), tcp);
        let request = talk(&mut tls);
        assert_ne!(tls.conn.alpn_protocol(), Some(&b"h2"[..]), "the upgrade exists in HTTP/1.1 only");
        request
    });
    (port, server)
}

fn unmasked(stream: &mut dyn Stream) -> (u8, Vec<u8>) {
    let mut head = [0u8; 6];
    stream.read_exact(&mut head).unwrap();
    assert_eq!(head[1] & 0x80, 0x80, "a client's frames are masked");
    let mut payload = vec![0u8; usize::from(head[1] & 0x7F)];
    stream.read_exact(&mut payload).unwrap();
    payload.iter_mut().zip(head[2..].iter().cycle()).for_each(|(b, m)| *b ^= m);
    (head[0] & 0x0F, payload)
}

fn soon() -> Option<Instant> {
    Some(Instant::now() + Duration::from_secs(10))
}

/// The same conversation over plain http and over TLS.
#[test]
fn a_conversation_with_a_real_server() {
    let _serial = nj_base::testlock::serial();
    if !curl_ready() { return; }
    let cert = Arc::new(mint_cert(&["127.0.0.1"]));
    let _ca = TestCaGuard::install(&cert.pem, "ws");
    for tls in [false, true] {
        let mut first = served(Opcode::Text, true, b"behind the head");
        first.extend(served(Opcode::Ping, true, b"p"));
        let (port, server) = serve(tls.then(|| Arc::clone(&cert)), first, |stream| {
            assert_eq!(unmasked(stream), (Opcode::Pong as u8, b"p".to_vec()));
            assert_eq!(unmasked(stream), (Opcode::Text as u8, b"KeepAlive".to_vec()));
            stream.write_all(&served(Opcode::Text, true, "y".repeat(100_000).as_bytes())).unwrap();
            stream.write_all(&served(Opcode::Close, true, &NORMAL_CLOSURE)).unwrap();
            stream.flush().unwrap();
            assert_eq!(unmasked(stream), (Opcode::Close as u8, NORMAL_CLOSURE.to_vec()));
        });
        let (_ours, stop) = UnixStream::pair().unwrap();
        let scheme = if tls { "https" } else { "http" };
        let mut socket = WebSocket::connect(&format!("{scheme}://127.0.0.1:{port}/socket"), &["Authorization: sample".into()], &stop).unwrap();
        assert_eq!(socket.next(soon(), &stop), Ok(Event::Text("behind the head".into())), "{scheme}");
        assert_eq!(socket.next(Some(Instant::now() + Duration::from_millis(50)), &stop), Ok(Event::Late), "{scheme}");
        socket.send_text("KeepAlive").unwrap();
        assert_eq!(socket.next(soon(), &stop), Ok(Event::Text("y".repeat(100_000))), "{scheme}");
        assert_eq!(socket.next(soon(), &stop), Err("the server closed the connection".into()), "{scheme}");
        let request = server.join().unwrap();
        assert!(request.starts_with("GET /socket HTTP/1.1\r\n") && request.contains("\r\nAuthorization: sample\r\n"), "{request}");
    }
}

#[test]
fn dropping_the_other_end_wakes_a_waiting_client_and_closes_the_connection() {
    let _serial = nj_base::testlock::serial();
    if !curl_ready() { return; }
    let (port, server) = serve(None, Vec::new(), |stream| {
        assert_eq!(unmasked(stream), (Opcode::Close as u8, NORMAL_CLOSURE.to_vec()));
        assert_eq!(stream.read(&mut [0u8; 1]).unwrap(), 0, "hung up");
    });
    let (ours, stop) = UnixStream::pair().unwrap();
    let mut socket = WebSocket::connect(&format!("http://127.0.0.1:{port}/socket"), &[], &stop).unwrap();
    let waiting = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        drop(ours);
    });
    assert_eq!(socket.next(None, &stop), Ok(Event::Stopped));
    waiting.join().unwrap();
    socket.close();
    server.join().unwrap();

    // dropped while it was connecting: the server gets no request
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (ours, stop) = UnixStream::pair().unwrap();
    drop(ours);
    let url = format!("http://{}/socket", listener.local_addr().unwrap());
    assert_eq!(WebSocket::connect(&url, &[], &stop).err().as_deref(), Some("stopped"));
    assert_eq!(listener.accept().unwrap().0.read(&mut [0u8; 1]).unwrap(), 0);
}

#[test]
fn a_connection_that_is_lost_or_refused_is_an_error() {
    let _serial = nj_base::testlock::serial();
    if !curl_ready() { return; }
    let (_ours, stop) = UnixStream::pair().unwrap();
    assert!(WebSocket::connect(&format!("http://127.0.0.1:{}/socket", dead_port()), &[], &stop).is_err());
    // a certificate nobody vouches for
    let untrusted = spawn_dual_protocol(Arc::new(mint_cert(&["127.0.0.1"])), Vec::new());
    assert!(WebSocket::connect(&format!("https://127.0.0.1:{untrusted}/socket"), &[], &stop).is_err());
    // an ordinary web server
    let plain = spawn_plain_only(b"{}".to_vec());
    assert_eq!(WebSocket::connect(&format!("http://127.0.0.1:{plain}/socket"), &[], &stop).err().as_deref(),
        Some("the server answered 200 instead of switching protocols"));
    let (port, server) = serve(None, Vec::new(), |_| {});
    let mut socket = WebSocket::connect(&format!("http://127.0.0.1:{port}/socket"), &[], &stop).unwrap();
    server.join().unwrap();
    assert_eq!(socket.next(soon(), &stop), Err("the connection was lost".into()));
}
