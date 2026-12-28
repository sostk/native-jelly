//! **Has the television a network yet?** One that was just switched on or woken opens the app seconds
//! before it has. What is asked then goes unanswered, which says nothing about the server and is no
//! failure: the request waits for the network ([`patiently`]), for [`OPENING`] at most, and is asked
//! again as soon as there is one. Whatever else waits for another attempt after a failure stops
//! waiting at that moment too ([`returns`], which `super::retry::Retry` reads for every store).
//!
//! Whether there is a network is looked up in the system's routing table ([`way_to`]), not guessed from
//! how a request failed: when the app is opened, when a request went unanswered, and from then on once
//! a second until there is a way to the server, in one place ([`step`]).
use super::Origin;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

/// How long after the app was opened or brought back a request waits for the network. A television
/// that was just switched on has it seconds after the first app can be opened; this leaves room for a
/// slow one, and is over while somebody still waits for the page to say something.
const OPENING: Duration = Duration::from_secs(20);

/// How long a request is asked again once there is a way to the server. A network does not arrive in
/// one piece: the name service follows the address, and a server reached without encryption is sent
/// no credential before it has said who it is (`app::jf_login::step_plaintext`).
const ARRIVING: Duration = Duration::from_secs(5);

/// How often a request that waits is asked again without a sign that it would be answered.
const ASK_EVERY: Duration = Duration::from_secs(2);

/// How often [`step`] looks for a way to the server.
const LOOK_EVERY: Duration = Duration::from_secs(1);

#[cfg(not(test))]
static NETWORK: Network = Network::new(way_to, OPENING, ARRIVING);
// In tests there is a way to every server but the one a test names, whatever machine they run on.
#[cfg(test)]
static NETWORK: Network = Network::new(testing::way_to, OPENING, ARRIVING);

/// The app was opened or came back to the screen, and `server` is the one it will ask. On the thread
/// that runs the frames, which never waits in [`patiently`].
pub(crate) fn opened(server: Option<&Origin>) {
    NETWORK.opened(server.map(Origin::host));
}

/// Look for the network, if a request missed it. Once a frame; a look costs three system calls that
/// neither wait nor send anything.
pub(crate) fn step() {
    NETWORK.step(LOOK_EVERY);
}

/// The server has proved who it is and is sent its credential again: what went without it meanwhile
/// is asked anew.
pub(crate) fn reconnected() {
    NETWORK.came_back(&mut NETWORK.lock());
}

/// `ask`, on a worker, until `server` answers. `None`: it did not, although the television has a
/// network, or had long enough to get one.
pub(crate) fn patiently<T>(server: &Origin, ask: impl FnMut() -> Option<T>) -> Option<T> {
    NETWORK.patiently(server.host(), ask)
}

// Tests run beside each other: one that brings a network back must not end the waits of another.
#[cfg(test)]
thread_local!(static RETURNS: AtomicU32 = const { AtomicU32::new(0) });
#[cfg(not(test))]
static RETURNS: AtomicU32 = AtomicU32::new(0);

fn with_returns<T>(f: impl FnOnce(&AtomicU32) -> T) -> T {
    #[cfg(test)]
    return RETURNS.with(f);
    #[cfg(not(test))]
    return f(&RETURNS);
}

/// How often the way to the server has come back. A wait that began under another number is over.
pub(crate) fn returns() -> u32 {
    with_returns(|n| n.load(Ordering::Relaxed))
}

/// Does this television know a way to `host`? Connecting a datagram socket looks the way up in the
/// routing table and sends nothing.
///
/// What a name stands for only the network can say. For one, this asks for a way out over IPv4, which
/// a home network gives a television after its IPv6 addresses; the address asked about is reserved for
/// documentation. A network may have no such way: then a request that is answered says that there is
/// one ([`Lost::answered`]), and only a server that is away as well is reported [`OPENING`] late.
fn way_to(host: &str) -> bool {
    let to: IpAddr = host.parse().unwrap_or(Ipv4Addr::new(192, 0, 2, 1).into());
    let from: IpAddr = if to.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    use std::io::ErrorKind::{AddrNotAvailable, HostUnreachable, NetworkUnreachable};
    match UdpSocket::bind((from, 0)).and_then(|socket| socket.connect((to, 9))) {
        Ok(()) => true,
        // Any other refusal says nothing about the network.
        Err(e) => !matches!(e.kind(), NetworkUnreachable | HostUnreachable | AddrNotAvailable),
    }
}

