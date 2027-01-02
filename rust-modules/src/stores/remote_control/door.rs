//! The app's half of what it shares with the program that stays while the app is closed
//! ([`super::closed`]): a connection to that program's socket for as long as the app is on screen and
//! connected to the server itself.
//!
//! The program reads the stored settings whenever the connection begins or ends, so that is all the
//! app has to say. When the program is no longer to stay, by the setting or because the user signs out,
//! it says so from the storage worker, behind the write that the program is to read. When it leaves the
//! screen, it makes sure that there is a program to take over.
use super::closed::Line;
use super::Link;
use nj_base::eventlog::log;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

/// How often, and how far apart, the socket of a program that was just started is tried.
const TRIES: u32 = 100;
const TRY_EVERY: Duration = Duration::from_millis(50);
/// After how many tries it is started once more.
const START_EVERY: u32 = 20;
/// How long the program may take for its first line: it reads the settings first, and for that the
/// storage helper may have to be started.
const ANSWER_WAIT: Duration = Duration::from_secs(20);
/// How long the app keeps its own connection for a program that does not take over.
const TAKE_OVER_WAIT: Duration = Duration::from_secs(10);

/// This television starts the program by itself, as the program has said.
static POSSIBLE: AtomicBool = AtomicBool::new(false);

/// Can "Always" in Settings do anything here? `false` until the program has said so.
pub(crate) fn possible() -> bool {
    POSSIBLE.load(Ordering::Relaxed)
}

#[cfg(test)]
pub(crate) fn set_possible_for_test(possible: bool) {
    POSSIBLE.store(possible, Ordering::Relaxed);
}

/// How often Settings has asked (test probe).
#[cfg(test)]
pub(crate) static QUESTIONS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Ask the program, unless it has said yes in this run of the app or is being asked. A no is not the
/// last word: for about a minute after power-on the part of the television that is asked is not there,
/// and the bus refuses in its place. The program takes the wish to be started back at once until
/// Always is chosen, so the question leaves nothing in the television.
pub(crate) fn ask_whether_possible() {
    #[cfg(test)]
    QUESTIONS.fetch_add(1, Ordering::Relaxed);
    ask(reach);
}

fn ask(reach: fn() -> Option<UnixStream>) {
    static ASKING: AtomicBool = AtomicBool::new(false);
    if possible() || ASKING.swap(true, Ordering::Relaxed) {
        return;
    }
    let asked = nj_base::task::spawn_small("remote door", move || {
        drop(greeted(reach));
        ASKING.store(false, Ordering::Relaxed);
    });
    if !asked {
        ASKING.store(false, Ordering::Relaxed);
    }
}

/// The program's socket, after starting the program if it is not there.
fn reach() -> Option<UnixStream> {
    let path = nj_base::paths::connect_socket();
    for tried in 0..TRIES {
        if let Ok(program) = UnixStream::connect(&path) {
            return nj_platform::storage::client::same_user(&program).then_some(program);
        }
        // Again and again: the bus can still take one that has just ended for running.
        if tried % START_EVERY == 0 && !nj_platform::tv::start_service(&nj_base::paths::connect_service()) {
            return None;
        }
        std::thread::sleep(TRY_EVERY);
    }
    log("remote control: the program for the closed app did not start");
    None
}

/// A connection to the program that has said its first line. One that ends before that was to a program
/// in its last moments, which has read the settings as they were: then once more, to a new one.
fn greeted(reach: fn() -> Option<UnixStream>) -> Option<UnixStream> {
    for _ in 0..2 {
        let program = reach()?;
        let _ = program.set_read_timeout(Some(ANSWER_WAIT));
        let mut line = String::new();
        // A byte at a time: what follows the line is for whoever reads on.
        match BufReader::with_capacity(1, &program).read_line(&mut line) {
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return None,
            Err(_) | Ok(0) => continue,
            Ok(_) => {}
        }
        if let Ok(Line::Possible(possible)) = serde_json::from_str(&line) {
            if POSSIBLE.swap(possible, Ordering::Relaxed) != possible {
                log(&format!("remote control: possible while the app is closed: {possible}"));
                nj_machine::idle::invalidate();
            }
        }
        return Some(program);
    }
    None
}

enum State {
    Shut,
    Opening(Receiver<Option<UnixStream>>),
    Open { program: UnixStream, heard: Vec<u8> },
    /// It could not be opened, or the program ended. Tried again when the app next comes on screen.
    Lost,
}

