//! UP from a page into the top bar lands on the tab of the page that is shown, on every page that
//! wears the bar and from whatever element of it the press comes. Driven through the real pages,
//! the published bar and the focus engine.

use super::*;
use super::test_support::{frame, tick};
use crate::catalog::ServerId;
use crate::stores::browse::BrowseCmd;

/// A signed-in Jellyfin server with a film and a show library, three titles in the billboard and a
/// channel on now, so that the bar offers every tab there is but Others. Its address answers nothing.
pub(in crate::app) struct SignedIn {
    pub(in crate::app) sid: ServerId,
    other: ServerId,
    origin: &'static crate::catalog::Origin,
    _signin: crate::jf::preferences::LiveSignInForTest,
    _session: crate::catalog::session::TempSession,
}

impl Drop for SignedIn {
    fn drop(&mut self) {
        crate::jf::seat::forget(self.origin);
        crate::catalog::reset_servers_for_test();
    }
}

impl SignedIn {
    pub(in crate::app) fn new() -> Self {
        let session = crate::catalog::session::TempSession::new("top-bar-entry");
        session.watching("u-top-bar-entry");
        crate::catalog::reset_servers_for_test();
        let sid = crate::catalog::register_for_test("bar-own", "127.0.0.1", 9, "synthetic-token", "fixture");
        let other = crate::catalog::register_for_test("bar-other", "127.0.0.1", 10, "synthetic-token", "fixture");
        crate::catalog::set_current(sid);
        let origin = crate::catalog::client_for(sid).unwrap().origin();
        crate::jf::seat::register_with(origin, Default::default());
        let signin = crate::jf::preferences::LiveSignInForTest::new(&origin.server_url(), "viewer");
        Self { sid, other, origin, _signin: signin, _session: session }
    }

    /// What the server has, as already read. `shelves` are those of `section`, the library on show.
    pub(in crate::app) fn fill(&self, rig: &mut Bridge, section: usize, shelves: &[&str]) {
        rig.stores.browse.borrow_mut().seed_registered_table_for_test([self.sid, self.other]);
        rig.refresh_browse_directory();
        rig.stores.hubs.seed_for_directory_test(self.sid, 3, crate::catalog_fetch::HubState::Ready, rig.directory.view());
        rig.stores.hubs.seed_live_shelf_for_test(rig.directory.view());
        rig.browse_run(BrowseCmd::SetCur(section));
        let mut browse = rig.stores.browse.borrow_mut();
        browse.seed_items_for_test(24);
        browse.seed_shelves_for_test(section, shelves, 12);
    }
}

struct Viewer {
    d: Dispatcher<AppHost>,
    rig: Bridge,
    sid: ServerId,
    page: AppArg,
    now: u32,
    _signed_in: SignedIn,
}

impl Viewer {
    /// Standing on `page`; `section` is the library a Library page shows.
    fn on(page: impl FnOnce(ServerId) -> AppArg, section: usize) -> Self {
        Self::with_shelves(page, section, &["home.continue", "home.recent"])
    }

    fn with_shelves(page: impl FnOnce(ServerId) -> AppArg, section: usize, shelves: &[&str]) -> Self {
        let signed_in = SignedIn::new();
        let sid = signed_in.sid;
        let mut rig = Bridge::for_test(|| 0);
        signed_in.fill(&mut rig, section, shelves);
        let mut viewer = Self { d: Dispatcher::new(), rig, sid, page: page(sid), now: 0, _signed_in: signed_in };
        viewer.settle();
        viewer
    }

    fn settle(&mut self) { for _ in 0..80 { self.frame(vec![]); } }

    /// One frame of the application, whatever page is on show.
    fn step(&mut self, inputs: Vec<InputEvent<u32>>) {
        self.now += 1;
        super::frame(&mut self.d, &mut self.rig, tick(self.now), inputs);
    }

    fn frame(&mut self, inputs: Vec<InputEvent<u32>>) {
        self.now += 1;
        frame(&mut self.d, &mut self.rig, self.page.clone(), tick(self.now), inputs);
    }

