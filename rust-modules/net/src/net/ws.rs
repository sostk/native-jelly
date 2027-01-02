//! A small WebSocket client (RFC 6455) over the machine's own libcurl.
//!
//! libcurl speaks WebSocket itself only from 7.86 on, which among the televisions this app runs on
//! is webOS 11 alone. What all of them have is `CURLOPT_CONNECT_ONLY` with `curl_easy_send` and
//! `curl_easy_recv`: libcurl opens the connection, TLS and certificate check included, and hands
//! the bytes over. So plain http and https are one way here, and this module adds the handshake and
//! the framing.
//!
//! The rules follow the RFC as the established clients read it: curl's own `lib/ws.c` (one decoder
//! fed by whatever arrived, control frames answered between the fragments of a message) and
//! Python's `websocket-client` (the `Sec-WebSocket-Accept` check, which curl leaves out). No
//! extension and no subprotocol is offered, so none is accepted. Text is the only kind of message
//! handed on.
//!
//! Every call blocks and belongs on a worker. When the other end of the `stop` pair is dropped,
//! [`WebSocket::next`] ends at once and [`WebSocket::connect`] before it sends anything more.
//!
//! A failure is a `String` for the event log. It never holds a URL, a header or what was received.
use super::*;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

// A table of its own, for the reason `curlio`'s is: a table loads whole or not at all, and a
// library without these two must not cost the app its HTTPS requests. Both have been in libcurl
// since 7.18.2.
nj_base::dynlib! {
    /// The two calls that move bytes over a [`CURLOPT_CONNECT_ONLY`] connection.
    curlraw: ["libcurl.so.4", "libcurl.so.5", "libcurl.4.dylib"] {
    fn curl_easy_send(handle: *mut CURL, buffer: *const c_void, len: usize, sent: *mut usize) -> c_int;
    fn curl_easy_recv(handle: *mut CURL, buffer: *mut c_void, len: usize, received: *mut usize) -> c_int;
}}

/// `CURLOPT_CONNECT_ONLY` (LONG + 141), libcurl 7.15.2+: `perform` connects and returns.
const CURLOPT_CONNECT_ONLY: c_int = 141;
/// `CURLOPT_HTTP_VERSION` (LONG + 84). Set to 1.1, or a server that offers HTTP/2 during the TLS
/// handshake would be spoken to in the wrong protocol: the upgrade exists in HTTP/1.1 only.
const CURLOPT_HTTP_VERSION: c_int = 84;
const CURL_HTTP_VERSION_1_1: c_long = 2;
/// `CURLINFO_LASTSOCKET` (LONG + 29): the connection's descriptor. Its successor,
/// `CURLINFO_ACTIVESOCKET`, differs only where a socket does not fit a `long`, which is 64-bit
/// Windows.
const CURLINFO_LASTSOCKET: c_int = 0x20_0000 + 29;
const CURLE_OK: c_int = 0;
/// Nothing to read, or no room to write, right now.
const CURLE_AGAIN: c_int = 81;

const CONNECT_TIMEOUT_S: c_long = 8;
/// How long the server may take to answer the handshake, and a full send buffer to drain.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// The response head may not grow past this.
const MAX_HEAD: usize = 16 * 1024;
/// The longest message taken. A Jellyfin server announces a library scan with the ids of everything
/// it touched, about 35 bytes each, so this is room for some 200,000 of them.
const MAX_MESSAGE: usize = 8 * 1024 * 1024;

/// What [`WebSocket::next`] came back with.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Text(String),
    /// The time given ran out.
    Late,
    /// The other end of the `stop` pair was dropped.
    Stopped,
}

/// An open connection.
pub struct WebSocket {
    easy: Easy,
    fd: c_int,
    inbound: Inbound,
}