pub(super) struct Door {
    state: State,
    /// The program is to stay, by the settings as they were last seen.
    stays: bool,
    on_screen: bool,
    reach: fn() -> Option<UnixStream>,
}

impl Default for Door {
    fn default() -> Self {
        Self { state: State::Shut, stays: false, on_screen: false, reach }
    }
}

impl Door {
    /// One frame, on the main thread. Never blocks. `link` is the app's own connection, which goes with
    /// the door when the app leaves the screen. Returns what the program said.
    pub(super) fn tick(&mut self, stays: bool, on_screen: bool, link: &mut Option<Link>) -> Vec<Line> {
        if std::mem::replace(&mut self.stays, stays) && !stays {
            self.say_it_changed();
        }
        if std::mem::replace(&mut self.on_screen, on_screen) && !on_screen && stays {
            self.leave(link.take());
        }
        if !stays || !on_screen {
            return Vec::new();
        }
        match &self.state {
            State::Shut if link.as_ref().is_some_and(|link| link.up) => {
                let (tx, opened) = std::sync::mpsc::channel();
                let reach = self.reach;
                nj_base::task::spawn_small("remote door", move || {
                    let _ = tx.send(greeted(reach).filter(|program| program.set_nonblocking(true).is_ok()));
                    nj_machine::idle::invalidate();
                });
                self.state = State::Opening(opened);
            }
            State::Opening(opened) => match opened.try_recv() {
                Ok(Some(program)) => self.state = State::Open { program, heard: Vec::new() },
                Err(TryRecvError::Empty) => {}
                Ok(None) | Err(TryRecvError::Disconnected) => self.state = State::Lost,
            },
            _ => {}
        }
        self.listen()
    }

    fn listen(&mut self) -> Vec<Line> {
        let State::Open { program, heard: bytes } = &mut self.state else { return Vec::new() };
        let mut chunk = [0; 1024];
        let over = loop {
            match program.read(&mut chunk) {
                Ok(0) => break true,
                Ok(n) => bytes.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => break e.kind() != ErrorKind::WouldBlock,
            }
        };
        let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
        let lines: Vec<Line> = bytes.drain(..end).collect::<Vec<u8>>().split(|b| *b == b'\n')
            .filter_map(|line| serde_json::from_slice(line).ok()).collect();
        if over {
            log("remote control: the program for the closed app has ended");
            self.state = State::Lost;
        }
        lines
    }

    /// Have the program read the settings again, once they are written.
    fn say_it_changed(&mut self) {
        let open = match std::mem::replace(&mut self.state, State::Shut) {
            State::Open { program, .. } => Some(program),
            _ => None,
        };
        let reach = self.reach;
        let _ = nj_base::storage_worker::submit_retained(move || {
            // The end of a connection says it. Without one, one is made: not here, where a program that
            // has to be started would hold up the next write.
            if open.is_none() {
                nj_base::task::spawn_small("remote door", move || drop(greeted(reach)));
            }
        });
    }

