//! **Whether the television can be controlled from another Jellyfin client right now**: one
//! connection to the signed-in server (`jf::remote_control`), kept while it should be there.
//!
//! One rule decides, every frame: what should be connected ([`Target`], which the caller leaves
//! out while the viewer has it off or the app is not on screen) is compared with what is.
//! Any difference closes the connection, and a target there still is gets a new one. Turning it
//! off, signing out, changing the user or the server, withdrawing the permission to connect
//! without encryption and leaving the screen are all that one comparison, and so is coming back.
//!
//! A connection that ends by itself, by a clean close too, is opened again after a pause that
//! doubles from [`FIRST_PAUSE_MS`] to [`LONGEST_PAUSE_MS`], as Jellyfin's own client library grows
//! its own. A server says goodbye when it restarts, and a client that takes that for the end is
//! gone from the others' lists until its next start.
//!
//! A title to play comes as an id, and what the player needs to know of it is asked of the server
//! first ([`RemoteControl::look_up`]), as the signed-in user: that is also what refuses a title this
//! user may not see.
//!
//! [`Machine`] is pure: it reads no clock, starts nothing and holds no channel.
use crate::catalog::ServerId;
use crate::catalog_fetch::PmsMovie;
use crate::jf::remote_control::{Command, Play, LIVE_CHANNEL};
use crate::metadata::TrackChoice;
use nj_base::eventlog::log;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};

#[cfg_attr(any(feature = "hostsim", test, not(target_arch = "arm")), allow(dead_code))] // Its `main` is the television's alone.
pub(crate) mod closed;
pub(crate) mod door;

const FIRST_PAUSE_MS: u32 = 2_000;
/// The longest pause. A connection that lived this long starts over at the first one.
const LONGEST_PAUSE_MS: u32 = 60_000;

/// One sign-in at one server. Both numbers are the registry's own (`catalog::Client`) and never
/// come back: one moves with the server's address, the other with the token, which is also what the
/// device id belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    server: ServerId,
    address: u32,
    token: u32,
}

impl Target {
    /// The sign-in in use, if its token may be sent to its server now.
    pub(crate) fn current() -> Option<Self> {
        let client = crate::catalog::client_opt()?;
        (!client.current_token().is_empty() && crate::catalog::grant::credential_allowed(client.origin())).then(|| Self::of(client))
    }

    fn of(client: &crate::catalog::Client) -> Self {
        Self { server: client.id(), address: client.instance_gen(), token: client.token_gen() }
    }

    fn client(self) -> Option<&'static crate::catalog::Client> {
        crate::catalog::client_for(self.server).filter(|client| Self::of(client) == self)
    }
}

/// How long to wait before the next connection, after one that ended by itself.
#[derive(Default)]
struct Pauses {
    last: u32,
}

impl Pauses {
    /// The pause after a connection that lived for `lived` ms, one that could not be made included.
    fn after(&mut self, lived: u32) -> u32 {
        self.last = if lived >= LONGEST_PAUSE_MS { FIRST_PAUSE_MS } else { (self.last * 2).clamp(FIRST_PAUSE_MS, LONGEST_PAUSE_MS) };
        self.last
    }
}

/// Why there is no connection, logged once: a server that stays away ends every attempt alike.
#[derive(Default)]
struct Told {
    last: String,
    /// The line comes from the program that stays while the app is closed: both write one log.
    app_closed: bool,
}

impl Told {
    fn log(&self, what: &str) {
        log(&format!("remote control{}: {what}", if self.app_closed { " (app closed)" } else { "" }));
    }

    fn connected(&mut self) {
        self.log("connected");
        self.last.clear();
    }

    fn ended(&mut self, why: String) {
        if self.last != why {
            self.log(&format!("not connected: {why}"));
            self.last = why;
        }
    }
}

#[derive(Default)]
struct Machine {
    target: Option<Target>,
    /// Since when `target` has been connected, or being connected.
    since: u32,
    pauses: Pauses,
    /// The end of the pause, while there is one.
    again_at: Option<u32>,
}

/// `a` is at or after `b`, on the app's wrapping millisecond clock.
fn reached(a: u32, b: u32) -> bool {
    a.wrapping_sub(b) < 0x8000_0000
}