    fn press(&mut self, key: Key) -> u32 {
        self.frame(script_key(key, tick(self.now + 1)));
        self.focus()
    }

    fn focus(&self) -> u32 { self.d.focus().expect("something is focused").elem }

    /// Whether focus is on the page rather than on the bar above it.
    fn on_page(&self) -> bool { self.focus() < crate::ui::dispatch::STRIP_BASE }

    fn bar(&self) -> Vec<u32> { self.d.nav.tabs.strip.iter().map(|member| member.elem).collect() }

    /// Put focus on `elem` of the page, as a pointer would.
    fn stand_on(&mut self, elem: u32) {
        let entry = self.d.nav.top_page().unwrap().id;
        self.d.set_focus(Some(FocusKey { entry, elem }));
        self.settle();
        assert_eq!(self.focus(), elem, "the page keeps the focus it was given");
    }

    /// Replace the page's screen by one that already shows something: its own read has no server.
    fn show(&mut self, screen: impl FnOnce(nj_machine::machine::EntryId, ServerId) -> Box<dyn Screen<AppHost>>) {
        let sid = self.sid;
        let page = self.d.nav.tabs.stack.entries.last_mut().unwrap();
        let entry = page.id;
        page.inst.as_mut().unwrap().screen = screen(entry, sid);
    }

    /// UP from every element of `from` lands on `tab`.
    fn up_lands_on(&mut self, from: &[u32], tab: HomeTab) {
        assert!(self.bar().contains(&tab.strip_elem()), "premise: the bar has the tab: {:?}", self.bar());
        for &elem in from {
            self.stand_on(elem);
            assert_eq!(self.press(Key::Up), tab.strip_elem(), "UP from element {elem}, {tab:?}");
        }
    }
}

/// The first and the last wholly visible element of the row that holds the focus.
fn ends_of_row(viewer: &mut Viewer) -> [u32; 2] {
    let first = viewer.focus();
    let mut last = first;
    for _ in 0..4 { last = viewer.press(Key::Right); }
    viewer.settle();
    assert_ne!(first, last, "premise: the row is walkable");
    [first, last]
}

/// Reported from a TV shows library: BACK leads to the first card of Continue Watching, and UP from
/// there put the focus on the account at the left end of the bar, which stands above that card.
#[test]
fn up_from_a_librarys_first_shelf_after_back_lands_on_that_librarys_tab() {
    let _serial = nj_base::testlock::serial();
    for (section, tab) in [(0, HomeTab::Movies), (1, HomeTab::Shows)] {
        let mut viewer = Viewer::on(|_| AppArg::Library, section);
        let first = viewer.focus();
        for _ in 0..4 { viewer.press(Key::Down); }
        viewer.settle();
        assert_ne!(viewer.focus(), first, "premise: the viewer went down the page");
        viewer.press(Key::Back);
        viewer.settle();
        assert_eq!(viewer.focus(), first, "premise: BACK leads to the first card of the first shelf");
        assert_eq!(viewer.press(Key::Up), tab.strip_elem(), "{tab:?}");
        assert_eq!(viewer.press(Key::Left), viewer.bar()[viewer.bar().iter().position(|e| *e == tab.strip_elem()).unwrap() - 1],
            "LEFT walks on from there");
    }
}