struct Network {
    state: Mutex<State>,
    /// [`State::returns`] has moved.
    came_back: Condvar,
    way_to: fn(&str) -> bool,
    opening: Duration,
    arriving: Duration,
}

struct State {
    /// When the app was opened or last brought back, and the thread that runs its frames.
    opened: Option<(Instant, ThreadId)>,
    lost: Option<Lost>,
    returns: u32,
}

/// The server a request did not reach because there was no way to it.
struct Lost {
    host: String,
    looked: Instant,
    /// It has answered a request since, which is a better proof of a way than [`way_to`]'s.
    answered: bool,
    /// When there was a way again.
    back: Option<Instant>,
}

impl State {
    fn is_lost(&self, host: &str) -> bool {
        self.lost.as_ref().is_some_and(|lost| lost.host == host && lost.back.is_none())
    }

    fn lose(&mut self, host: &str) {
        if !self.is_lost(host) {
            nj_base::eventlog::log("network: the television has no way to the server yet");
            self.lost = Some(Lost { host: host.to_owned(), looked: Instant::now(), answered: false, back: None });
        }
    }
}

impl Network {
    const fn new(way_to: fn(&str) -> bool, opening: Duration, arriving: Duration) -> Self {
        let state = State { opened: None, lost: None, returns: 0 };
        Self { state: Mutex::new(state), came_back: Condvar::new(), way_to, opening, arriving }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn opened(&self, host: Option<&str>) {
        let missing = host.filter(|host| !(self.way_to)(host));
        let mut state = self.lock();
        state.opened = Some((Instant::now(), std::thread::current().id()));
        if let Some(host) = missing {
            state.lose(host);
        }
    }

    fn step(&self, look_every: Duration) {
        let mut state = self.lock();
        let Some(lost) = state.lost.as_mut().filter(|lost| lost.back.is_none()) else { return };
        if !lost.answered {
            if lost.looked.elapsed() < look_every {
                return;
            }
            lost.looked = Instant::now();
            if !(self.way_to)(&lost.host) {
                return;
            }
        }
        lost.back = Some(Instant::now());
        nj_base::eventlog::log("network: there is a way to the server — asking it again");
        self.came_back(&mut state);
    }

    /// On the thread that runs the frames, where the waits are counted.
    fn came_back(&self, state: &mut State) {
        state.returns = state.returns.wrapping_add(1);
        with_returns(|n| n.fetch_add(1, Ordering::Relaxed));
        self.came_back.notify_all();
    }

    fn patiently<T>(&self, host: &str, mut ask: impl FnMut() -> Option<T>) -> Option<T> {
        loop {
            let returns = self.lock().returns;
            if let Some(answer) = ask() {
                if let Some(lost) = self.lock().lost.as_mut().filter(|lost| lost.host == host) {
                    lost.answered = true;
                }
                return Some(answer);
            }
            if !self.wait(host, returns) {
                return None;
            }
        }
    }

    /// Nothing answered what was asked of `host` when the way had come back `returns` times. Wait
    /// until it is time to ask again, or `false` at once: the failure stands.
    fn wait(&self, host: &str, returns: u32) -> bool {
        let missing = !(self.way_to)(host);
        let mut state = self.lock();
        // Never in a replay, whose waits are those of the recording.
        let Some((opened, frames)) = state.opened else { return false };
        if missing {
            state.lose(host);
        }
        let Some(lost) = state.lost.as_ref().filter(|lost| lost.host == host) else { return false };
        let left = match lost.back {
            None => self.opening.saturating_sub(opened.elapsed()),
            Some(back) => self.arriving.saturating_sub(back.elapsed()),
        };
        if left.is_zero() || frames == std::thread::current().id() {
            return false;
        }
        drop(self.came_back.wait_timeout_while(state, left.min(ASK_EVERY), |state| state.returns == returns));
        true
    }
}

/// Test seam: a television with or without a network, and a server for it. Hold
/// [`nj_base::testlock::serial`].
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    static NO_WAY_TO: Mutex<Option<String>> = Mutex::new(None);

