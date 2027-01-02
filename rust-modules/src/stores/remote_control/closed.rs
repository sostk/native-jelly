//! **The television stays in the other clients' lists while the app is closed**: the small program
//! that holds the connection then, and nothing else. It is the service `<app id>.connect` of the
//! app's package (`port::nj_connect_run` is its `main`), linked from the app's own library, so the
//! sign-in, the permission for http and the connection are the app's code.
//!
//! **One rule**, when it starts and whenever the app comes or goes: read the stored settings. With
//! remote control set to Always and somebody signed in, it has itself started with the television from
//! then on, and connects. Anything else, it takes that back and ends. So whatever changed in the app
//! needs no message of its own, and what an uninstall leaves behind in the television is cleared by the
//! next install's program.
//!
//! **The app on screen is a connection to its socket** ([`listen`]). The program lets go of the server
//! while there is one and takes over when it ends; the kernel ends it for an app that crashes. To the
//! server both are one device, which it lists while one of the two is connected. A client that
//! controls a device gives up as soon as it is missing from the list once, so when the app comes on
//! screen or leaves it, each connects before the other lets go: the app closes only its writing half
//! when it leaves, and waits for the program to close the rest. An app that ends, by a crash or because
//! it is closed or starts itself again, waits for nobody, and the list is without the television for
//! about a second.
//!
//! A title that is chosen meanwhile is asked of the server, opens the app and waits for it here
//! ([`TITLE_WAIT`]). It goes over the socket, which only this user's programs can open, never into the
//! launch: any app on the television can launch the app. The other commands mean nothing while
//! nothing plays.
//!
//! The program sleeps until there is [`News`]: it has no timer, because a pause is waited out by the
//! connection that follows it.
use super::{reached, Pauses, Told};
use crate::jf::auth::AuthError;
use crate::jf::remote_control::{Command, Play};
use nj_base::eventlog::log;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// How long a title waits for the app, and then there for the page it can start from
/// (`app::deep_link`, which a launcher's link waits for as long).
pub(crate) const TITLE_WAIT: Duration = Duration::from_secs(45);
/// How long the program stays for whoever started it when it has nothing to do: the app, which asks
/// whether this television would start the program by itself.
const CALLER_WAIT: Duration = Duration::from_secs(10);

/// What the program says to the app, a line of JSON each.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Line {
    /// Does this television start the program by itself?
    Possible(bool),
    /// A title that was chosen for the user with this id (normalized).
    Title { user: String, play: Play },
}

/// A stored sign-in, as a connection needs it.
pub(crate) struct SignIn {
    origin: crate::catalog::Origin,
    user: crate::jf::store::Stored,
    client_id: String,
}

pub(crate) enum Settings {
    /// The program is not to stay: another choice, or nobody is signed in.
    Off,
    On(Arc<SignIn>),
    /// They could not be read, which says nothing about what is in them.
    Unread,
}

/// What a connection reports.
pub(crate) enum Held {
    Connected,
    /// A title, for the user of that connection (normalized).
    Title { user: String, play: Play },
    /// It is over, and why. `refused`: the server does not take this sign-in any more.
    Ended { why: String, refused: bool },
}

pub(crate) enum News {
    App(UnixStream),
    AppGone,
    /// From the connection with this number.
    Held(u32, Held),
}

/// What the program works with. The port makes the calls to the television; a test scripts all of it.
pub(crate) trait Surroundings {
    /// Have this program started with the television from now on. `false`: that is not allowed.
    fn start_with_the_television(&self) -> bool;
    fn do_not_start_with_the_television(&self);
    fn open_the_app(&self);
    /// Have the storage helper running, which has the settings and ends by itself when nobody asks it.
    fn start_storage(&self);

