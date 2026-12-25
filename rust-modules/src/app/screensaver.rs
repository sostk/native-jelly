//! **The in-app screensaver** (Settings, System, *Screensaver*), for televisions whose own does not
//! cover a foreground native app: there a page left open would stay lit for as long as the television is
//! on. webOS 4.10 is one; webOS 11 has one that does (`app::boot::construct` has the measurements). This
//! one does not ask which: where both exist, the shorter wait comes first, and the television's is drawn on
//! top without the app being told.
//!
//! After the chosen wait without a key or pointer event the page gives way to artwork of the viewer's own
//! films and series, or to the app's name where there is none to show ([`slides`]). It never starts while a
//! video plays; a paused one counts as an idle page.
//!
//! The page underneath is not told: it is only not drawn, so its focus, scroll position and paused
//! picture are what they were. The event that ends the screensaver goes no further
//! ([`Screensaver::takes`]).

use super::*;
use crate::player::PlaybackState;

mod slides;
use slides::{Scene, Slides, Viewer};

/// The longest silence inside one gesture that began by ending the screensaver: a held key repeats and
/// a moving pointer reports well within it.
const GESTURE_GAP_MS: u32 = crate::ui::hold::FIRST_REPEAT_MS + crate::ui::hold::MAX_REPEAT_GAP_MS;

pub(super) struct Screensaver {
    /// Time without input or video, counted frame by frame: a difference of two stamps would start
    /// over when the 32-bit millisecond clock wraps.
    idle_ms: u32,
    /// The previous frame's clock and the input stamp it saw.
    last_tick: Option<(u32, u32)>,
    shown: bool,
    /// What it shows, while it is shown and until its pictures are let go of.
    slides: Option<Slides>,
    drawn: Option<Scene>,
    /// What ended the screensaver, and when it was last heard from: the rest of that gesture is not
    /// aimed at the page either.
    waking: Option<(Waking, u32)>,
    /// dev: `/tmp/nativejelly-screensaver=<seconds>` replaces the setting's wait.
    test_wait_ms: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Waking {
    /// Until it comes up, its `(sym, wcode)` pair.
    Key((u32, u32)),
    /// Until it rests. `click` is when it ended the screensaver, until the button has come up: one click is
    /// part of it.
    Pointer { click: Option<u32> },
}

impl Screensaver {
    pub(super) fn new() -> Self {
        let test_wait_ms = nj_base::devtrig::read("screensaver").and_then(|s| s.trim().parse::<u32>().ok()).map(|s| s * 1000);
        Self { idle_ms: 0, last_tick: None, shown: false, slides: None, drawn: None, waking: None, test_wait_ms }
    }

    pub(super) fn shown(&self) -> bool {
        self.shown
    }

    /// One iteration's decision whether it is up. `wait_ms` is `None` while the setting is off.
    fn tick(&mut self, now: u32, last_input: u32, held: bool, wait_ms: Option<u32>) {
        self.idle_ms = match self.last_tick {
            _ if held => 0,
            Some((at, input)) if input == last_input => self.idle_ms.saturating_add(now.wrapping_sub(at)),
            _ => 0,
        };
        self.last_tick = Some((now, last_input));
        let wanted = !held && self.test_wait_ms.or(wait_ms).is_some_and(|wait| self.idle_ms >= wait);
        if wanted != self.shown {
            self.shown = wanted;
            log(if wanted { "screensaver: shown" } else { "screensaver: ended" });
        }
    }

    /// Bring the picture to `now`; true when a frame is owed.
    fn compose(&mut self, now: u32, library: &mut dyn slides::Library, viewer_chosen: bool) -> bool {
        if self.shown {
            self.slides.get_or_insert_with(|| Slides::new(now)).step(now, library, viewer_chosen);
        } else if let Some(slides) = self.slides.take() {
            slides.end(library);
        }
        let scene = self.slides.as_ref().map(|s| s.scene(now));
        let changed = scene != self.drawn;
        self.drawn = scene;
        changed
    }