impl WebSocket {
    /// Connect to `url` (an `http://` or `https://` address) and upgrade, with `headers` (full
    /// `"Name: value"` lines) in the request. Certificates are checked as for every other request.
    pub fn connect(url: &str, headers: &[String], stop: &UnixStream) -> Result<WebSocket, String> {
        let _block = nj_base::task::assert_may_block(const { &nj_base::task::BlockingLabel::new("websocket connect") });
        if !available() || !raw_ready() {
            return Err("this libcurl cannot open one".into());
        }
        let tls = url.starts_with("https://");
        // An old OpenSSL without its locks serves one request at a time (`CURL_FALLBACK_SERIAL`),
        // and a connection that stays open would be a second one for hours.
        if tls && !threaded_tls_ready() {
            return Err("this television's TLS library allows one connection at a time".into());
        }
        if refuse_name(origin::url_host(url), CONNECT_TIMEOUT_S) {
            return Err("no resolver".into());
        }
        let key = nj_base::b64::encode(&random::<16>()?);
        let request = request_head(url, &key, headers).ok_or("not an http address")?;
        let easy = open(url)?;
        let mut fd: c_long = -1;
        if unsafe { curl_easy_getinfo_long(easy.0, CURLINFO_LASTSOCKET, &mut fd) } != CURLE_OK || fd < 0 {
            return Err("libcurl named no socket".into());
        }
        let mut socket = WebSocket { easy, fd: fd as c_int, inbound: Inbound::default() };
        let until = Instant::now() + ANSWER_TIMEOUT;
        still_wanted(stop)?;
        socket.send_all(request.as_bytes())?;
        loop {
            still_wanted(stop)?;
            if let Some(end) = find(&socket.inbound.bytes, b"\r\n\r\n") {
                let head: Vec<u8> = socket.inbound.bytes.drain(..end + 4).collect();
                accepted(&head, &key)?;
                return Ok(socket);
            }
            if socket.inbound.bytes.len() > MAX_HEAD {
                return Err("the answer to the upgrade is not a response head".into());
            }
            if !socket.receive()? {
                match socket.wait(libc::POLLIN, Some(until), Some(stop)) {
                    Woke::Ready => {}
                    Woke::Late => return Err("no answer to the upgrade".into()),
                    Woke::Stopped => {}
                }
            }
        }
    }

    /// The next text message, waiting for it until `until`. Pings are answered here. The other
    /// side's close, a clean one too, is an `Err`: this connection is over.
    pub fn next(&mut self, until: Option<Instant>, stop: &UnixStream) -> Result<Event, String> {
        loop {
            match self.inbound.next()? {
                Some(Message::Text(text)) => return Ok(Event::Text(text)),
                Some(Message::Ping(payload)) => self.send(Opcode::Pong, &payload)?,
                Some(Message::Close) => {
                    let _ = self.send(Opcode::Close, &NORMAL_CLOSURE);
                    return Err("the server closed the connection".into());
                }
                Some(Message::Other) => {}
                // Everything that has arrived is read before the wait: with TLS some of it may be
                // in the library already, where `poll` does not see it.
                None if self.receive()? => {}
                None => match self.wait(libc::POLLIN, until, Some(stop)) {
                    Woke::Ready => {}
                    Woke::Late => return Ok(Event::Late),
                    Woke::Stopped => return Ok(Event::Stopped),
                },
            }
        }
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send(Opcode::Text, text.as_bytes())
    }

    /// Say goodbye and hang up, without waiting for the other side's own close.
    pub fn close(mut self) {
        let _ = self.send(Opcode::Close, &NORMAL_CLOSURE);
    }

    fn send(&mut self, opcode: Opcode, payload: &[u8]) -> Result<(), String> {
        let bytes = frame(opcode, payload, random()?);
        self.send_all(&bytes)
    }

    fn send_all(&mut self, mut bytes: &[u8]) -> Result<(), String> {
        let until = Instant::now() + ANSWER_TIMEOUT;
        while !bytes.is_empty() {
            let mut sent = 0usize;
            let rc = unsafe { curl_easy_send(self.easy.0, bytes.as_ptr() as *const c_void, bytes.len(), &mut sent) };
            match rc {
                CURLE_OK if sent > 0 => bytes = &bytes[sent.min(bytes.len())..],
                CURLE_OK | CURLE_AGAIN if matches!(self.wait(libc::POLLOUT, Some(until), None), Woke::Ready) => {}
                CURLE_OK | CURLE_AGAIN => return Err("the connection takes no more data".into()),
                rc => return Err(format!("sending failed (curl {rc})")),
            }
        }
        Ok(())
    }