impl Machine {
    /// One frame: what is to be connected from now on.
    fn tick(&mut self, now: u32, wanted: Option<Target>) -> Option<Target> {
        if self.target != wanted {
            *self = Self { target: wanted, since: now, ..Self::default() };
        }
        if let Some(at) = self.again_at {
            if !reached(now, at) {
                return None;
            }
            self.again_at = None;
            self.since = now;
        }
        self.target
    }

    /// The connection ended by itself, or could not be made.
    fn ended(&mut self, now: u32) {
        self.again_at = Some(now.wrapping_add(self.pauses.after(now.wrapping_sub(self.since))));
    }
}

enum News {
    Connected,
    Command(Command),
    Ended(String),
}

/// One connection, held by a worker of its own. Dropping it closes the connection.
struct Link {
    target: Target,
    /// The server lists the television.
    up: bool,
    news: Receiver<News>,
    _open: UnixStream,
}

impl Link {
    fn open(target: Target) -> Option<Self> {
        let (open, stop) = UnixStream::pair().ok()?;
        let (tx, news) = std::sync::mpsc::channel();
        nj_base::task::spawn_small("remote control", move || hold(target, &stop, &tx)).then_some(Self { target, up: false, news, _open: open })
    }
}

fn hold(target: Target, stop: &UnixStream, tx: &Sender<News>) {
    let say = |news| {
        let _ = tx.send(news);
        nj_machine::idle::invalidate();
    };
    let held = target.client().ok_or_else(|| "the sign-in changed".to_owned())
        .and_then(|client| crate::jf::remote_control::serve(client, stop, || say(News::Connected), |command| say(News::Command(command))));
    if let Err(why) = held {
        say(News::Ended(why));
    }
}

/// A title another client chose, as the player takes it.
pub(crate) struct Chosen {
    pub(crate) movie: PmsMovie,
    pub(crate) start_ns: i64,
    pub(crate) tracks: Option<TrackChoice>,
}

fn chosen(target: Target, play: &Play) -> Result<Chosen, String> {
    let client = target.client().ok_or("the sign-in changed")?;
    let mut item = crate::jf::remote_control::item(client, play)?;
    // A row plays its first version.
    if let Some(at) = play.version.as_ref().and_then(|id| item.media_sources.iter().position(|s| crate::jf::ids::normalize(&s.id) == *id)) {
        item.media_sources.swap(0, at);
    }
    Ok(Chosen {
        movie: crate::catalog_fetch::jf_row::row(&item, client.id(), 0),
        start_ns: if item.kind == LIVE_CHANNEL { 0 } else { play.start_ns },
        tracks: (play.audio.is_some() || play.subtitle.is_some()).then_some(TrackChoice { audio: play.audio, subtitle: play.subtitle }),
    })
}

/// The machine and the connection it asks for.
#[derive(Default)]
pub(crate) struct RemoteControl {
    machine: Machine,
    link: Option<Link>,
    door: door::Door,
    told: Told,
    /// The title being looked up, for the sign-in it was chosen under.
    look_up: Option<(Target, Receiver<Result<Chosen, String>>)>,
}

impl RemoteControl {
    /// Ask the server about the title another client wants played, in place of one still asked
    /// about: the last choice counts.
    pub(crate) fn look_up(&mut self, play: Play) {
        let Some(target) = Target::current() else { return };
        let (tx, answer) = std::sync::mpsc::channel();
        // A thread that could not be had drops `tx`, and that is the answer then.
        let _ = nj_base::task::spawn_small("remote play", move || {
            let _ = tx.send(chosen(target, &play));
            nj_machine::idle::invalidate();
        });
        self.look_up = Some((target, answer));
    }

    /// The title is not wanted any more.
    pub(crate) fn drop_look_up(&mut self) {
        self.look_up = None;
    }

    #[cfg(all(test, feature = "hostsim"))]
    pub(crate) fn is_looking_up(&self) -> bool {
        self.look_up.is_some()
    }

    /// Has the title been looked up, with the answer still to be taken?
    #[cfg(all(test, feature = "hostsim"))]
    pub(crate) fn has_answer(&mut self) -> bool {
        let Some((_, answer)) = &mut self.look_up else { return false };
        let Ok(found) = answer.try_recv() else { return false };
        let (tx, again) = std::sync::mpsc::channel();
        let _ = tx.send(found);
        *answer = again;
        true
    }