    pub(super) fn way_to(host: &str) -> bool {
        NO_WAY_TO.lock().unwrap_or_else(|e| e.into_inner()).as_deref() != Some(host)
    }

    fn set_no_way_to(host: Option<&str>) {
        *NO_WAY_TO.lock().unwrap_or_else(|e| e.into_inner()) = host.map(str::to_owned);
    }

    /// The television the app has just been opened on, by this thread. Dropped, it leaves the next
    /// test an app that was never opened.
    pub(crate) struct Television;

    impl Television {
        pub(crate) fn without_network(server: &Origin) -> Self {
            set_no_way_to(Some(server.host()));
            opened(Some(server));
            Self
        }

        pub(crate) fn with_network(server: &Origin) -> Self {
            opened(Some(server));
            Self
        }

        /// The network is there, and the frame that looks for it has noticed.
        pub(crate) fn gets_a_network(&self) {
            set_no_way_to(None);
            NETWORK.step(Duration::ZERO);
        }

        /// The app was opened so long ago that nothing waits for the network any more.
        pub(crate) fn has_waited(&self) {
            let mut state = NETWORK.lock();
            let opened = state.opened.as_mut().expect("opened");
            opened.0 = opened.0.checked_sub(OPENING).expect("a clock older than the wait");
        }
    }

    impl Drop for Television {
        fn drop(&mut self) {
            set_no_way_to(None);
            let mut state = NETWORK.lock();
            (state.opened, state.lost) = (None, None);
        }
    }

    /// A server on this machine that has a name of its own, so that no other test's is meant by it.
    /// It answers nobody before it is [`Self::up`], and without a credential only says who it is.
    pub(crate) struct Server { pub(crate) origin: Origin, up: Arc<AtomicBool>, asked: Arc<Mutex<Vec<String>>> }

    impl Server {
        /// `answer` has the JSON for a path.
        pub(crate) fn start(answer: fn(&str) -> String) -> Self {
            use std::io::{Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = Origin::parse(&format!("http://localhost:{}", listener.local_addr().unwrap().port())).unwrap();
            let server = Self { origin, up: Default::default(), asked: Default::default() };
            let (up, asked) = (server.up.clone(), server.asked.clone());
            let answering = nj_base::task::spawn_small("test server", move || {
                for connection in listener.incoming() {
                    let Ok(mut connection) = connection else { return };
                    let mut request = [0; 4096];
                    let n = connection.read(&mut request).unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..n]).into_owned();
                    let path = request.split(' ').nth(1).unwrap_or("");
                    let status = if path == "/System/Info/Public" || request.contains("Token=") { "200 OK" } else { "401 Unauthorized" };
                    let body = answer(path);
                    asked.lock().unwrap().push(request);
                    if up.load(Ordering::SeqCst) {
                        let _ = write!(connection, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    }
                }
            });
            assert!(answering);
            server
        }

        pub(crate) fn up(&self) { self.up.store(true, Ordering::SeqCst); }

        pub(crate) fn requests(&self) -> Vec<String> { self.asked.lock().unwrap().clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    const LONG: Duration = Duration::from_secs(60);
    const HOST: &str = "192.0.2.10";

    /// Ask `HOST`, on a worker, for something nobody answers before `answers` is set. `meanwhile`
    /// runs once it was asked for the first time. The answer, how often it was asked for and how
    /// long that took.
    fn ask(network: &Network, answers: &AtomicBool, meanwhile: impl FnOnce()) -> (Option<()>, u32, Duration) {
        let (first, asked_first) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let asked = s.spawn(move || {
                let (began, mut asked) = (Instant::now(), 0);
                let answer = network.patiently(HOST, || {
                    let answer = answers.load(Ordering::SeqCst).then_some(());
                    asked += 1;
                    let _ = first.send(());
                    answer
                });
                (answer, asked, began.elapsed())
            });
            asked_first.recv().unwrap();
            meanwhile();
            asked.join().unwrap()
        })
    }