    /// Take what has arrived into the decoder. `false`: nothing more right now.
    fn receive(&mut self) -> Result<bool, String> {
        let mut buffer = [0u8; 8 * 1024];
        let mut received = 0usize;
        let rc = unsafe { curl_easy_recv(self.easy.0, buffer.as_mut_ptr() as *mut c_void, buffer.len(), &mut received) };
        match rc {
            CURLE_OK if received == 0 => Err("the connection was lost".into()),
            CURLE_OK => {
                self.inbound.bytes.extend_from_slice(&buffer[..received.min(buffer.len())]);
                Ok(true)
            }
            CURLE_AGAIN => Ok(false),
            rc => Err(format!("receiving failed (curl {rc})")),
        }
    }

    fn wait(&self, events: i16, until: Option<Instant>, stop: Option<&UnixStream>) -> Woke {
        loop {
            let left = match until.map(|at| at.saturating_duration_since(Instant::now())) {
                None => -1,
                Some(left) if left.is_zero() => return Woke::Late,
                // rounded up, so that the last millisecond does not spin
                Some(left) => c_int::try_from(left.as_millis() + 1).unwrap_or(c_int::MAX),
            };
            // `poll` skips an entry with a negative descriptor
            let mut fds = [
                libc::pollfd { fd: stop.map_or(-1, |s| s.as_raw_fd()), events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: self.fd, events, revents: 0 },
            ];
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, left) };
            if fds[0].revents != 0 {
                return Woke::Stopped;
            }
            // An error is reported by the read or write that follows.
            if ready > 0 {
                return Woke::Ready;
            }
        }
    }
}

enum Woke {
    Ready,
    Late,
    Stopped,
}

/// Asked before each step that sends something: getting there can take seconds, in which whoever
/// wanted the connection may have dropped the other end of `stop`.
pub fn still_wanted(stop: &UnixStream) -> Result<(), String> {
    let mut fd = libc::pollfd { fd: stop.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    match unsafe { libc::poll(&mut fd, 1, 0) } {
        1 => Err("stopped".into()),
        _ => Ok(()),
    }
}

fn raw_ready() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| curlraw::load(None).ok())
}

/// The connected handle.
fn open(url: &str) -> Result<Easy, String> {
    let url_c = CString::new(url).map_err(|_| "the address holds a NUL")?;
    unsafe {
        let easy = Easy(curl_easy_init());
        if easy.0.is_null() {
            return Err("libcurl gave no handle".into());
        }
        // Each of these decides whom the connection reaches or what is spoken on it, so one that
        // is refused ends the attempt.
        let required = [
            (CURLOPT_PROTOCOLS, CURLPROTO_HTTP | CURLPROTO_HTTPS),
            (CURLOPT_SSL_VERIFYPEER, 1),
            (CURLOPT_SSL_VERIFYHOST, 2),
            (CURLOPT_HTTP_VERSION, CURL_HTTP_VERSION_1_1),
            (CURLOPT_CONNECT_ONLY, 1),
        ];
        for (option, value) in required {
            let rc = curl_easy_setopt_long(easy.0, option, value);
            if rc != CURLE_OK {
                return Err(format!("libcurl refused option {option} (curl {rc})"));
            }
        }
        curl_easy_setopt_ptr(easy.0, CURLOPT_URL, url_c.as_ptr() as *const c_void);
        curl_easy_setopt_long(easy.0, CURLOPT_NOSIGNAL, 1);
        curl_easy_setopt_long(easy.0, CURLOPT_CONNECTTIMEOUT, CONNECT_TIMEOUT_S);
        #[cfg(any(test, feature = "test-support"))]
        if let Some(bundle) = test_ca_bundle::get().and_then(|path| CString::new(path).ok()) {
            // libcurl keeps its own copy of the string
            curl_easy_setopt_ptr(easy.0, CURLOPT_CAINFO, bundle.as_ptr() as *const c_void);
        }
        match curl_easy_perform(easy.0) {
            CURLE_OK => Ok(easy),
            rc => Err(tls_failure_reason(easy.0, rc).unwrap_or_else(|| format!("no connection (curl {rc})"))),
        }
    }
}