#[test]
fn up_lands_on_the_pages_own_tab_from_either_end_of_every_page_with_a_bar() {
    use crate::screens::{favourites::FavouritesScreen, livetv::LiveTvScreen};
    let _serial = nj_base::testlock::serial();
    for (section, tab) in [(0, HomeTab::Movies), (1, HomeTab::Shows)] {
        let mut viewer = Viewer::on(|_| AppArg::Library, section);
        let ends = ends_of_row(&mut viewer);
        viewer.up_lands_on(&ends, tab);
    }

    let mut viewer = Viewer::on(|_| AppArg::Home, 0);
    let play = viewer.focus();
    let info = viewer.press(Key::Right);
    assert_ne!(play, info, "premise: the billboard has two controls");
    viewer.up_lands_on(&[play, info], HomeTab::Home);
    assert_eq!(viewer.press(Key::Down), play, "DOWN goes back to the billboard");

    let mut viewer = Viewer::on(|_| AppArg::Search, 0);
    let field = viewer.focus();
    viewer.up_lands_on(&[field], HomeTab::Search);

    let mut viewer = Viewer::on(|sid| AppArg::Playlists { sid, item: None }, 0);
    while viewer.on_page() { viewer.press(Key::Up); }
    let create = viewer.press(Key::Down);
    viewer.up_lands_on(&[create], HomeTab::Playlists);

    let mut viewer = Viewer::on(|sid| AppArg::LiveTv { sid }, 0);
    viewer.show(|entry, sid| Box::new(LiveTvScreen::with_channels_for_test(entry, sid, 12)));
    viewer.press(Key::Down);
    let views = viewer.press(Key::Up);
    let favourites = { viewer.press(Key::Right); viewer.press(Key::Right) };
    assert_ne!(views, favourites, "premise: the switches above the channels are walkable");
    viewer.up_lands_on(&[views, favourites], HomeTab::LiveTv);

    let mut viewer = Viewer::on(|sid| AppArg::Favourites { sid }, 0);
    viewer.show(|entry, sid| Box::new(FavouritesScreen::with_films_for_test(entry, sid, 12)));
    viewer.press(Key::Down);
    let ends = ends_of_row(&mut viewer);
    viewer.up_lands_on(&ends, HomeTab::Favourites);
}

/// DOWN out of the bar goes back to the card UP left, straight away or after a walk along the bar: the
/// tab does not stand above that card, so the card under the tab would be a different one.
#[test]
fn down_from_the_bar_goes_back_to_the_card_that_was_left() {
    let _serial = nj_base::testlock::serial();
    let goes_back = |mut viewer: Viewer| {
        // the first card, one in the middle and the last that shows whole
        for steps in [0, 2, 3] {
            for _ in 0..steps { viewer.press(Key::Right); }
            viewer.settle();
            let card = viewer.focus();
            for walk in [None, Some(Key::Left), Some(Key::Right)] {
                viewer.press(Key::Up);
                assert!(!viewer.on_page(), "premise: UP leads to the bar");
                if let Some(key) = walk { viewer.press(key); }
                assert_eq!(viewer.press(Key::Down), card, "after {walk:?}");
                viewer.settle();
            }
        }
    };
    goes_back(Viewer::on(|_| AppArg::Library, 0));
    let mut favourites = Viewer::on(|sid| AppArg::Favourites { sid }, 0);
    favourites.show(|entry, sid| Box::new(crate::screens::favourites::FavouritesScreen::with_films_for_test(entry, sid, 12)));
    favourites.press(Key::Down);
    goes_back(favourites);
}

/// In a library without shelves the row of pills above the wall is what the bar leads to: DOWN goes
/// back to the pill that was left, and from there to the poster under it, as without the bar.
#[test]
fn down_from_the_bar_goes_back_to_the_pill_above_a_poster_wall() {
    let _serial = nj_base::testlock::serial();
    let mut viewer = Viewer::with_shelves(|_| AppArg::Library, 0, &[]);
    let sort = viewer.focus();
    let filter = viewer.press(Key::Right);
    assert_ne!(sort, filter, "premise: the wall has two pills above it");
    let under = viewer.press(Key::Down);
    assert_ne!(viewer.press(Key::Right), under, "premise: focus is in the wall");
    viewer.press(Key::Left);
    assert_eq!(viewer.press(Key::Up), filter, "premise: UP goes back to the pill");
    assert_eq!(viewer.press(Key::Up), HomeTab::Movies.strip_elem());
    assert_eq!(viewer.press(Key::Down), filter);
    assert_eq!(viewer.press(Key::Down), under);
}