    /// Whether the screensaver keeps this input event from the page. A press, a pointer move or a wheel
    /// tick ends it and stops here; so does the rest of that gesture.
    fn takes(&mut self, event: Input, now: u32) -> bool {
        if let Some((waking, at)) = self.waking {
            let same = now.wrapping_sub(at) <= GESTURE_GAP_MS;
            match (waking, event) {
                (Waking::Key(k), Input::Key { key, down: false, .. }) if k == key => { self.waking = None; return true; }
                (Waking::Key(k), Input::Key { key, repeat: true, .. }) if k == key && same => {
                    self.waking = Some((waking, now));
                    return true;
                }
                (Waking::Pointer { .. }, Input::Move) if same => { self.waking = Some((waking, now)); return true; }
                // Pressing the button shakes the remote, so the click that was meant to end the
                // screensaver comes just after a move did. Too early to be aimed at the page.
                (Waking::Pointer { click: Some(at) }, Input::Click) if now.wrapping_sub(at) <= GESTURE_GAP_MS => return true,
                // The next click is the page's; letting go shakes the pointer once more.
                (Waking::Pointer { .. }, Input::Release) => {
                    self.waking = Some((Waking::Pointer { click: None }, now));
                    return true;
                }
                // …and a key's press shakes it too: that moves nothing, and the key is still down.
                (Waking::Key(_), Input::Move) if same => return true,
                (_, Input::Key { key: (_, WCODE_POINTER_HIDDEN), .. }) => {}
                // A press of anything else, or a pointer that moves again after a rest, is a new gesture.
                (_, Input::Key { down: true, .. }) | (Waking::Pointer { .. }, Input::Move | Input::Click) => self.waking = None,
                _ => {}
            }
        }
        if !self.shown() {
            return false;
        }
        let waking = match event {
            // The remote reporting that its pointer hid itself: nobody touched anything.
            Input::Key { key: (_, WCODE_POINTER_HIDDEN), .. } => return true,
            // The end of something that began before the screensaver did; the loop still clears it.
            Input::Key { down: false, .. } | Input::Release => return false,
            Input::Key { key, .. } => Some((Waking::Key(key), now)),
            Input::Move | Input::Click => Some((Waking::Pointer { click: Some(now) }, now)),
            Input::Text => None,
        };
        self.waking = waking;
        self.shown = false;
        log("screensaver: ended by input");
        true
    }
}

/// An input event as the screensaver sees it. A key is its `(sym, wcode)` pair.
#[derive(Clone, Copy)]
enum Input {
    Key { key: (u32, u32), down: bool, repeat: bool },
    /// Pointer motion or a wheel tick.
    Move,
    Click,
    Release,
    Text,
}

fn classify_event(ev: &[u8], et: u32) -> Option<Input> {
    Some(match et {
        SDL_KEYDOWN | SDL_KEYUP => {
            let (state, wcode, sym) = decode_key(ev);
            Input::Key { key: (sym, wcode), down: state & 0xff == 1, repeat: state & 0x100 != 0 }
        }
        SDL_MOUSEMOTION | SDL_MOUSEWHEEL => Input::Move,
        SDL_MOUSEBUTTONDOWN => Input::Click,
        SDL_MOUSEBUTTONUP => Input::Release,
        SDL_TEXTINPUT | SDL_TEXTEDITING => Input::Text,
        _ => return None,
    })
}

/// The ingest seam: whether the polled event in `app.ev` ended (or belongs to the end of) the
/// screensaver and must reach nothing else.
pub(super) fn takes_event(app: &mut App, et: u32) -> bool {
    let now = clock::now();
    if !classify_event(&app.ev, et).is_some_and(|event| app.screensaver.takes(event, now)) {
        return false;
    }
    if !app.screensaver.shown() {
        app.last_input = now;
        if et == SDL_MOUSEMOTION {
            // Where the pointer has got to is where its next, own movement starts.
            app.ptr.prev_mx = -1.0;
            app.ptr.prev_my = -1.0;
            app.ptr.last_motion = now;
            app.ptr.cur_hidden = false;
        }
        nj_machine::idle::invalidate();
    }
    true
}

/// A video is on screen or on its way there: anything but a stopped, failed or paused session.
fn video_running(ps: &crate::route::PlaybackSession) -> bool {
    !matches!(crate::player::state(ps), PlaybackState::Idle | PlaybackState::Error)
        && !crate::player::lifecycle::viewer_paused()
}

/// The loop's step, before the present decision.
pub(super) fn tick(app: &mut App, now: u32) {
    let held = video_running(&app.player.session)
        || app.hold.holding()
        // In the background nobody sees it, and it would go on asking for pictures.
        || !app.window_activity.allow_present(true)
        // A recording replays frame for frame whatever the wait is set to.
        || app.boot_initial.is_some() || !matches!(app.rec, super::recorder::Recplay::Off);
    let wait_ms = crate::catalog::session::peek().screensaver.wait_ms();
    app.screensaver.tick(now, app.last_input, held, wait_ms);
    if !app.screensaver.shown && app.screensaver.slides.is_none() {
        return;
    }
    // Nobody's library on the pages before a viewer is chosen, or before they have chosen theirs.
    let viewer_chosen = !matches!(app.route(), AppArg::Login | AppArg::Profiles | AppArg::Onboard);
    let mut library = Viewer::on(app.bridge.browse_directory());
    if app.screensaver.compose(now, &mut library, viewer_chosen) {
        nj_machine::idle::invalidate();
    }
}

/// The whole frame while shown, instead of the page's. Opaque, so a paused picture on the video plane
/// under this surface is covered too.
pub(super) unsafe fn draw(app: &App) {
    glClearColor(0.0, 0.0, 0.0, 1.0);
    glClear(GL_COLOR_BUFFER_BIT);
    if let (Some(slides), Some(scene)) = (&app.screensaver.slides, &app.screensaver.drawn) {
        slides.draw(crate::ui::Painter::root(), scene);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: u32 = 300_000;
    const OK: (u32, u32) = (13, 0);

    fn saver() -> Screensaver {
        Screensaver { idle_ms: 0, last_tick: None, shown: false, slides: None, drawn: None, waking: None, test_wait_ms: None }
    }
    /// One shown since `at`, after a whole wait.
    fn shown_at(at: u32) -> Screensaver {
        let mut s = saver();
        s.tick(at.wrapping_sub(WAIT), 0, false, Some(WAIT));
        s.tick(at, 0, false, Some(WAIT));
        assert!(s.shown());
        s
    }
    fn key(key: (u32, u32), down: bool, repeat: bool) -> Input {
        Input::Key { key, down, repeat }
    }

    #[test]
    fn it_starts_after_the_wait_and_not_a_moment_before() {
        let mut s = saver();
        s.tick(1_000, 1_000, false, Some(WAIT));
        s.tick(1_000 + WAIT - 1, 1_000, false, Some(WAIT));
        assert!(!s.shown());
        s.tick(1_000 + WAIT, 1_000, false, Some(WAIT));
        assert!(s.shown());
    }

    #[test]
    fn off_never_starts_it_and_a_shorter_wait_applies_at_once() {
        let mut s = saver();
        s.tick(0, 0, false, None);
        s.tick(WAIT * 10, 0, false, None);
        assert!(!s.shown());
        s.tick(WAIT * 10, 0, false, Some(60_000));
        assert!(s.shown());
        s.tick(WAIT * 10 + 16, 0, false, None);
        assert!(!s.shown());
    }

    /// Two hours of film without a key, then the end of it: the page it returns to gets a whole wait.
    #[test]
    fn a_video_holds_it_off_and_the_wait_starts_when_the_video_stops() {
        let mut s = saver();
        let end = 7_200_000;
        for now in (0..=end).step_by(1_000) {
            s.tick(now, 0, true, Some(WAIT));
            assert!(!s.shown());
        }
        s.tick(end + WAIT - 1, 0, false, Some(WAIT));
        assert!(!s.shown());
        s.tick(end + WAIT, 0, false, Some(WAIT));
        assert!(s.shown());
        s.tick(end + WAIT + 16, 0, true, Some(WAIT));
        assert!(!s.shown(), "a video that starts by itself ends it");
    }

    /// The 32-bit clock wraps every 49.7 days; a television left alone that long keeps its screensaver,
    /// and one switched on that long still gets it.
    #[test]
    fn the_millisecond_clock_wraps_without_ending_or_delaying_it() {
        let mut s = saver();
        let start = u32::MAX - 1_000;
        s.tick(start, start, false, Some(WAIT));
        s.tick(start.wrapping_add(WAIT - 1), start, false, Some(WAIT));
        assert!(!s.shown());
        let mut now = start.wrapping_add(WAIT);
        s.tick(now, start, false, Some(WAIT));
        for hour in 0..24 * 60 {
            assert!(s.shown(), "hour {hour}");
            now = now.wrapping_add(3_600_000);
            s.tick(now, start, false, Some(WAIT));
        }
        s.tick(now, now, false, Some(WAIT));
        assert!(!s.shown(), "an input");
        s.tick(now.wrapping_add(WAIT), now, false, Some(WAIT));
        assert!(s.shown(), "and a whole wait after it, at any uptime");
    }

    #[test]
    fn the_key_that_ends_it_goes_nowhere_and_the_next_press_does() {
        let mut s = shown_at(WAIT);
        assert!(s.takes(key(OK, true, false), WAIT));
        assert!(!s.shown());
        for i in 1..=50 {
            assert!(s.takes(key(OK, true, true), WAIT + i * 100), "its repeats, however long it is held");
        }
        assert!(s.takes(key(OK, false, false), WAIT + 5_050), "its key-up");
        assert!(!s.takes(key(OK, true, false), WAIT + 5_100), "the next press is the page's");
        assert!(!s.takes(key(OK, false, false), WAIT + 5_200));
    }

    /// Pressing a key shakes the remote: the movement neither reaches the page nor lets the held key
    /// through, and nor does the pointer hiding again.
    #[test]
    fn a_pointer_event_during_the_ending_press_does_not_free_the_held_key() {
        let mut s = shown_at(WAIT);
        assert!(s.takes(key(OK, true, false), WAIT));
        assert!(s.takes(Input::Move, WAIT + 20));
        s.takes(key((0, WCODE_POINTER_HIDDEN), true, false), WAIT + 40);
        for i in 5..20 {
            assert!(s.takes(key(OK, true, true), WAIT + i * 100));
            assert!(s.takes(Input::Move, WAIT + i * 100 + 50));
        }
        assert!(s.takes(key(OK, false, false), WAIT + 2_000));
        assert!(!s.takes(Input::Move, WAIT + 2_016), "the pointer is the page's again");
    }

    /// The driver may lose the key-up, and may then stamp the next press as a repeat.
    #[test]
    fn a_lost_key_up_costs_no_later_press() {
        for repeat in [false, true] {
            let mut s = shown_at(WAIT);
            assert!(s.takes(key(OK, true, false), WAIT));
            assert!(!s.takes(key(OK, true, repeat), WAIT + 2_000), "a press of the same key");
            assert!(!s.takes(key(OK, true, true), WAIT + 2_100), "and its own repeats");
            assert!(!s.takes(key(OK, false, false), WAIT + 2_200));
        }
        let mut s = shown_at(WAIT);
        assert!(s.takes(key(OK, true, false), WAIT));
        assert!(!s.takes(key((27, 0), true, false), WAIT + 100), "or of another one");
        assert!(!s.takes(key(OK, false, false), WAIT + 200));
    }

    /// Picking the remote up is one long movement: all of it is spent, and the next one moves the pointer.
    #[test]
    fn a_pointer_movement_is_spent_until_the_pointer_rests() {
        let mut s = shown_at(WAIT);
        for i in 0..100 {
            assert!(s.takes(Input::Move, WAIT + i * 16));
        }
        assert!(!s.shown());
        assert!(!s.takes(Input::Move, WAIT + 1_600 + GESTURE_GAP_MS + 1));
        assert!(!s.takes(Input::Move, WAIT + 1_600 + GESTURE_GAP_MS + 17));

        let mut s = shown_at(WAIT);
        assert!(s.takes(Input::Move, WAIT));
        assert!(!s.takes(key(OK, true, false), WAIT + 16), "a key is a press of its own");
        let mut s = shown_at(WAIT);
        assert!(s.takes(Input::Click, WAIT));
        assert!(s.takes(Input::Release, WAIT + 100), "the click's own release");
        assert!(!s.takes(Input::Click, WAIT + GESTURE_GAP_MS + 1), "a later click is the page's");
        assert!(!s.takes(Input::Release, WAIT + GESTURE_GAP_MS + 100));

        let mut s = shown_at(WAIT);
        assert!(s.takes(Input::Move, WAIT));
        assert!(s.takes(Input::Click, WAIT + 30), "the button that shook the pointer");
        assert!(s.takes(Input::Release, WAIT + 90));
        let mut s = shown_at(WAIT);
        for i in 0..100 {
            assert!(s.takes(Input::Move, WAIT + i * 16));
        }
        assert!(!s.takes(Input::Click, WAIT + 1_600), "aimed at something since");
    }

    /// A second click right after the one that ended it, to play a paused film on: the page gets it. The
    /// pointer's shaking in between is spent, whether the click or a move before it ended the screensaver.
    #[test]
    fn after_the_button_came_up_the_next_click_is_the_pages() {
        for moved_first in [false, true] {
            let mut s = shown_at(WAIT);
            if moved_first { assert!(s.takes(Input::Move, WAIT)); }
            assert!(s.takes(Input::Click, WAIT + 20));
            assert!(s.takes(Input::Release, WAIT + 100));
            assert!(s.takes(Input::Move, WAIT + 120), "the shaking of letting go");
            assert!(!s.takes(Input::Click, WAIT + 300), "moved_first={moved_first}");
            assert!(!s.takes(Input::Release, WAIT + 380));
        }
    }

    #[test]
    fn the_pointer_hiding_and_an_old_release_do_not_end_it() {
        let mut s = shown_at(WAIT);
        assert!(s.takes(key((0, WCODE_POINTER_HIDDEN), true, false), WAIT));
        assert!(!s.takes(key(OK, false, false), WAIT));
        assert!(!s.takes(Input::Release, WAIT));
        assert!(s.shown());
    }
}