/// Unpredictable bytes, which the RFC asks for in the handshake's key and in every frame's mask.
fn random<const N: usize>() -> Result<[u8; N], String> {
    use std::io::Read;
    let mut bytes = [0u8; N];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|_| "no source of random bytes")?;
    Ok(bytes)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ---- the handshake (RFC 6455 section 4) ----

fn request_head(url: &str, key: &str, headers: &[String]) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let path = if path.is_empty() { "/" } else { path };
    // Without the default port (section 4.1), as libcurl writes it for every other https request:
    // a reverse proxy may compare the whole value. `stream.rs`, which writes every other plain
    // request, does name port 80, so this one does too.
    let host = if url.starts_with("https://") { host.strip_suffix(":443").unwrap_or(host) } else { host };
    let mut head = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
    );
    if let Some(agent) = USER_AGENT.get() {
        head.push_str(&format!("User-Agent: {agent}\r\n"));
    }
    for line in headers {
        head.push_str(line);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    Some(head)
}

/// Did the server switch protocols, and is it answering this request?
fn accepted(head: &[u8], key: &str) -> Result<(), String> {
    let head = String::from_utf8_lossy(head);
    let mut lines = head.split("\r\n");
    let status = lines.next().and_then(|line| line.split(' ').nth(1)?.parse::<u16>().ok());
    match status {
        Some(101) => {}
        Some(status) => return Err(format!("the server answered {status} instead of switching protocols")),
        None => return Err("the answer to the upgrade is not a response head".into()),
    }
    let fields: Vec<(&str, &str)> = lines.filter_map(|line| line.split_once(':')).map(|(n, v)| (n.trim(), v.trim())).collect();
    let values = |name: &str| {
        let name = name.to_owned();
        fields.iter().filter(move |(n, _)| n.eq_ignore_ascii_case(&name)).flat_map(|(_, v)| v.split(',')).map(str::trim)
    };
    if !values("Upgrade").any(|v| v.eq_ignore_ascii_case("websocket"))
        || !values("Connection").any(|v| v.eq_ignore_ascii_case("upgrade"))
        || values("Sec-WebSocket-Accept").next() != Some(accept_of(key).as_str())
    {
        return Err("the server switched to something other than a websocket".into());
    }
    if values("Sec-WebSocket-Extensions").chain(values("Sec-WebSocket-Protocol")).any(|v| !v.is_empty()) {
        return Err("the server chose an extension that was not offered".into());
    }
    Ok(())
}

/// What a server answers a request's key with, in `Sec-WebSocket-Accept`.
pub fn accept_of(key: &str) -> String {
    nj_base::b64::encode(&sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()))
}

/// SHA-1 (FIPS 180-4), which the handshake uses to show that the server read the key. It protects
/// nothing.
fn sha1(message: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let mut padded = message.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&(message.len() as u64 * 8).to_be_bytes());
    for block in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (word, bytes) in w.iter_mut().zip(block.chunks_exact(4)) {
            *word = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let next = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*word);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
        }
        for (sum, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *sum = sum.wrapping_add(v);
        }
    }
    let mut out = [0u8; 20];
    for (bytes, word) in out.chunks_exact_mut(4).zip(h) {
        bytes.copy_from_slice(&word.to_be_bytes());
    }
    out
}

// ---- the framing (RFC 6455 section 5) ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Opcode {
    Continuation = 0x0,
    Text = 0x1,
    Binary = 0x2,
    Close = 0x8,
    Ping = 0x9,
    Pong = 0xA,
}