/// The bar holds no cursor of its own: a viewer who walked along it and went back down is brought
/// to the page's tab again, not to the neighbour they left it from.
#[test]
fn the_bar_does_not_remember_where_it_was_left() {
    let _serial = nj_base::testlock::serial();
    let mut viewer = Viewer::on(|_| AppArg::Library, 1);
    let tab = HomeTab::Shows.strip_elem();
    for (key, steps) in [(Key::Left, 9), (Key::Right, 2)] {
        assert_eq!(viewer.press(Key::Up), tab);
        for _ in 0..steps { viewer.press(key); }
        assert_ne!(viewer.focus(), tab);
        viewer.press(Key::Down);
        viewer.settle();
        assert!(viewer.on_page(), "premise: DOWN leaves the bar");
    }
    assert_eq!(viewer.press(Key::Up), tab);
}

/// Home, `frames` frames after `tab` was pressed there, with the page change the application has.
fn on_the_way_to(tab: HomeTab, frames: u32) -> Viewer {
    let mut viewer = Viewer::on(|_| AppArg::Home, 0);
    assert!(viewer.on_page(), "premise: focus is on the billboard");
    viewer.d.nav.tabs.stack.transition = Box::new(crate::ui::containers::transition::PageDip::new());
    nav_tab(&mut viewer.d, &mut viewer.rig, tab, None);
    for _ in 0..frames { viewer.step(vec![]); }
    viewer
}

/// While the page still fades out after a tab was pressed, the bar already shows the new tab as the
/// selected one, and that is where UP goes.
#[test]
fn up_during_a_tab_change_lands_on_the_tab_it_leads_to() {
    let _serial = nj_base::testlock::serial();
    let mut viewer = on_the_way_to(HomeTab::Search, 2);
    assert!(viewer.d.nav.tabs.stack.pending_dest().is_some(), "premise: the change is on its way");
    assert!(viewer.on_page(), "premise: focus has not moved yet");
    viewer.step(script_key(Key::Up, tick(viewer.now + 1)));
    assert!(matches!(viewer.d.top_arg(), Some(AppArg::Home)), "premise: Home is still the page on show");
    assert_eq!(viewer.focus(), HomeTab::Search.strip_elem());
}

/// A page that has nothing to focus yet leaves the focus in the bar: on the page's tab, also when no
/// pill was pressed to open it, which `PageWithStrip::arrival` would go by.
#[test]
fn a_page_with_nothing_to_focus_yet_waits_on_its_tab() {
    let _serial = nj_base::testlock::serial();
    let viewer = on_the_way_to(HomeTab::Favourites, 80);
    assert!(matches!(viewer.d.top_arg(), Some(AppArg::Favourites { .. })), "premise: the page is up");
    assert_eq!(viewer.focus(), HomeTab::Favourites.strip_elem());
}

/// The server stops offering Live TV while its page is open: the bar has no tab for that page any more
/// and shows Home as the selected one, so UP goes there, not to the account.
#[test]
fn up_from_a_page_whose_tab_has_left_the_bar_lands_on_the_tab_shown_as_selected() {
    let _serial = nj_base::testlock::serial();
    let mut viewer = Viewer::on(|sid| AppArg::LiveTv { sid }, 0);
    viewer.show(|entry, sid| Box::new(crate::screens::livetv::LiveTvScreen::with_channels_for_test(entry, sid, 12)));
    viewer.press(Key::Down);
    let views = viewer.press(Key::Up);
    assert!(viewer.bar().contains(&HomeTab::LiveTv.strip_elem()), "premise: the bar has the tab");
    let (sid, ready) = (viewer.sid, crate::catalog_fetch::HubState::Ready);
    viewer.rig.stores.hubs.seed_for_directory_test(sid, 3, ready, viewer.rig.directory.view());
    viewer.settle();
    assert!(!viewer.bar().contains(&HomeTab::LiveTv.strip_elem()), "premise: the tab is gone");
    viewer.up_lands_on(&[views], HomeTab::Home);
}