    /// The answer to [`Self::look_up`], once.
    pub(crate) fn looked_up(&mut self) -> Option<Result<Chosen, String>> {
        let answer = match self.look_up.as_ref()?.1.try_recv() {
            Err(TryRecvError::Empty) => return None,
            answer => answer.unwrap_or_else(|_| Err("the worker is gone".into())),
        };
        self.look_up = None;
        Some(answer)
    }

    /// One frame, on the main thread. Never blocks. Returns what other clients asked for.
    /// `stays_closed`: the program that holds the connection while the app is closed is to stay.
    pub(crate) fn tick(&mut self, now: u32, wanted: Option<Target>, stays_closed: bool, on_screen: bool) -> Vec<Command> {
        let mut commands = Vec::new();
        for line in self.door.tick(stays_closed, on_screen, &mut self.link) {
            let closed::Line::Title { user, play } = line else { continue };
            if crate::jf::store::current().is_some_and(|current| crate::jf::ids::normalize(&current.user_id) == user) {
                commands.push(Command::Play(play));
            } else {
                log("remote control: a title for another user is dropped");
            }
        }
        if wanted.is_none() {
            self.told = Told::default();
        }
        if self.look_up.as_ref().is_some_and(|(target, _)| Some(*target) != wanted) {
            self.look_up = None;
        }
        let target = self.machine.tick(now, wanted);
        if self.link.as_ref().map(|link| link.target) != target {
            self.link = None;
            if let Some(target) = target {
                self.link = Link::open(target);
                if self.link.is_none() {
                    self.machine.ended(now);
                }
            }
        }
        while let Some(link) = &mut self.link {
            let why = match link.news.try_recv() {
                Ok(News::Connected) => {
                    link.up = true;
                    self.told.connected();
                    continue;
                }
                Ok(News::Command(command)) => {
                    commands.push(command);
                    continue;
                }
                Ok(News::Ended(why)) => why,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => "the worker is gone".into(),
            };
            self.told.ended(why);
            self.link = None;
            self.machine.ended(now);
        }
        commands
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{grant, register_for_test, reset_servers_for_test, revoke_all, set_current, Origin};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    fn target(token: u32) -> Option<Target> {
        Some(Target { server: ServerId::from_raw(0), address: 1, token })
    }

    #[test]
    fn it_connects_at_once_and_stays() {
        let mut m = Machine::default();
        assert_eq!(m.tick(5, None), None, "nothing to connect to");
        assert_eq!(m.tick(6, target(1)), target(1));
        assert_eq!(m.tick(600_000, target(1)), target(1));
        assert_eq!(m.tick(600_016, None), None, "switched off, signed out, off the screen or no longer allowed");
    }

    #[test]
    fn another_sign_in_replaces_the_connection_without_a_pause() {
        let mut m = Machine::default();
        assert_eq!(m.tick(0, target(1)), target(1));
        m.ended(10);
        assert_eq!(m.tick(16, target(1)), None);
        assert_eq!(m.tick(32, target(2)), target(2));
    }

    #[test]
    fn the_pause_grows_to_its_limit() {
        let mut m = Machine::default();
        let mut now = u32::MAX - 20_000; // across the clock's wrap
        assert_eq!(m.tick(now, target(1)), target(1));
        for pause in [2_000u32, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000] {
            m.ended(now);
            assert_eq!(m.tick(now.wrapping_add(pause - 1), target(1)), None, "{pause}");
            now = now.wrapping_add(pause);
            assert_eq!(m.tick(now, target(1)), target(1), "{pause}");
        }
    }

    #[test]
    fn a_connection_that_lasted_starts_over_at_the_first_pause() {
        let mut m = Machine::default();
        let _ = m.tick(0, target(1));
        m.ended(0);
        let _ = m.tick(2_000, target(1));
        m.ended(2_000);
        let _ = m.tick(6_000, target(1));
        m.ended(6_000 + LONGEST_PAUSE_MS);
        assert_eq!(m.tick(6_000 + LONGEST_PAUSE_MS + FIRST_PAUSE_MS, target(1)), target(1));
    }

    #[test]
    fn a_return_to_the_screen_does_not_wait_out_the_pause() {
        let mut m = Machine::default();
        let _ = m.tick(0, target(1));
        for now in [0, 2_000, 6_000, 14_000] {
            m.ended(now);
        }
        assert_eq!(m.tick(14_016, target(1)), None);
        assert_eq!(m.tick(14_032, None), None);
        assert_eq!(m.tick(14_048, target(1)), target(1));
    }

    /// The request's head, and its body read and dropped.
    pub(super) fn request(stream: &TcpStream) -> String {
        let mut reader = BufReader::new(stream);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut head).unwrap(), 0, "{head}");
        }
        let body = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).map_or(0, |n| n.parse().unwrap());
        reader.read_exact(&mut vec![0; body]).unwrap();
        head
    }

    /// Accept a registration and answer it.
    pub(super) fn registered(server: &TcpListener, status: &str) {
        let (mut post, _) = server.accept().unwrap();
        let head = request(&post);
        assert!(head.starts_with("POST /Sessions/Capabilities/Full HTTP/1.1\r\n"), "{head}");
        write!(post, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    }

    /// Accept a client's socket and its registration; answers the socket.
    pub(super) fn listed(server: &TcpListener) -> TcpStream {
        let (mut socket, _) = server.accept().unwrap();
        let head = request(&socket);
        assert!(head.starts_with("GET /socket HTTP/1.1\r\n") && head.contains("Token=\"sample\""), "{head}");
        let key = head.lines().find_map(|l| l.strip_prefix("Sec-WebSocket-Key: ")).unwrap();
        write!(socket, "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {}\r\n\r\n", nj_net::net::ws::accept_of(key)).unwrap();
        registered(server, "204 No Content");
        socket
    }

    /// While nothing else happens on the connection, the registration is said again and again, and
    /// a server that does not take one is no longer connected to.
    #[test]
    fn the_registration_is_repeated_while_the_connection_stands() {
        let _serial = nj_base::testlock::serial();
        if !nj_net::net::curl_ready() { return; }
        reset_servers_for_test();
        grant::reset_for_test();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = Origin::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        crate::jf::seat::register(&origin);
        let id = register_for_test("server", "127.0.0.1", i32::from(listener.local_addr().unwrap().port()), "sample", "client");
        let server = std::thread::spawn(move || {
            let mut socket = listed(&listener);
            registered(&listener, "204 No Content");
            registered(&listener, "503 Service Unavailable");
            let mut rest = Vec::new();
            socket.read_to_end(&mut rest).unwrap();
            assert!(rest.is_empty(), "nothing was sent here meanwhile");
        });
        let (_open, stop) = UnixStream::pair().unwrap();
        let held = crate::jf::remote_control::serve_registering(Duration::from_millis(20), crate::catalog::client_for(id).unwrap(), &stop, || {}, |_| {});
        assert_eq!(held, Err("the server did not take the registration".into()));
        server.join().unwrap();
        crate::jf::seat::forget(&origin);
        reset_servers_for_test();
    }

    pub(super) fn say(socket: &mut TcpStream, text: &str) {
        socket.write_all(&[0x81, text.len() as u8]).unwrap();
        socket.write_all(text.as_bytes()).unwrap();
    }

    /// The server's own word on an item decides. The version that was named is the one that plays,
    /// with the tracks named for it, a channel starts live, and what is no video, or not to be had
    /// by this user, is refused.
    #[test]
    fn a_chosen_title_is_what_the_server_says_it_is() {
        const VERSION: &str = "000000000000000000000000000000b2";
        let _serial = nj_base::testlock::serial();
        if !nj_net::net::curl_ready() { return; }
        reset_servers_for_test();
        grant::reset_for_test();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = Origin::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        crate::jf::seat::register_with(&origin, crate::jf::seat::Seat { user_id: "member".into(), ..Default::default() });
        set_current(register_for_test("server", "127.0.0.1", i32::from(listener.local_addr().unwrap().port()), "sample", "client"));
        let items = [
            (200, format!(r#""Type":"Movie","MediaType":"Video","MediaSources":[{{"Id":"a1","Container":"mkv"}},{{"Id":"{VERSION}","Container":"mp4"}}]"#)),
            (200, r#""Type":"Episode","MediaType":"Video""#.into()),
            (200, r#""Type":"TvChannel","MediaType":"Video""#.into()),
            (200, r#""Type":"Series","MediaType":"Unknown","IsFolder":true"#.into()),
            (200, r#""Type":"Audio","MediaType":"Audio","MediaSources":[{"Id":"a1"}]"#.into()),
            (404, String::new()),
        ];
        let answers = items.clone();
        let server = std::thread::spawn(move || for (status, item) in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let head = request(&stream);
            assert!(head.starts_with("GET /Items/000000000000000000000000000000a1?userId=member "), "{head}");
            let body = if status == 200 { format!(r#"{{"Id":"000000000000000000000000000000a1","Name":"A film",{item}}}"#) } else { String::new() };
            write!(stream, "HTTP/1.1 {status} -\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let play = Play {
            item: "000000000000000000000000000000a1".into(),
            start_ns: 5, version: Some(VERSION.into()), audio: Some(3), subtitle: Some(0),
        };
        let answers: Vec<_> = items.iter().map(|_| chosen(Target::current().unwrap(), &play)
            .map(|c| (c.movie.kind, c.movie.part, c.start_ns, c.tracks))).collect();
        server.join().unwrap();
        let tracks = Some(TrackChoice { audio: Some(3), subtitle: Some(0) });
        assert_eq!(answers, [
            Ok((0, format!("/Videos/000000000000000000000000000000a1/stream.mp4?static=true&MediaSourceId={VERSION}"), 5, tracks)),
            Ok((3, String::new(), 5, tracks)),
            Ok((crate::catalog_fetch::KIND_CHANNEL, "/LiveTv/Channels/000000000000000000000000000000a1".into(), 0, tracks)),
            Err("it is nothing this app plays".into()),
            Err("it is nothing this app plays".into()),
            Err("the server answered 404 for the item".into()),
        ]);
        crate::jf::seat::forget(&origin);
        reset_servers_for_test();
    }

    /// Through the registry, libcurl and a loopback server: the commands that arrive, a clean close
    /// that is followed by another connection, and the end when nothing is wanted any more.
    #[test]
    fn a_server_that_says_goodbye_is_connected_to_again_and_none_when_none_is_wanted() {
        let _serial = nj_base::testlock::serial();
        if !nj_net::net::curl_ready() { return; }
        reset_servers_for_test();
        grant::reset_for_test();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = Origin::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        crate::jf::seat::register(&origin);
        let port = i32::from(listener.local_addr().unwrap().port());
        set_current(register_for_test("server", "127.0.0.1", port, "sample", "client"));
        let server = std::thread::spawn(move || {
            let mut socket = listed(&listener);
            say(&mut socket, r#"{"Data":60,"MessageType":"ForceKeepAlive"}"#);
            let mut head = [0u8; 2];
            socket.read_exact(&mut head).unwrap();
            assert_eq!(head[0], 0x81, "the sign of life");
            say(&mut socket, r#"{"Data":{"Command":"Pause"},"MessageType":"Playstate"}"#);
            socket.write_all(&[0x88, 0]).unwrap(); // goodbye
            let mut socket = listed(&listener);
            say(&mut socket, r#"{"Data":{"Command":"Stop"},"MessageType":"Playstate"}"#);
            let mut rest = Vec::new();
            socket.read_to_end(&mut rest).unwrap();
            assert_eq!(rest.first(), Some(&0x88), "the client's own goodbye");
        });

        let mut control = RemoteControl::default();
        let wanted = Target::current();
        assert!(wanted.is_some());
        // The pause is on the caller's clock, which runs a hundred times as fast here.
        let mut clock = 0;
        let mut await_command = |control: &mut RemoteControl| loop {
            clock += 100;
            assert!(clock < 2_000_000, "no command came within 20 s");
            if let Some(command) = control.tick(clock, wanted, false, true).pop() { return command; }
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(await_command(&mut control), Command::Pause);
        assert_eq!(await_command(&mut control), Command::Stop);
        assert!(control.link.is_some());
        assert!(control.tick(0, None, false, true).is_empty() && control.link.is_none());
        server.join().unwrap();

        // the same address with another token is another sign-in
        register_for_test("server", "127.0.0.1", port, "second", "client");
        assert!(Target::current().is_some_and(|now| Some(now) != wanted));
        revoke_all();
        assert_eq!(Target::current(), None);
        crate::jf::seat::forget(&origin);
        reset_servers_for_test();
    }
}