    fn settings(&self) -> Settings {
        // Before every read, and not left to the storage client: once a wait of it was in vain, it asks
        // for the start from its worker, and the bus is for the program's own thread.
        self.start_storage();
        let Some(session) = crate::catalog::session::read_stored() else { return Settings::Unread };
        if session.remote_control != crate::catalog::session::RemoteControlMode::Always {
            return Settings::Off;
        }
        crate::jf::store::load(&session).and_then(|user| {
            Some(Settings::On(Arc::new(SignIn { origin: user.origin()?, client_id: session.client_id, user })))
        }).unwrap_or(Settings::Off)
    }

    /// Hold one connection until `stop` is dropped or it ends by itself. On a thread of its own.
    fn hold(sign_in: &SignIn, stop: &UnixStream, say: &dyn Fn(Held)) {
        let SignIn { origin, user, client_id } = sign_in;
        let server_id = crate::jf::ids::normalize(&user.server_id);
        crate::jf::seat::register_with(origin, user.seat());
        // The program lives as long as the television is on, and what an earlier connection was allowed
        // to send over http still is. So nothing with the sign-in goes out before today's answer.
        if let Err(why) = crate::jf::plaintext::admit(origin, &server_id) {
            return say(Held::Ended { why: format!("the server was not admitted ({why:?})"), refused: false });
        }
        let client = crate::catalog::unregistered_client(origin.clone(), &user.token, client_id);
        let held = crate::jf::remote_control::serve(&client, stop, || say(Held::Connected), |command| {
            let Command::Play(play) = command else { return };
            match crate::jf::remote_control::item(&client, &play) {
                Ok(_) => say(Held::Title { user: crate::jf::ids::normalize(&user.user_id), play }),
                Err(why) => log(&format!("remote control: Play refused: {why}")),
            }
        });
        if let Err(why) = held {
            let refused = crate::jf::auth::check_token(origin, client_id, &user.token, &user.device_user);
            say(Held::Ended { why, refused: matches!(refused, Err(AuthError::BadCredentials)) });
        }
    }
}

/// Where the program's threads leave their news.
type Say = Arc<dyn Fn(News) + Send + Sync>;

struct Program<S> {
    around: S,
    say: Say,
    settings: Settings,
    /// Is the program started with the television? `None`: unknown, because nobody asked yet or the
    /// wish was not answered with a yes. An earlier run's may be there.
    starts: Option<bool>,
    /// The connection, or the pause before it: its number, and the end that closes it when dropped.
    link: Option<(u32, UnixStream)>,
    links: u32,
    /// When the connection began, its pause left out. Every time here is on the caller's clock, in
    /// milliseconds that wrap.
    since: u32,
    now: u32,
    pauses: Pauses,
    told: Told,
    app: Option<UnixStream>,
    /// The app that left the screen, and keeps its connection to the server until this is dropped.
    leaving: Option<UnixStream>,
    title: Option<(Line, u32)>,
}