    #[test]
    fn a_request_waits_for_the_network_and_is_asked_again_when_it_is_there() {
        static THERE: AtomicBool = AtomicBool::new(false);
        let network = Network::new(|_| THERE.load(Ordering::SeqCst), LONG, LONG);
        network.opened(Some(HOST));
        let answers = AtomicBool::new(false);
        let before = returns();
        let (answer, asked, took) = ask(&network, &answers, || {
            std::thread::sleep(Duration::from_millis(100));
            network.step(Duration::ZERO);
            assert_eq!(returns(), before, "there is none yet");
            THERE.store(true, Ordering::SeqCst);
            answers.store(true, Ordering::SeqCst);
            network.step(LONG);
            assert_eq!(returns(), before, "it was looked for a moment ago");
            network.step(Duration::ZERO);
        });
        assert_eq!((answer, asked), (Some(()), 2));
        assert!(took >= Duration::from_millis(100) && took < ASK_EVERY, "{took:?}");
        assert_eq!(returns(), before + 1, "and every other wait is over");
        network.step(Duration::ZERO);
        assert_eq!(returns(), before + 1, "once");
    }

    #[test]
    fn a_television_that_gets_no_network_is_told_after_the_limit() {
        let limit = Duration::from_millis(200);
        let network = Network::new(|_| false, limit, LONG);
        let open = || { let began = Instant::now(); network.opened(Some(HOST)); began };
        let began = open();
        assert!(ask(&network, &AtomicBool::new(false), || {}).0.is_none());
        assert!((limit..limit * 5).contains(&began.elapsed()), "{:?}", began.elapsed());
        let (answer, asked, _) = ask(&network, &AtomicBool::new(false), || {});
        assert_eq!((answer, asked), (None, 1), "from then on a failure is one at once");
        let began = open();
        ask(&network, &AtomicBool::new(false), || {});
        assert!(began.elapsed() >= limit, "until the app is opened again");
    }

    /// The error of a server that is off must not come later than it did.
    #[test]
    fn a_server_that_is_away_is_not_waited_for() {
        let network = Network::new(|_| true, LONG, LONG);
        network.opened(Some(HOST));
        let (answer, asked, _) = ask(&network, &AtomicBool::new(false), || {});
        assert_eq!((answer, asked), (None, 1));
    }

    #[test]
    fn a_server_that_is_away_when_the_network_arrives_is_waited_for_a_moment_only() {
        static THERE: AtomicBool = AtomicBool::new(false);
        let moment = Duration::from_millis(200);
        let network = Network::new(|_| THERE.load(Ordering::SeqCst), LONG, moment);
        network.opened(Some(HOST));
        let (answer, asked, took) = ask(&network, &AtomicBool::new(false), || {
            std::thread::sleep(Duration::from_millis(50));
            THERE.store(true, Ordering::SeqCst);
            network.step(Duration::ZERO);
        });
        assert!(answer.is_none() && asked > 1 && took >= moment && took < moment * 5, "{asked} times in {took:?}");
    }

    /// A server that is named, in a network without a way out over IPv4: [`way_to`] sees none.
    #[test]
    fn an_answer_is_proof_of_a_network_too() {
        let network = Network::new(|_| false, LONG, LONG);
        network.opened(Some(HOST));
        let before = returns();
        assert!(ask(&network, &AtomicBool::new(true), || {}).0.is_some());
        network.step(LONG);
        assert_eq!(returns(), before + 1);
    }

    #[test]
    fn the_thread_that_runs_the_frames_never_waits() {
        let network = Network::new(|_| false, LONG, LONG);
        network.opened(Some(HOST));
        assert!(network.patiently(HOST, || None::<()>).is_none());
    }

    /// A server on this machine, as the simulator's are, needs no network.
    #[test]
    fn there_is_a_way_to_this_machine() {
        assert!(way_to("127.0.0.1"));
        if std::net::TcpListener::bind("[::1]:0").is_ok() {
            assert!(way_to("::1"));
        }
    }
}