impl Opcode {
    fn of(bits: u8) -> Option<Opcode> {
        [Self::Continuation, Self::Text, Self::Binary, Self::Close, Self::Ping, Self::Pong]
            .into_iter()
            .find(|op| *op as u8 == bits)
    }
}

/// Status 1000, the payload of a close frame that has nothing to complain about.
const NORMAL_CLOSURE: [u8; 2] = 1000u16.to_be_bytes();

/// One whole message as one frame, masked as a client's frames have to be.
fn frame(opcode: Opcode, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | opcode as u8);
    match payload.len() {
        n if n < 126 => out.push(0x80 | n as u8),
        n if n <= 0xFFFF => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    out
}

#[derive(Debug, PartialEq, Eq)]
enum Message {
    Text(String),
    Ping(Vec<u8>),
    Close,
    /// A pong, or a binary message: nothing here sends the one or reads the other.
    Other,
}

/// What has arrived and not been handed on: bytes that are not a whole frame yet, and the fragments
/// of a message that is not whole yet.
#[derive(Default)]
struct Inbound {
    bytes: Vec<u8>,
    fragments: Vec<u8>,
    /// The kind of the message `fragments` belongs to, while one is open.
    open: Option<Opcode>,
}

impl Inbound {
    /// The next whole message, or `None` until more bytes are in. An `Err` is a server that breaks
    /// the protocol; nothing after it can be read.
    fn next(&mut self) -> Result<Option<Message>, String> {
        loop {
            let Some((opcode, last, payload)) = self.frame()? else { return Ok(None) };
            match opcode {
                Opcode::Ping => return Ok(Some(Message::Ping(payload))),
                Opcode::Pong => return Ok(Some(Message::Other)),
                Opcode::Close => return Ok(Some(Message::Close)),
                Opcode::Continuation if self.open.is_none() => return Err(broken("a fragment of no message")),
                Opcode::Text | Opcode::Binary if self.open.is_some() => return Err(broken("a message inside another")),
                Opcode::Continuation => self.fragments.extend_from_slice(&payload),
                Opcode::Text | Opcode::Binary => {
                    self.open = Some(opcode);
                    self.fragments = payload;
                }
            }
            if last {
                let whole = std::mem::take(&mut self.fragments);
                return match self.open.take() {
                    Some(Opcode::Text) => String::from_utf8(whole).map(|text| Some(Message::Text(text))).map_err(|_| broken("text that is not UTF-8")),
                    _ => Ok(Some(Message::Other)),
                };
            }
        }
    }

    fn frame(&mut self) -> Result<Option<(Opcode, bool, Vec<u8>)>, String> {
        let [first, second, ..] = self.bytes[..] else { return Ok(None) };
        let Some(opcode) = Opcode::of(first & 0x0F).filter(|_| first & 0x70 == 0) else {
            return Err(broken("a frame of an unknown kind"));
        };
        let last = first & 0x80 != 0;
        if second & 0x80 != 0 {
            return Err(broken("a masked frame"));
        }
        if opcode as u8 >= Opcode::Close as u8 && (!last || second > 125) {
            return Err(broken("a long or fragmented control frame"));
        }
        let extended = match second {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        let Some(length) = self.bytes.get(2..2 + extended) else { return Ok(None) };
        let length = if extended == 0 { u64::from(second) } else { length.iter().fold(0, |n, b| n << 8 | u64::from(*b)) };
        let Some(length) = usize::try_from(length).ok().filter(|n| *n <= MAX_MESSAGE - self.fragments.len().min(MAX_MESSAGE)) else {
            return Err("the server sent a message longer than this client takes".into());
        };
        let end = 2 + extended + length;
        if self.bytes.len() < end {
            return Ok(None);
        }
        let payload = self.bytes[2 + extended..end].to_vec();
        self.bytes.drain(..end);
        Ok(Some((opcode, last, payload)))
    }
}

fn broken(what: &str) -> String {
    format!("the server broke the websocket protocol: {what}")
}

#[cfg(test)]
#[path = "ws_tests.rs"]
mod tests;