impl<S: Surroundings + 'static> Program<S> {
    fn new(around: S, say: Say) -> Self {
        Self {
            around, say, settings: Settings::Unread, starts: None, link: None, links: 0, since: 0, now: 0,
            pauses: Pauses::default(), told: Told { app_closed: true, ..Told::default() }, app: None, leaving: None, title: None,
        }
    }

    fn begin(&mut self, now: u32) {
        self.now = now;
        if !self.look() {
            self.link(CALLER_WAIT);
        }
    }

    /// Read the settings and do what they say. `false`: there is nothing to stay for.
    fn look(&mut self) -> bool {
        self.link = None;
        self.settings = self.around.settings();
        match self.settings {
            Settings::On(_) => {
                self.pauses = Pauses::default();
                self.start_with_the_television();
                self.link(Duration::ZERO);
            }
            Settings::Off => self.do_not_start_with_the_television(),
            Settings::Unread => {
                self.told.ended("the settings could not be read".into());
                let pause = self.pauses.after(0);
                self.link(Duration::from_millis(pause.into()));
            }
        }
        !matches!(self.settings, Settings::Off)
    }

    /// Asked once: a television that answers a new wish by starting the program is no loop then.
    fn start_with_the_television(&mut self) -> bool {
        if self.starts != Some(true) {
            self.starts = self.around.start_with_the_television().then_some(true);
        }
        self.starts == Some(true)
    }

    fn do_not_start_with_the_television(&mut self) {
        if self.starts != Some(false) {
            self.around.do_not_start_with_the_television();
            self.starts = Some(false);
        }
    }

    /// Connect after `pause`, or only wait, when there is nothing to connect with. Not while the app is
    /// there: it has a connection, and its end is the next thing that matters.
    fn link(&mut self, pause: Duration) {
        if self.app.is_some() {
            return;
        }
        let Ok((open, stop)) = UnixStream::pair() else { return };
        self.links += 1;
        self.since = self.now.wrapping_add(pause.as_millis() as u32);
        let (number, say) = (self.links, self.say.clone());
        let sign_in = match &self.settings {
            Settings::On(sign_in) => Some(sign_in.clone()),
            _ => None,
        };
        let held = nj_base::task::spawn_small("remote control", move || {
            let say = |held| say(News::Held(number, held));
            if !pause.is_zero() {
                let _ = stop.set_read_timeout(Some(pause));
                // The other end is never written to: this ends with the pause, or when it is dropped.
                if (&stop).read(&mut [0]).is_ok() {
                    return;
                }
            }
            match sign_in {
                Some(sign_in) => S::hold(&sign_in, &stop, &say),
                None => say(Held::Ended { why: String::new(), refused: false }),
            }
        });
        self.link = held.then_some((number, open));
    }

    /// `false`: the program is over.
    fn on(&mut self, news: News, now: u32) -> bool {
        self.now = now;
        match news {
            News::App(app) => {
                (self.app, self.leaving) = (Some(app), None);
                self.look();
                // Asked also when it is not to stay, for Settings, and then taken back at once.
                let possible = self.start_with_the_television();
                if matches!(self.settings, Settings::Off) {
                    self.do_not_start_with_the_television();
                }
                self.tell(&Line::Possible(possible));
                self.hand_over();
            }
            News::AppGone => {
                self.leaving = self.app.take();
                return self.look();
            }
            News::Held(number, held) if self.link.as_ref().is_some_and(|(current, _)| *current == number) => match held {
                Held::Connected => {
                    self.told.connected();
                    self.leaving = None;
                }
                Held::Title { user, play } => self.title(user, play),
                Held::Ended { why, refused } => return self.ended(why, refused),
            },
            // A title that came while the connection was being closed is still meant.
            News::Held(_, Held::Title { user, play }) => self.title(user, play),
            News::Held(..) => {}
        }
        true
    }

    fn ended(&mut self, why: String, refused: bool) -> bool {
        if !matches!(self.settings, Settings::On(_)) {
            return self.look();
        }
        self.told.ended(why);
        if refused {
            log("remote control: the server refuses this sign-in, the program ends until it is started again");
            return false;
        }
        let lived = if reached(self.now, self.since) { self.now.wrapping_sub(self.since) } else { 0 };
        let pause = self.pauses.after(lived);
        self.link(Duration::from_millis(pause.into()));
        true
    }

    fn title(&mut self, user: String, play: Play) {
        // Somebody else may have been picked while the server was asked for it.
        if !matches!(&self.settings, Settings::On(sign_in) if crate::jf::ids::normalize(&sign_in.user.user_id) == user) {
            return;
        }
        self.title = Some((Line::Title { user, play }, self.now));
        if self.app.is_some() {
            self.hand_over();
        } else {
            log("remote control: a title was chosen, opening the app");
            self.around.open_the_app();
        }
    }

    fn hand_over(&mut self) {
        if let Some((title, _)) = self.title.take().filter(|(_, since)| u128::from(self.now.wrapping_sub(*since)) < TITLE_WAIT.as_millis()) {
            self.tell(&title);
        }
    }

    fn tell(&mut self, line: &Line) {
        if let (Some(app), Ok(line)) = (&mut self.app, serde_json::to_string(line)) {
            let _ = app.write_all(format!("{line}\n").as_bytes());
        }
    }
}