    /// The app leaves the screen and the program takes over, one that has to be started first included.
    /// It connects when it sees that nothing more is written here, and closes its half once the server
    /// lists it: until then the app keeps its own connection, because a client that controls the
    /// television gives up when it is missing from the list.
    fn leave(&mut self, link: Option<Link>) {
        let (state, reach) = (std::mem::replace(&mut self.state, State::Shut), self.reach);
        nj_base::task::spawn_small("remote hand-over", move || {
            let program = match state {
                State::Open { program, .. } => Some(program),
                State::Opening(opened) => opened.recv().ok().flatten(),
                State::Shut | State::Lost => None,
            };
            if let Some(program) = program.or_else(|| greeted(reach)) {
                let _ = program.shutdown(std::net::Shutdown::Write);
                let _ = program.set_nonblocking(false);
                let _ = program.set_read_timeout(Some(TAKE_OVER_WAIT));
                while (&program).read(&mut [0; 256]).is_ok_and(|n| n > 0) {}
            }
            drop(link);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::{closed, RemoteControl, Target};
    use super::*;
    use crate::jf::remote_control::{Command, Play};
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::Mutex;

    static PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

    /// The program's side, and a door that leads there.
    fn door(name: &str) -> (UnixListener, Door) {
        let path = nj_base::paths::in_runtime_dir(&format!("{name}-{}.sock", std::process::id()));
        let program = closed::listen(&path).unwrap();
        program.set_nonblocking(true).unwrap(); // so that a test that fails does not wait for ever
        *PATH.lock().unwrap() = Some(path);
        (program, Door { reach: || UnixStream::connect(PATH.lock().unwrap().as_ref()?).ok(), ..Door::default() })
    }

    /// The app's own connection to the server, and the end that hears when it is closed.
    fn link(up: bool) -> (Option<Link>, UnixStream) {
        let (open, closes) = UnixStream::pair().unwrap();
        closes.set_nonblocking(true).unwrap();
        let (_, news) = std::sync::mpsc::channel();
        let target = Target { server: crate::catalog::ServerId::from_raw(0), address: 1, token: 1 };
        (Some(Link { target, up, news, _open: open }), closes)
    }

    fn is_closed(mut end: &UnixStream) -> bool {
        end.read(&mut [0]).is_ok_and(|n| n == 0)
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..5_000 {
            if done() { return; }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("{what}");
    }

    /// The next connection to the program.
    fn arrives(program: &UnixListener) -> UnixStream {
        let mut app = None;
        until("nobody came", || { app = program.accept().ok(); app.is_some() });
        let (app, _) = app.unwrap();
        app.set_nonblocking(false).unwrap();
        app.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        app
    }

    fn say_possible(app: &mut UnixStream) {
        writeln!(app, "{}", serde_json::to_string(&Line::Possible(true)).unwrap()).unwrap();
    }

    /// The next connection, to a program that says its first line.
    fn greets(program: &UnixListener) -> UnixStream {
        let mut app = arrives(program);
        say_possible(&mut app);
        app
    }

    /// The app leaves the screen: the program is reached, hears that the app leaves, and has a
    /// connection of its own before the app's ends.
    fn takes_over(app: &mut UnixStream, closes: &UnixStream) {
        assert_eq!(app.read(&mut [0]).unwrap(), 0, "the program hears that the app leaves");
        assert!(!is_closed(closes), "the app keeps its connection until the program has one");
        app.shutdown(std::net::Shutdown::Both).unwrap();
        until("the app kept its connection", || is_closed(closes));
    }

    fn opened(door: &mut Door, program: &UnixListener, link: &mut Option<Link>) -> UnixStream {
        let _ = door.tick(true, true, link);
        let app = greets(program);
        until("the door did not open", || { let _ = door.tick(true, true, link); matches!(door.state, State::Open { .. }) });
        app
    }

    #[test]
    fn the_app_connects_before_the_program_lets_go_and_stays_until_it_takes_over() {
        let _serial = nj_base::testlock::serial();
        let (program, mut door) = door("door-order");
        for mut early in [None, link(false).0] {
            let _ = door.tick(true, true, &mut early);
            assert!(matches!(door.state, State::Shut), "the server does not list the app yet");
        }
        let (mut link, closes) = link(true);
        let mut app = opened(&mut door, &program, &mut link);
        let title = closed::Line::Title { user: "ab12".into(), play: Play { item: "a1".into(), ..Default::default() } };
        writeln!(app, "{}", serde_json::to_string(&title).unwrap()).unwrap();
        assert_eq!(door.tick(true, true, &mut link), [title]);
        assert!(possible());

        assert!(door.tick(true, false, &mut link).is_empty() && link.is_none());
        takes_over(&mut app, &closes);
        set_possible_for_test(false);
    }

    /// The program was killed or updated while the app was on screen, is still being started, or was
    /// never looked for, because the app itself had no server: leaving starts it and hands over.
    #[test]
    fn leaving_reaches_the_program_whatever_became_of_the_door() {
        let _serial = nj_base::testlock::serial();
        let (program, mut door) = door("door-leave");
        let (mut up, closes) = link(true);
        drop(opened(&mut door, &program, &mut up));
        until("the end was not heard", || { let _ = door.tick(true, true, &mut up); matches!(door.state, State::Lost) });
        let _ = door.tick(true, true, &mut up);
        assert!(matches!(door.state, State::Lost) && up.is_some(), "not again and again: the app is connected itself");
        let _ = door.tick(true, false, &mut up);
        takes_over(&mut greets(&program), &closes);

        for opening in [true, false] {
            let (mut app_link, closes) = link(opening);
            let _ = door.tick(true, true, &mut app_link);
            assert_eq!(matches!(door.state, State::Opening(_)), opening);
            let _ = door.tick(true, false, &mut app_link);
            takes_over(&mut greets(&program), &closes);
        }
        set_possible_for_test(false);
    }

    /// A program in its last moments takes a connection and ends. The next one has read the settings
    /// as they are now.
    #[test]
    fn a_connection_that_ends_before_the_first_line_is_tried_once_more() {
        let _serial = nj_base::testlock::serial();
        for ends in [1, 2] {
            let (program, mut door) = door("door-again");
            let (mut link, _closes) = link(true);
            let _ = door.tick(true, true, &mut link);
            for _ in 0..ends { drop(arrives(&program)); }
            if ends == 1 {
                opened(&mut door, &program, &mut link);
            } else {
                until("not for ever", || { let _ = door.tick(true, true, &mut link); matches!(door.state, State::Lost) });
            }
        }
        set_possible_for_test(false);
    }

    /// There is one question at a time, and neither a program that ends nor a no is the last word.
    #[test]
    fn the_television_is_asked_until_it_has_said_yes() {
        let _serial = nj_base::testlock::serial();
        set_possible_for_test(false);
        let (program, door) = door("door-ask");
        ask(door.reach);
        let first = arrives(&program);
        ask(door.reach);
        std::thread::sleep(Duration::from_millis(50));
        assert!(program.accept().is_err(), "one is being asked");
        drop(first);
        drop(arrives(&program)); // its second try: no answer

        for says in [false, false, true] {
            let mut again = None;
            until("it was not asked again", || { ask(door.reach); again = program.accept().ok(); again.is_some() });
            assert!(!possible());
            writeln!(again.unwrap().0, "{}", serde_json::to_string(&Line::Possible(says)).unwrap()).unwrap();
        }
        until("the answer was not heard", possible);
        ask(door.reach);
        std::thread::sleep(Duration::from_millis(50));
        assert!(program.accept().is_err(), "it has answered");
        set_possible_for_test(false);
    }

    /// Switched off or signed out: the program is to read what was written, with the door open and
    /// with the server so far away that it never was.
    #[test]
    fn the_program_is_told_after_the_record_is_written() {
        let _serial = nj_base::testlock::serial();
        for open in [true, false] {
            let (program, mut door) = door("door-told");
            let (mut link, _closes) = link(open);
            let held = if open { Some(opened(&mut door, &program, &mut link)) } else { door.tick(true, true, &mut link); None };
            let (written, write) = std::sync::mpsc::channel::<()>();
            let _ = nj_base::storage_worker::submit_retained(move || write.recv());
            let _ = door.tick(false, true, &mut link);
            let told = held.unwrap_or_else(|| {
                written.send(()).unwrap();
                greets(&program)
            });
            if open {
                told.set_nonblocking(true).unwrap();
                assert!(!is_closed(&told), "not before the write");
                written.send(()).unwrap();
            }
            told.set_nonblocking(true).unwrap();
            until("the program was not told", || is_closed(&told));
            assert!(link.is_some());
        }
        nj_base::storage_worker::drain_for_test();
    }

    #[test]
    fn a_title_for_somebody_else_is_dropped() {
        let _serial = nj_base::testlock::serial();
        crate::jf::store::forget_everything();
        crate::jf::store::remember(crate::jf::store::Stored {
            server: "http://192.0.2.1:8096".into(), user_id: "AB-12".into(), token: "sample".into(), ..Default::default()
        });
        let (mut program, app) = UnixStream::pair().unwrap();
        app.set_nonblocking(true).unwrap();
        let mut control = RemoteControl::default();
        control.door = Door { state: State::Open { program: app, heard: Vec::new() }, stays: true, on_screen: true, ..Door::default() };
        let play = |item: &str| Play { item: item.into(), ..Default::default() };
        for (user, item) in [("cd34", "a1"), ("ab12", "a2")] {
            writeln!(program, "{}", serde_json::to_string(&Line::Title { user: user.into(), play: play(item) }).unwrap()).unwrap();
        }
        assert_eq!(control.tick(0, None, true, true), [Command::Play(play("a2"))]);
        crate::jf::store::forget_everything();
    }

    /// Against a real server (`jf::live_tests` says how to run it): from the moment the program is
    /// connected, the television is in the other client's list at every look, while the app comes on
    /// screen and leaves it again. A title chosen while it is closed arrives in the app.
    #[test]
    #[ignore]
    fn the_server_lists_the_television_while_the_app_comes_and_goes() {
        use crate::catalog::{set_current, session, unregistered_client};
        use crate::jf::{auth, seat, store};
        use std::sync::mpsc::channel;
        use std::sync::Arc;
        const APP: &str = "nativejelly-live-closed";
        const PHONE: &str = "nativejelly-live-closed-phone";
        struct Tv(std::sync::mpsc::Sender<()>);
        impl closed::Surroundings for Tv {
            fn start_with_the_television(&self) -> bool { true }
            fn do_not_start_with_the_television(&self) {}
            fn open_the_app(&self) { self.0.send(()).unwrap() }
            fn start_storage(&self) {}
        }
        let _serial = nj_base::testlock::serial();
        let Ok(url) = std::env::var("JF_URL") else { return eprintln!("JF_URL unset — skipping") };
        assert!(nj_net::net::curl_ready());
        let origin = crate::catalog::Origin::parse(&url).unwrap();
        let (user, pass) = (std::env::var("JF_USER").unwrap(), std::env::var("JF_PASS").unwrap_or_default());
        let phone = auth::sign_in_with_password(&origin, PHONE, &user, &pass).unwrap();
        seat::register_with(&origin, phone.seat());
        let phone = Arc::new(unregistered_client(origin.clone(), &phone.token, PHONE));
        let me = phone.jf().unwrap().user_id().unwrap();
        let films: serde_json::Value = phone.jf().unwrap().get(&format!("/Items?userId={me}&Recursive=true&IncludeItemTypes=Movie&Limit=1")).unwrap();
        let film = crate::jf::ids::guid(films["Items"][0]["Id"].as_str().expect("a film on the server")).unwrap();

        let _session = session::TempSession::new("live-closed");
        session::save(&session::Session { client_id: APP.into(), remote_control: session::RemoteControlMode::Always, ..Default::default() });
        let signed_in = auth::sign_in_with_password(&origin, APP, &user, &pass).unwrap();
        seat::register_with(&origin, signed_in.seat());
        store::forget_everything();
        store::remember(store::Stored::new(&origin, &signed_in));
        assert!(store::persist(&store::roster()));
        crate::catalog::reset_servers_for_test();
        let port = origin.port();
        set_current(crate::catalog::register_for_test("live", origin.host(), port, &signed_in.token, APP));
        let device = crate::catalog::client_opt().unwrap().jf().unwrap().identity().device_id;

        let (listener, door) = door("live-closed");
        listener.set_nonblocking(false).unwrap();
        let (opens, opened) = channel();
        let (wake, woken) = channel::<()>();
        let wake = Mutex::new(wake);
        std::thread::spawn(move || closed::run(Tv(opens), listener, move || { let _ = wake.lock().unwrap().send(()); }, || { let _ = woken.recv(); }, || 0));
        let listed = {
            let (phone, me) = (phone.clone(), me.clone());
            move || {
                let sessions: Vec<serde_json::Value> = phone.jf().unwrap().get(&format!("/Sessions?controllableByUserId={me}")).unwrap();
                sessions.into_iter().find(|s| s["DeviceId"] == device.as_str()).map(|s| s["Id"].as_str().unwrap().to_owned())
            }
        };
        until("the program did not connect", || listed().is_some());
        let id = listed().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let looks = {
            let (stop, id) = (stop.clone(), id.clone());
            std::thread::spawn(move || {
                let mut looks = 0;
                while !stop.load(Ordering::Relaxed) {
                    assert_eq!(listed().as_ref(), Some(&id), "missing at look {looks}");
                    looks += 1;
                }
                looks
            })
        };

        let mut control = RemoteControl { door, ..RemoteControl::default() };
        let mut now = 0;
        for round in 0..3 {
            assert!(phone.jf().unwrap().post_ok(&format!("/Sessions/{id}/Playing?playCommand=PlayNow&itemIds={film}"), None::<&()>));
            opened.recv_timeout(Duration::from_secs(10)).expect("the app is opened");
            let mut commands = Vec::new();
            until("the title did not arrive", || {
                now += 1;
                commands.extend(control.tick(now, Target::current(), true, true));
                !commands.is_empty()
            });
            assert_eq!(commands, [Command::Play(Play { item: film.clone(), ..Default::default() })], "{round}");
            std::thread::sleep(Duration::from_secs(1));
            assert!(control.tick(now, None, true, false).is_empty() && control.link.is_none());
            std::thread::sleep(Duration::from_secs(2));
        }
        stop.store(true, Ordering::Relaxed);
        eprintln!("{} looks, never missing", looks.join().unwrap());
        store::forget_everything();
        crate::catalog::reset_servers_for_test();
    }
}