/// The socket at `path`, for this user's programs only. What an earlier run left there goes: the name
/// on the bus is taken by then, so that run is over.
pub(crate) fn listen(path: &Path) -> std::io::Result<UnixListener> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// One app after the other. It says nothing, so all there is to read is the end.
fn accept(listener: &UnixListener, say: &Say) {
    for app in listener.incoming().flatten().filter(nj_platform::storage::client::same_user) {
        let Ok(half) = app.try_clone() else { continue };
        say(News::App(half));
        while (&app).read(&mut [0; 64]).is_ok_and(|n| n > 0) {}
        say(News::AppGone);
    }
}

/// The program, until there is nothing to stay for. `wait` sleeps until `wake` is called, and `clock`
/// counts milliseconds.
pub(crate) fn run(around: impl Surroundings + 'static, listener: UnixListener, wake: impl Fn() + Send + Sync + 'static, wait: impl Fn(), clock: impl Fn() -> u32) {
    let (news, arrived) = std::sync::mpsc::channel();
    let say: Say = Arc::new(move |what| {
        let _ = news.send(what);
        wake();
    });
    let mut program = Program::new(around, say.clone());
    if !nj_base::task::spawn_small("remote door", move || accept(&listener, &say)) {
        return;
    }
    program.begin(clock());
    loop {
        match arrived.try_recv() {
            Ok(news) => if !program.on(news, clock()) { return },
            Err(_) => wait(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jf::store::{self, Stored};
    use std::cell::{Cell, RefCell};
    use std::io::{BufRead, BufReader};
    use std::rc::Rc;

    /// A television that does as it is told, and the settings of the day.
    struct Tv {
        allows: bool,
        settings: Cell<fn() -> Settings>,
        did: RefCell<Vec<&'static str>>,
    }

    impl Surroundings for Rc<Tv> {
        fn start_with_the_television(&self) -> bool {
            self.did.borrow_mut().push("starts");
            self.allows
        }
        fn do_not_start_with_the_television(&self) {
            self.did.borrow_mut().push("does not start");
        }
        fn open_the_app(&self) {
            self.did.borrow_mut().push("opens the app");
        }
        fn start_storage(&self) {}
        fn settings(&self) -> Settings {
            (self.settings.get())()
        }
        fn hold(_: &SignIn, stop: &UnixStream, _: &dyn Fn(Held)) {
            let _ = { stop }.read(&mut [0]);
        }
    }

    /// The program's own reading of what is stored. Counts how often the storage helper was started.
    #[derive(Default)]
    struct Stores(Cell<u32>);

    impl Surroundings for Stores {
        fn start_with_the_television(&self) -> bool { unreachable!() }
        fn do_not_start_with_the_television(&self) { unreachable!() }
        fn open_the_app(&self) { unreachable!() }
        fn start_storage(&self) { self.0.set(self.0.get() + 1); }
    }

    fn off() -> Settings { Settings::Off }
    fn unread() -> Settings { Settings::Unread }
    fn on() -> Settings {
        Settings::On(Arc::new(SignIn {
            origin: crate::catalog::Origin::parse("http://192.0.2.1:8096").unwrap(),
            user: Stored { user_id: "AB-12".into(), token: "sample".into(), ..Default::default() },
            client_id: "client".into(),
        }))
    }

    fn program(allows: bool, settings: fn() -> Settings) -> (Program<Rc<Tv>>, Rc<Tv>) {
        let tv = Rc::new(Tv { allows, settings: Cell::new(settings), did: RefCell::default() });
        (Program::new(tv.clone(), Arc::new(|_| {})), tv)
    }

    impl Program<Rc<Tv>> {
        fn held(&mut self, held: Held) -> bool {
            self.on(News::Held(self.links, held), self.now)
        }
        fn app_gone(&mut self) -> bool {
            self.on(News::AppGone, self.now)
        }
        /// The app comes on screen: its end of the socket.
        fn app(&mut self) -> BufReader<UnixStream> {
            let (app, program) = UnixStream::pair().unwrap();
            app.set_nonblocking(true).unwrap();
            assert!(self.on(News::App(program), self.now));
            BufReader::new(app)
        }
    }

    fn lines(app: &mut BufReader<UnixStream>) -> Vec<Line> {
        app.lines().map_while(Result::ok).map(|line| serde_json::from_str(&line).unwrap()).collect()
    }

    fn has_ended(app: &mut BufReader<UnixStream>) -> bool {
        app.read(&mut [0]).is_ok_and(|n| n == 0)
    }

    fn play(item: &str) -> Play {
        Play { item: item.into(), start_ns: 5, audio: Some(3), subtitle: Some(0), ..Default::default() }
    }

    fn chosen(user: &str, item: &str) -> Held {
        Held::Title { user: user.into(), play: play(item) }
    }

    fn title(item: &str) -> Line {
        Line::Title { user: "ab12".into(), play: play(item) }
    }

    fn ended(refused: bool) -> Held {
        Held::Ended { why: "the server stopped answering".into(), refused }
    }

    #[test]
    fn the_program_stays_only_with_always_and_somebody_signed_in() {
        let _serial = nj_base::testlock::serial();
        let _session = crate::catalog::session::TempSession::new("remote-control-closed");
        use crate::catalog::session::RemoteControlMode::{Always, Off, WhileOpen};
        for (remote_control, signed_in) in [(Always, true), (WhileOpen, true), (Off, true), (Always, false)] {
            crate::catalog::session::save(&crate::catalog::session::Session { client_id: "client".into(), remote_control, ..Default::default() });
            store::forget_everything();
            store::remember(Stored { server: "http://192.0.2.1:8096".into(), user_id: "AB-12".into(), token: "sample".into(), ..Default::default() });
            if !signed_in { store::set_live(None); }
            assert!(store::persist(&store::roster()));
            store::forget_everything();
            let stays = remote_control == Always && signed_in;
            match Stores::default().settings() {
                Settings::On(sign_in) => assert!(stays && sign_in.client_id == "client" && sign_in.user.user_id == "AB-12"),
                Settings::Off => assert!(!stays),
                Settings::Unread => panic!("the record is there"),
            }
        }
        store::forget_everything();
    }

    #[test]
    fn it_is_started_with_the_television_once_and_takes_that_back_when_switched_off() {
        let (mut program, tv) = program(true, on);
        program.begin(0);
        for _ in 0..2 {
            drop(program.app());
            assert!(program.app_gone());
        }
        assert_eq!(*tv.did.borrow(), ["starts"]);
        drop(program.app());
        tv.settings.set(off);
        assert!(!program.app_gone(), "nothing to stay for");
        assert_eq!(*tv.did.borrow(), ["starts", "does not start"]);
    }

    /// What was not answered may still have been done, and an earlier registration may be there.
    #[test]
    fn a_wish_that_failed_is_still_taken_back() {
        let (mut program, tv) = program(false, on);
        program.begin(0);
        tv.settings.set(off);
        drop(program.app());
        assert!(!program.app_gone());
        assert_eq!(tv.did.borrow().last(), Some(&"does not start"));
    }

    /// Settings asks before Always is chosen, so that it can leave out a choice that would do nothing.
    #[test]
    fn before_always_is_chosen_it_says_whether_it_could_and_leaves_nothing() {
        for allows in [true, false] {
            let (mut program, tv) = program(allows, off);
            program.begin(0);
            assert!(program.link.is_some(), "whoever started it is about to ask");
            let mut app = program.app();
            assert_eq!(lines(&mut app), [Line::Possible(allows)]);
            assert_eq!(*tv.did.borrow(), ["does not start", "starts", "does not start"]);
            assert!(!program.app_gone());
        }
        let (mut program, _) = program(true, off);
        program.begin(0);
        assert!(!program.held(Held::Ended { why: String::new(), refused: false }), "nobody asked");
    }

    #[test]
    fn it_lets_go_while_the_app_is_there_and_has_the_connection_before_the_app_lets_go() {
        let (mut program, _) = program(true, on);
        program.begin(0);
        assert!(program.held(Held::Connected) && program.link.is_some());
        let mut app = program.app();
        assert!(program.link.is_none());
        assert_eq!(lines(&mut app), [Line::Possible(true)]);

        assert!(program.app_gone());
        assert!(program.link.is_some() && !has_ended(&mut app), "the app still keeps its connection");
        assert!(program.held(ended(false)) && !has_ended(&mut app), "one that could not be made is none");
        assert!(program.held(Held::Connected) && has_ended(&mut app));

        // back on screen before the program was there
        let mut app = program.app();
        assert!(program.app_gone());
        let mut again = program.app();
        lines(&mut app);
        assert!(has_ended(&mut app) && program.link.is_none());
        assert_eq!(lines(&mut again), [Line::Possible(true)]);
    }

    #[test]
    fn a_title_opens_the_app_and_is_handed_over_once() {
        let (mut program, tv) = program(true, on);
        program.begin(0);
        assert!(program.held(chosen("ab12", "a1")) && program.held(chosen("ab12", "a2")));
        assert_eq!(*tv.did.borrow(), ["starts", "opens the app", "opens the app"]);
        let last = program.links;
        let mut app = program.app();
        assert_eq!(lines(&mut app), [Line::Possible(true), title("a2")], "the last one counts");
        assert!(program.on(News::Held(last, chosen("ab12", "a3")), 0));
        assert_eq!(lines(&mut app), [title("a3")], "one that came while both were connected");
        assert!(program.on(News::Held(last, chosen("cd34", "a4")), 0));
        assert_eq!(lines(&mut app), [], "one for the user who was signed in before");
        assert_eq!(tv.did.borrow().len(), 3, "the app is open");
        assert!(program.app_gone());
        assert_eq!(lines(&mut program.app()), [Line::Possible(true)]);

        assert!(program.app_gone() && program.held(chosen("ab12", "a4")));
        program.now += TITLE_WAIT.as_millis() as u32;
        assert_eq!(lines(&mut program.app()), [Line::Possible(true)], "nobody waits for it any more");
    }

    #[test]
    fn a_connection_that_ends_is_made_again_after_a_pause_unless_the_sign_in_is_refused() {
        let (mut program, tv) = program(true, on);
        program.begin(0);
        for (at, pause) in [(0, 2_000), (1_000, 4_000), (5_000, 8_000), (5_000 + 8_000 + 60_000, 2_000)] {
            program.now = at;
            assert!(program.held(ended(false)));
            assert_eq!(program.since, at + pause);
        }
        let old = program.links - 1;
        assert!(program.on(News::Held(old, ended(true)), 0) && program.link.is_some(), "a connection that is no more says nothing");
        assert!(!program.held(ended(true)));
        assert_eq!(*tv.did.borrow(), ["starts"], "it is started again with the television");
    }

    #[test]
    fn settings_that_cannot_be_read_are_read_again_and_take_nothing_back() {
        let (mut program, tv) = program(true, unread);
        program.begin(0);
        assert_eq!(program.since, 2_000);
        assert!(program.held(Held::Ended { why: String::new(), refused: false }) && tv.did.borrow().is_empty());
        assert_eq!(program.since, 4_000, "less and less often");
        tv.settings.set(on);
        assert!(program.held(Held::Ended { why: String::new(), refused: false }));
        assert_eq!(*tv.did.borrow(), ["starts"]);
    }

    /// The program has the settings from its own look. A request of its own reads nothing behind its back,
    /// which would take the storage helper, and the bus to start it, from the look that follows.
    #[test]
    fn a_request_goes_by_the_settings_of_the_last_look_and_reads_none() {
        use crate::catalog::session;
        use super::super::tests::request;
        const FILM: &str = "000000000000000000000000000000a1";
        let _serial = nj_base::testlock::serial();
        if !nj_net::net::curl_ready() { return; }
        let scratch = session::TempSession::new("remote-control-look");
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = crate::catalog::Origin::parse(&format!("http://{}", server.local_addr().unwrap())).unwrap();
        crate::jf::seat::register_with(&origin, crate::jf::seat::Seat { user_id: "member".into(), ..Default::default() });
        let client = crate::catalog::unregistered_client(origin.clone(), "sample", "client");
        let answers = std::thread::spawn(move || [(); 2].map(|()| {
            let (mut asked, _) = server.accept().unwrap();
            let head = request(&asked);
            let body = format!(r#"{{"Id":"{FILM}","Name":"A title","Type":"Movie","MediaType":"Video"}}"#);
            write!(asked, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            head.contains("gzip")
        }));
        let stored = |compress| std::fs::write(scratch.path(), serde_json::to_vec(&session::Session {
            client_id: "client".into(), compress_library_data: Some(compress), ..Default::default()
        }).unwrap()).unwrap();
        session::invalidate_for_test();
        let stores = Stores::default();
        for compress in [false, true] {
            stored(compress);
            let _ = stores.settings();
            stored(!compress); // what a second read would find
            crate::jf::remote_control::item(&client, &play(FILM)).unwrap();
            nj_base::storage_worker::drain_for_test();
            assert_eq!(session::peek().compress_library_data(), compress, "nothing was read since");
        }
        assert_eq!(answers.join().unwrap(), [false, true]);
        assert_eq!(stores.0.get(), 2, "the helper is started for each look");
        crate::jf::seat::forget(&origin);
    }

    /// One attempt over http in a store build, in a process where an earlier connection was allowed to
    /// carry the sign-in. What the server at that address is asked now, and whether the sign-in goes along.
    fn asked_over_http(allowed: bool, answers_as: &str) -> Vec<(String, bool)> {
        struct Plain;
        impl Surroundings for Plain {
            fn start_with_the_television(&self) -> bool { unreachable!() }
            fn do_not_start_with_the_television(&self) { unreachable!() }
            fn open_the_app(&self) { unreachable!() }
            fn start_storage(&self) { unreachable!() }
        }
        let _serial = nj_base::testlock::serial();
        let _store = crate::catalog::origin::StorePolicyForTest::new();
        crate::catalog::grant::reset_for_test();
        store::forget_everything();
        let id = "b".repeat(32);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let body = format!(r#"{{"Id":"{answers_as}","ServerName":"Home","Version":"10.11.0"}}"#);
        let server = std::thread::spawn(move || {
            let mut asked = Vec::new();
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 4096];
                let n = stream.read(&mut request).unwrap_or(0);
                if n == 0 { return asked; } // the test's own connection: no more is coming
                let request = String::from_utf8_lossy(&request[..n]).into_owned();
                asked.push((request.split(' ').nth(1).unwrap_or("").to_owned(), request.contains("sample")));
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let origin = crate::catalog::Origin::parse(&format!("http://{at}")).unwrap();
        crate::jf::plaintext::mint_for_test(&id, &origin);
        store::set_plaintext(&id, "Home", &origin, allowed);
        let sign_in = SignIn {
            user: Stored { server: origin.server_url(), server_id: id.clone(), user_id: "AB-12".into(), token: "sample".into(), ..Default::default() },
            origin, client_id: "client".into(),
        };
        let (_open, stop) = UnixStream::pair().unwrap();
        let refused = Cell::new(None);
        Plain::hold(&sign_in, &stop, &|held| if let Held::Ended { refused: now, .. } = held { refused.set(Some(now)); });
        assert_eq!(refused.get(), Some(false), "it ended, and not because the server refused");
        drop(std::net::TcpStream::connect(at).unwrap());
        crate::jf::plaintext::withdraw(&id);
        store::forget_everything();
        server.join().unwrap()
    }

    #[test]
    fn a_withdrawn_permission_for_http_holds_for_a_program_that_runs_on() {
        if !nj_net::net::curl_ready() { return; }
        assert_eq!(asked_over_http(false, &"b".repeat(32)), []);
    }

    #[test]
    fn another_server_at_the_address_gets_no_sign_in() {
        if !nj_net::net::curl_ready() { return; }
        assert_eq!(asked_over_http(true, &"c".repeat(32)), [("/System/Info/Public".to_owned(), false)]);
    }

    /// The whole program with a server: it connects, asks for a title before it opens the app, hands it
    /// over on its socket and lets go of the server. A server that does not know the sign-in ends it.
    #[test]
    fn a_title_goes_from_the_server_to_the_app() {
        use super::super::tests::{listed, request, say};
        const FILM: &str = "000000000000000000000000000000a1";
        const SONG: &str = "000000000000000000000000000000a2";
        thread_local!(static SIGN_IN: RefCell<Option<Arc<SignIn>>> = const { RefCell::new(None) });
        struct Real(std::sync::mpsc::Sender<&'static str>);
        impl Surroundings for Real {
            fn start_with_the_television(&self) -> bool { true }
            fn do_not_start_with_the_television(&self) { unreachable!("it is on") }
            fn open_the_app(&self) { self.0.send("opens the app").unwrap() }
            fn start_storage(&self) {}
            fn settings(&self) -> Settings { Settings::On(SIGN_IN.with_borrow(|sign_in| sign_in.clone().unwrap())) }
        }
        let _serial = nj_base::testlock::serial();
        if !nj_net::net::curl_ready() { return; }
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = crate::catalog::Origin::parse(&format!("http://{}", server.local_addr().unwrap())).unwrap();
        let user = Stored { server: origin.server_url(), user_id: "AB-12".into(), token: "sample".into(), ..Default::default() };
        let path = nj_base::paths::in_runtime_dir(&format!("connect-test-{}.sock", std::process::id()));
        let door = listen(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let (opens, opened) = std::sync::mpsc::channel();
        let (news, woken) = std::sync::mpsc::channel::<()>();
        let sign_in = Arc::new(SignIn { origin: origin.clone(), user, client_id: "client".into() });
        let program = std::thread::spawn(move || {
            SIGN_IN.set(Some(sign_in));
            let news = std::sync::Mutex::new(news);
            run(Real(opens), door, move || { let _ = news.lock().unwrap().send(()); }, || { let _ = woken.recv(); }, || 0);
        });

        let mut socket = listed(&server);
        for (id, kind) in [(SONG, "Audio"), (FILM, "Video")] {
            say(&mut socket, &format!(r#"{{"Data":{{"PlayCommand":"PlayNow","ItemIds":["{id}"]}},"MessageType":"Play"}}"#));
            let (mut asked, _) = server.accept().unwrap();
            assert!(request(&asked).starts_with(&format!("GET /Items/{id}?userId=AB-12 ")));
            let body = format!(r#"{{"Id":"{id}","Name":"A title","Type":"Movie","MediaType":"{kind}"}}"#);
            write!(asked, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
        assert_eq!(opened.recv_timeout(Duration::from_secs(20)), Ok("opens the app"));
        let mut app = BufReader::new(UnixStream::connect(&path).unwrap());
        let mut said = String::new();
        for line in [Line::Possible(true), Line::Title { user: "ab12".into(), play: Play { item: FILM.into(), ..Default::default() } }] {
            said.clear();
            app.read_line(&mut said).unwrap();
            assert_eq!(serde_json::from_str::<Line>(&said).unwrap(), line);
        }
        assert!(!said.contains("sample"), "the sign-in is not for the app");
        let mut rest = Vec::new();
        socket.read_to_end(&mut rest).unwrap();
        assert_eq!(rest.first(), Some(&0x88), "goodbye");
        assert!(opened.try_recv().is_err(), "a song opens nothing");

        app.get_ref().shutdown(std::net::Shutdown::Write).unwrap();
        for status in ["403 Forbidden", "401 Unauthorized"] { // the socket, then who the token belongs to
            let (mut asked, _) = server.accept().unwrap();
            request(&asked);
            write!(asked, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
        program.join().unwrap();
        assert!(has_ended(&mut app));
        crate::jf::seat::forget(&origin);
        let _ = std::fs::remove_file(&path);
    }
}
