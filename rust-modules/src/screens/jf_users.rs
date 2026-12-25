//! **Who's watching?** — every Jellyfin user kept on this television (`jf::store::roster`), one
//! avatar each, and *Add user* at the end of the row.
//!
//! The approved design (2026-10-09, "Multi-user profiles", board 1) is the old Plex Home picker's
//! layout without its PIN pad: a centred HERO title, a row of large circles whose focused one grows
//! and wears the focus rim, the names under them, and the focused person's server along the bottom.
//! When the people kept are not all on one server, each name has its server's under it too.
//! Each person is their own picture, else their initial on a disc in their own tone
//! (`widgets::avatar_disc`).
//!
//! The screen never handles a token. A pick is the user's POSITION in the roster it showed. It
//! first asks the app whether the server still honours that user (`JfAuthCmd::CheckKept`, the
//! app reads the token): a refusal — the sign-in was revoked or has expired — asks for their
//! password again (`LoopReq::ReauthJellyfinUser`) instead of switching onto a server that would
//! answer every request with 401. Anything else is `LoopReq::PickJellyfinUser`: the loop reads the
//! roster again, and either carries on as the user already signed in or switches to the one picked
//! (`app::jf_login::pick_user`); a server that cannot be reached says so on the page it lands on.
//! BACK carries on as the signed-in user when there is one — this screen is a question, not a gate.

use std::borrow::Cow;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use crate::ui::consts::{SCR_H, SCR_W};
use crate::ui::frame::Budget;
use crate::ui::label::HAlign;
use crate::ui::route_screen::RouteGround;
use crate::ui::screen::{
    Activate, At, AxisMask, Dir, DrawFrame, EdgeRule, ElemKind, FocusSource, FocusTarget,
    Focusable, GroupKind, GroupSpec, HitSource, Hover, Placed, RenderStrategy, Screen, ScreenEvent,
    Seat, Step, Stop,
};
use crate::ui::text_view::TextView;
use crate::ui::widgets::CtlPop;
use crate::ui::{theme, Painter, Rect, View};
use nj_machine::machine::{
    Canon, Cx, Edge, Effects, EntryId, FocusKey, Fx, GroupId, Handled, InputKind, Key,
    LogicalState, Machine, Measure,
};
use nj_machine::present::Provenance;
use nj_platform::i18n::msg;

use super::registry::{word, AppFx, AppLike, JfAuthCmd, JfAuthReply, LoopReq};

pub(crate) const SHAPE: &str = "JfUsersScreen{entry:u32,users:u32,active:Option<u32>,checking:Option<u32>}";

/// The *Add user* tile's element; a person's element is their position in the roster.
const ADD: u32 = 1000;
const GROUP: GroupId = GroupId(0);
/// Every kept user and *Add user*.
const TILES: usize = crate::jf::store::MAX_USERS + 1;
/// How the circles stand: up to six in one row at the design's full size, more in two compact
/// rows of seven — every kept user and *Add user* always fit under the title.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Grid {
    avatar: f32,
    gap: f32,
    per_row: usize,
    /// The first row's top edge.
    top: f32,
}
const FULL: Grid = Grid { avatar: 220.0, gap: 72.0, per_row: 6, top: 384.0 };
const COMPACT: Grid = Grid { avatar: 160.0, gap: 56.0, per_row: 7, top: 288.0 };
/// Under a circle: the gap to its name, the name, and the air before a second row.
const NAME_GAP: f32 = 30.0;
const NAME_H: f32 = 44.0;
/// The server's name under a person's, when they are not all on one server.
const SERVER_H: f32 = 34.0;
const ROW_AIR: f32 = 40.0;
const TITLE_Y: f32 = 132.0;
const TITLE_H: f32 = 96.0;
/// The server line along the bottom.
const FOOTER_H: f32 = 40.0;
const FOOTER_MARK: f32 = 28.0;
/// *Add user*'s plus mark inside its circle.
const PLUS: f32 = 76.0;

/// One person on the screen: what is drawn of them, never their token.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Person {
    id: String,
    name: String,
    /// Their picture's artwork path (`jf::store::Stored::image_here`), `""` without one.
    picture: String,
    /// Their server's own name, else its address.
    server: String,
    /// "Living Room · 192.168.1.20:8096" — the same server, for the line along the bottom.
    server_line: String,
}

impl Person {
    fn of(u: &crate::jf::store::Stored) -> Self {
        let address = u.origin().map(|o| format!("{}:{}{}", o.host(), o.port(), o.mount())).unwrap_or_default();
        let named = !u.server_name.trim().is_empty();
        Self {
            id: u.user_id.clone(),
            name: if u.user_name.trim().is_empty() { u.user_id.clone() } else { u.user_name.clone() },
            picture: u.image_here(),
            server: if named { u.server_name.clone() } else { address.clone() },
            server_line: match (named, address.is_empty()) {
                (false, _) => address,
                (true, true) => u.server_name.clone(),
                (true, false) => format!("{} \u{b7} {address}", u.server_name),
            },
        }
    }
}

pub(crate) struct JfUsersScreen {
    entry: EntryId,
    people: Vec<Person>,
    /// The user signed in underneath (`Roster::active`): focus starts on them and BACK resumes them.
    active: Option<usize>,
    /// They are not all on one server.
    several_servers: bool,
    pop: CtlPop<TILES>,
    ground: RouteGround,
    /// The pick being checked with the server, and where its answer comes back.
    checking: Option<(u8, Receiver<JfAuthReply>)>,
    spin: nj_machine::motion::Phase,
    spin_ms: f32,
}

impl JfUsersScreen {
    pub(crate) fn new(entry: EntryId) -> Self {
        let roster = crate::jf::store::roster();
        let people = roster.users.iter().map(Person::of).collect();
        let several_servers = roster.users.iter().any(|u| !u.same_server(&roster.users[0]));
        Self {
            entry,
            people,
            active: roster.active,
            several_servers,
            pop: CtlPop::new(),
            ground: RouteGround::new(),
            checking: None,
            spin: nj_machine::motion::Phase::default(),
            spin_ms: 0.0,
        }
    }

    fn key(&self, elem: u32) -> FocusKey<u32> {
        FocusKey { entry: self.entry, elem }
    }

    /// How many tiles: everyone, and *Add user*.
    fn tiles(&self) -> usize {
        self.people.len() + 1
    }

    fn elem_of(&self, tile: usize) -> u32 {
        if tile < self.people.len() { tile as u32 } else { ADD }
    }

    fn tile_of(&self, elem: u32) -> Option<usize> {
        match elem {
            ADD => Some(self.people.len()),
            i if (i as usize) < self.people.len() => Some(i as usize),
            _ => None,
        }
    }

    /// Where focus starts: the user signed in underneath, else the first person, else *Add user*.
    fn first(&self) -> u32 {
        self.elem_of(self.active.filter(|&i| i < self.people.len()).unwrap_or(0))
    }

    /// What stands under a circle: the name, and the server's when they differ.
    fn label_h(&self) -> f32 {
        NAME_H + if self.several_servers { SERVER_H } else { 0.0 }
    }

    /// The line along the bottom: the focused person's server, else the signed-in user's.
    fn server_line(&self, focus: Option<usize>) -> &str {
        focus
            .and_then(|i| self.people.get(i))
            .or_else(|| self.active.and_then(|i| self.people.get(i)))
            .or(self.people.first())
            .map_or("", |p| p.server_line.as_str())
    }

    fn grid(&self) -> Grid {
        if self.tiles() <= FULL.per_row { FULL } else { COMPACT }
    }

    /// Tile `i`'s circle, at rest: rows of [`Grid::per_row`], each centred on the screen.
    fn tile_rect(&self, i: usize) -> Rect {
        let g = self.grid();
        let n = self.tiles();
        let row = i / g.per_row;
        let in_row = (n - row * g.per_row).min(g.per_row);
        let row_w = in_row as f32 * g.avatar + (in_row - 1) as f32 * g.gap;
        let x = (SCR_W - row_w) * 0.5 + (i % g.per_row) as f32 * (g.avatar + g.gap);
        let y = g.top + row as f32 * (g.avatar + NAME_GAP + self.label_h() + ROW_AIR);
        Rect::new(x, y, g.avatar, g.avatar)
    }

    /// The tile `dir` leads to from tile `i`: LEFT/RIGHT along a row, UP/DOWN to the same column
    /// of the row above or below (the nearest tile of a shorter last row).
    fn step_from(&self, i: usize, dir: Dir) -> Option<usize> {
        let n = self.tiles();
        let per_row = self.grid().per_row;
        match dir {
            Dir::Left if i % per_row > 0 => Some(i - 1),
            Dir::Right if i % per_row < per_row - 1 && i + 1 < n => Some(i + 1),
            Dir::Up => i.checked_sub(per_row),
            Dir::Down if (i / per_row + 1) * per_row < n => Some((i + per_row).min(n - 1)),
            _ => None,
        }
    }

    fn reseat<H: AppLike>(&self, elem: u32, fx: &mut Effects<'_, H>) {
        fx.seat(FocusTarget::Elem(self.key(elem)));
    }

    fn activate<H: AppLike>(&mut self, elem: u32, fx: &mut Effects<'_, H>) {
        if self.checking.is_some() {
            return;
        }
        match self.tile_of(elem) {
            Some(i) if i == self.people.len() => fx.push(Fx::App(AppFx::Loop(LoopReq::AccountAddUser))),
            Some(i) => {
                let (tx, rx) = mpsc::channel();
                let index = i as u8;
                self.checking = Some((index, rx));
                fx.push(Fx::App(AppFx::JfAuth(JfAuthCmd::CheckKept { index, reply: tx })));
                fx.invalidate(Provenance::Input);
            }
            None => {}
        }
    }

    /// The server's answer about the person picked: refused means sign in again, anything else
    /// goes ahead (an unreachable server is said on the page it lands on).
    fn drain<H: AppLike>(&mut self, fx: &mut Effects<'_, H>) {
        let Some((index, rx)) = &self.checking else { return };
        let index = *index;
        let verdict = match rx.try_recv() {
            Ok(JfAuthReply::Checked(answered, verdict)) if answered == index => verdict,
            // Not this pick's answer: keep waiting for it.
            Ok(_) => return,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(crate::jf::auth::AuthError::Unreachable),
        };
        self.checking = None;
        let req = match verdict {
            Err(crate::jf::auth::AuthError::BadCredentials) => LoopReq::ReauthJellyfinUser(index),
            _ => LoopReq::PickJellyfinUser(index),
        };
        fx.push(Fx::App(AppFx::Loop(req)));
        fx.invalidate(Provenance::Input);
    }

    /// BACK: carry on as the user signed in underneath, or hand the screen to the television when
    /// nobody is (the last one just signed out).
    fn back<H: AppLike>(&mut self, fx: &mut Effects<'_, H>) {
        let req = match self.active.filter(|&i| i < self.people.len()) {
            Some(i) => LoopReq::PickJellyfinUser(i as u8),
            None => LoopReq::BackAtRoot,
        };
        fx.push(Fx::App(AppFx::Loop(req)));
    }

    fn draw_tile(&self, p: Painter, i: usize, focused: bool, scale: f32) {
        let rest = self.tile_rect(i);
        let r = Rect::new(
            rest.cx() - rest.w * scale * 0.5,
            rest.cy() - rest.h * scale * 0.5,
            rest.w * scale,
            rest.h * scale,
        );
        let name = match self.people.get(i) {
            Some(person) => {
                let size = if self.grid() == FULL { theme::size::HERO } else { theme::size::DISPLAY };
                let picture = (crate::catalog::current_server().raw(), person.picture.as_str());
                crate::ui::widgets::avatar_disc(p, r, &person.name, &person.id, picture, focused, size);
                person.name.as_str()
            }
            None => {
                let rad = r.w * 0.5;
                p.rrect(r, rad, rad, theme::CONTROL_IDLE_FILL_UNKEYED);
                if focused {
                    p.rring(r, rad, 5.0, theme::CONTROL_RIM_FOCUS_UNKEYED);
                } else {
                    p.rring(r, rad, 2.0, theme::CONTROL_RIM_IDLE_UNKEYED);
                }
                let mark = PLUS * r.w / FULL.avatar;
                crate::ui::icons::draw(
                    p,
                    crate::ui::icons::Icon::Plus,
                    Rect::new(r.cx() - mark * 0.5, r.cy() - mark * 0.5, mark, mark),
                    if focused { theme::TEXT_PRIMARY } else { theme::TEXT_SECONDARY },
                );
                msg::settings_account_add_user()
            }
        };
        let ink = if focused { theme::TEXT_PRIMARY } else { theme::TEXT_SECONDARY };
        let mut view = TextView::new(name, theme::size::BODY, ink).h(HAlign::Center).max_lines(1);
        if focused {
            view = view.bold();
        }
        let g = self.grid();
        let name_w = g.avatar + g.gap - 12.0;
        view.draw(p, Rect::new(rest.cx() - name_w * 0.5, r.y + r.h + NAME_GAP, name_w, NAME_H));
        if let Some(person) = self.people.get(i).filter(|_| self.several_servers) {
            TextView::new(&person.server, theme::size::CAPTION, theme::TEXT_TERTIARY)
                .h(HAlign::Center)
                .max_lines(1)
                .draw(p, Rect::new(rest.cx() - name_w * 0.5, r.y + r.h + NAME_GAP + NAME_H, name_w, SERVER_H));
        }
        if self.checking.as_ref().is_some_and(|(index, _)| usize::from(*index) == i) {
            let gutter = crate::ui::widgets::Spinner::inline_gutter();
            crate::ui::widgets::Spinner::leading(rest.cx() - gutter * 0.5, r.y + r.h + NAME_GAP + self.label_h() + 24.0)
                .phase(self.spin_ms as u32)
                .tint(theme::TEXT_SECONDARY)
                .draw(&crate::ui::Env::inert(), p);
        }
    }

    fn draw_footer(&self, p: Painter, focus: Option<usize>, measure: &dyn Measure) {
        let server = self.server_line(focus);
        if server.is_empty() {
            return;
        }
        let y = SCR_H - crate::ui::consts::SAFE.y - FOOTER_H;
        let gap = theme::space::SM;
        let room = crate::ui::consts::SAFE.w - FOOTER_MARK - gap;
        let tw = measure.width_str(server, theme::size::CAPTION, false).min(room);
        let x = (SCR_W - FOOTER_MARK - gap - tw) * 0.5;
        crate::ui::icons::draw(
            p,
            crate::ui::icons::Icon::Server,
            Rect::new(x, y + (FOOTER_H - FOOTER_MARK) * 0.5, FOOTER_MARK, FOOTER_MARK),
            theme::TEXT_TERTIARY,
        );
        TextView::new(server, theme::size::CAPTION, theme::TEXT_TERTIARY)
            .max_lines(1)
            .draw(p, Rect::new(x + FOOTER_MARK + gap, y + 4.0, tw + 1.0, FOOTER_H));
    }
}

impl<H: AppLike> Focusable<H> for JfUsersScreen {
    fn groups(&self, _cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        let extent = (0..self.tiles()).map(|i| self.tile_rect(i)).reduce(|a, b| a.union(b)).unwrap_or(Rect::FULL);
        out.push(GroupSpec {
            id: GROUP,
            kind: GroupKind::Free,
            seat: Seat::First,
            reachable: AxisMask::BOTH,
            edge: [EdgeRule::Stop; 4],
            extent,
            len: self.tiles(),
            elem: ElemKind::Bare,
        });
    }
    fn group_of(&self, key: &u32, _cx: &Cx<'_, H>) -> Option<GroupId> {
        self.tile_of(*key).map(|_| GROUP)
    }
    /// LEFT/RIGHT along a row, UP/DOWN to the same column of the row above or below (the nearest
    /// tile of a shorter last row).
    fn neighbour(&self, key: FocusKey<u32>, dir: Dir, _cx: &Cx<'_, H>) -> Step<u32> {
        match self.tile_of(key.elem).and_then(|i| self.step_from(i, dir)) {
            Some(j) => Step::Move(self.key(self.elem_of(j))),
            None => Step::Edge,
        }
    }
    fn place(&self, key: &u32, _cx: &Cx<'_, H>, _at: At) -> Option<Placed> {
        let i = self.tile_of(*key)?;
        let rect = self.tile_rect(i);
        Some(Placed { rect, rest_rect: rect, clip: Rect::FULL, index: Some(i as u32) })
    }
    fn reconcile(&self, want: FocusKey<u32>, _cx: &Cx<'_, H>) -> FocusKey<u32> {
        if self.tile_of(want.elem).is_some() { want } else { self.key(self.first()) }
    }
    fn seat(&self, _g: GroupId, _from: Placed, _cx: &Cx<'_, H>) -> FocusKey<u32> {
        self.key(self.first())
    }
}

impl<H: AppLike> Machine<H> for JfUsersScreen {
    type Ev = ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        match ev {
            ScreenEvent::Mount => self.reseat(self.first(), fx),
            ScreenEvent::Tick(t) => {
                self.drain(fx);
                if self.checking.is_some() {
                    self.spin_ms = self.spin.advance(*t, &mut fx.present());
                }
                let focused = cx.focus.current.filter(|k| k.entry == self.entry).and_then(|k| self.tile_of(k.elem));
                self.pop.step(focused, t.dt());
            }
            ScreenEvent::Unmount => self.checking = None,
            ScreenEvent::Activate(elem) => self.activate(*elem, fx),
            ScreenEvent::FocusMoved { .. } => fx.invalidate(Provenance::Input),
            ScreenEvent::Input(input) => match input.kind {
                InputKind::Key { key: Key::Back, edge: Edge::Down, .. } => self.back(fx),
                _ => return Handled::No,
            },
            _ => return Handled::No,
        }
        Handled::Yes
    }
}

impl<H: AppLike> Screen<H> for JfUsersScreen {
    fn name(&self) -> &'static str {
        word::PROFILES
    }
    fn state(&self) -> &dyn LogicalState {
        self
    }
    fn crumb(&self, _cx: &Cx<'_, H>) -> Option<Cow<'_, str>> {
        None
    }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, H>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        let p = f.painter;
        self.ground.draw_default(Painter::root());
        TextView::new(msg::settings_profiles_title(), theme::size::HERO, theme::TEXT_HEADING)
            .bold()
            .h(HAlign::Center)
            .max_lines(1)
            .draw(p, Rect::new(crate::ui::consts::SAFE.x, TITLE_Y, crate::ui::consts::SAFE.w, TITLE_H));
        let focus = f.focus.current.filter(|k| k.entry == self.entry).and_then(|k| self.tile_of(k.elem));
        for i in 0..self.tiles() {
            self.draw_tile(p, i, focus == Some(i), self.pop.scale_with(i, f.press.scale));
        }
        self.draw_footer(p, focus, f.measure);
        if f.records_stops() {
            for i in 0..self.tiles() {
                let rect = self.tile_rect(i);
                f.stop(
                    p,
                    Stop {
                        key: self.key(self.elem_of(i)),
                        rect,
                        rest_rect: rect,
                        clip: Rect::FULL,
                        hover: Hover::Focus,
                        activate: Activate::Direct,
                    },
                );
            }
        }
    }
    fn render(&self) -> RenderStrategy {
        RenderStrategy::Page
    }
    fn focus_source(&self) -> FocusSource {
        FocusSource::Engine
    }
    fn hit_source(&self) -> HitSource {
        HitSource::Engine
    }
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

impl LogicalState for JfUsersScreen {
    fn write(&self, c: &mut Canon) {
        c.u32(self.entry.0).u32(self.people.len() as u32);
        c.option(self.active, |c, i| {
            c.u32(i as u32);
        });
        c.option(self.checking.as_ref().map(|(i, _)| *i), |c, i| {
            c.u32(u32::from(i));
        });
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("jf-users users={} active={:?}", self.people.len(), self.active));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The smallest host the screen's effects can be stepped on.
    struct TestHost;
    impl nj_machine::machine::Host for TestHost {
        type Arg = super::super::family::SettingsPage;
        type Fx = AppFx;
        type Msg = crate::screens::registry::AppMsg;
        type Elem = u32;
        type Views<'a> = crate::auth::SessionRead<'a>;
        type Init = super::super::family::NoInit;
        type Memory = ();
    }

    fn screen(names: &[&str], active: Option<usize>) -> JfUsersScreen {
        let mut s = JfUsersScreen::new(EntryId(3));
        s.people = names.iter().map(|n| at(n, "Living Room", "http://192.168.1.20:8096")).collect();
        s.active = active;
        s
    }

    fn at(name: &str, server_name: &str, server: &str) -> Person {
        Person::of(&crate::jf::store::Stored {
            server: server.into(), server_name: server_name.into(), user_id: format!("id-{name}"), user_name: name.into(),
            ..Default::default()
        })
    }

    fn kept(name: &str, server_name: &str, server: &str, server_id: &str) -> crate::jf::store::Stored {
        crate::jf::store::Stored {
            server: server.into(), server_name: server_name.into(), server_id: server_id.into(), token: "t".into(),
            user_id: name.repeat(8), user_name: name.into(), image_tag: "p1".into(), ..Default::default()
        }
    }

    /// The screen as it opens with `users` kept, the last of them active.
    fn opened(users: &[crate::jf::store::Stored]) -> JfUsersScreen {
        crate::jf::store::forget_everything();
        for u in users {
            crate::jf::store::set_live(Some(u.clone()));
        }
        let s = JfUsersScreen::new(EntryId(3));
        crate::jf::store::forget_everything();
        s
    }

    /// One server is named once, along the bottom. With people on several, each has their own
    /// under their name, and the bottom line follows focus: the same person may be kept twice.
    #[test]
    fn people_on_several_servers_are_told_apart() {
        let _g = nj_base::testlock::serial();
        let home = |name: &str| kept(name, "Living Room", "http://192.168.1.20:8096", "AB-CD");
        let one = opened(&[home("beef"), home("cafe")]);
        assert!(!one.several_servers);
        assert_eq!(one.label_h(), NAME_H);

        let away = kept("cafe", "Holiday Home", "https://media.example.test:443", "12-34");
        let mut s = opened(&[away, home("beef"), home("cafe")]);
        assert!(s.several_servers);
        let i = s.people.iter().position(|p| p.server == "Holiday Home").unwrap();
        assert_eq!(s.server_line(Some(i)), "Holiday Home \u{b7} media.example.test:443");
        assert_eq!(s.server_line(Some(3)), "Living Room \u{b7} 192.168.1.20:8096", "Add user: the signed-in user's");
        for (at, p) in s.people.iter().enumerate() {
            assert_eq!(p.picture.is_empty(), at == i, "only the signed-in user's server is asked for pictures");
        }

        // The fullest screen still fits with the extra line, and its second row makes room for it.
        while s.people.len() < TILES - 1 {
            s.people.push(at("Kids", "Living Room", "http://192.168.1.20:8096"));
        }
        let (above, last) = (s.tile_rect(0), s.tile_rect(TILES - 1));
        assert!(above.y + above.h + NAME_GAP + NAME_H + SERVER_H + ROW_AIR <= last.y);
        assert!(last.y + last.h + NAME_GAP + s.label_h() < SCR_H - crate::ui::consts::SAFE.y - FOOTER_H);
    }

    /// One server renamed since, or reached at two addresses, is still one.
    #[test]
    fn one_server_under_two_names_or_addresses_is_one() {
        let _g = nj_base::testlock::serial();
        let s = opened(&[
            kept("beef", "Old Name", "http://192.168.1.20:8096", ""),
            kept("cafe", "Living Room", "http://192.168.1.20:8096", "AB-CD"),
        ]);
        assert!(!s.several_servers);
        let s = opened(&[
            kept("beef", "Living Room", "https://home.example.test:443", "abcd"),
            kept("cafe", "Living Room", "http://192.168.1.20:8096", "AB-CD"),
        ]);
        assert!(!s.several_servers);
        assert!(s.people.iter().all(|p| !p.picture.is_empty()));
        assert_eq!(at("Alex", " ", "http://192.168.1.20:8096").server, "192.168.1.20:8096");
        assert_eq!(at("Alex", "Home", "https://media.example.test:443/jellyfin").server_line,
            "Home \u{b7} media.example.test:443/jellyfin", "two servers can share a host");
    }

    fn requests(s: &mut JfUsersScreen, f: impl FnOnce(&mut JfUsersScreen, &mut Effects<'_, TestHost>)) -> Vec<LoopReq> {
        let mut out = Vec::new();
        let mut present = nj_machine::present::Present::new();
        let mut fx = Effects::new(&mut out, nj_machine::machine::MachineId::Session, &mut present);
        f(s, &mut fx);
        drop(fx);
        out.into_iter()
            .filter_map(|e| match e.fx {
                Fx::App(AppFx::Loop(req)) => Some(req),
                _ => None,
            })
            .collect()
    }

    /// Focus starts on the user signed in underneath; with nobody signed in, on the first person;
    /// with nobody kept at all, on *Add user*.
    #[test]
    fn focus_starts_on_the_signed_in_user() {
        assert_eq!(screen(&["Alex", "Sam", "Kids"], Some(1)).first(), 1);
        assert_eq!(screen(&["Alex", "Sam"], None).first(), 0);
        assert_eq!(screen(&[], None).first(), ADD);
    }

    /// One row is centred on the screen, *Add user* last; a full roster stands in two compact rows,
    /// every circle inside the safe area and clear of the title and the server line; DOWN reaches
    /// the second row from any column, landing on the nearest tile of the shorter row.
    #[test]
    fn tiles_centre_in_rows_and_focus_walks_them() {
        let s = screen(&["Alex", "Sam", "Kids"], Some(0));
        assert_eq!(s.grid(), FULL);
        let (first, add) = (s.tile_rect(0), s.tile_rect(3));
        assert!(((first.x + add.x + add.w) * 0.5 - SCR_W * 0.5).abs() < 0.5, "the row is centred");
        assert_eq!(first.y, add.y);
        assert_eq!(s.elem_of(3), ADD);

        let s = screen(&["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"], None);
        assert_eq!(s.tiles(), TILES, "the most a roster keeps, and Add user");
        for r in (0..s.tiles()).map(|i| s.tile_rect(i)) {
            assert!(crate::ui::consts::inside_safe(r), "{r:?} leaves the safe area");
        }
        let last = s.tile_rect(TILES - 1);
        assert!(last.y + last.h + NAME_GAP + NAME_H < SCR_H - crate::ui::consts::SAFE.y - FOOTER_H,
            "the last row's names clear the server line");
        assert!(s.tile_rect(0).y > TITLE_Y + TITLE_H, "the first row clears the title");

        let s = screen(&["a", "b", "c", "d", "e", "f", "g", "h"], None);
        assert_eq!(s.grid(), COMPACT);
        assert!(s.tile_rect(7).y > s.tile_rect(0).y, "a second row");
        assert_eq!(s.step_from(6, Dir::Down), Some(8), "the nearest tile of the shorter row");
        assert_eq!(s.step_from(7, Dir::Up), Some(0));
        assert_eq!(s.step_from(6, Dir::Right), None, "a row ends at its last tile");
        assert_eq!(s.step_from(0, Dir::Left), None);
        assert_eq!(s.step_from(8, Dir::Down), None);
    }

    /// OK on a person checks them with the server first, then asks the loop for that position — or,
    /// refused, for their password again; OK on *Add user* asks for the add flow; BACK resumes the
    /// user signed in underneath, or hands the screen back when nobody is.
    #[test]
    fn picks_and_back_are_requests_the_loop_performs() {
        let mut s = screen(&["Alex", "Sam"], Some(0));
        assert_eq!(requests(&mut s, |s, fx| s.activate(ADD, fx)), [LoopReq::AccountAddUser]);
        assert_eq!(requests(&mut s, |s, fx| s.activate(7, fx)), [], "no such person");
        assert_eq!(requests(&mut s, |s, fx| s.back(fx)), [LoopReq::PickJellyfinUser(0)]);
        s.active = None;
        assert_eq!(requests(&mut s, |s, fx| s.back(fx)), [LoopReq::BackAtRoot]);

        use crate::jf::auth::AuthError;
        for (verdict, want) in [
            (Ok(()), LoopReq::PickJellyfinUser(1)),
            (Err(AuthError::BadCredentials), LoopReq::ReauthJellyfinUser(1)),
            (Err(AuthError::Unreachable), LoopReq::PickJellyfinUser(1)),
        ] {
            assert_eq!(requests(&mut s, |s, fx| s.activate(1, fx)), [], "a pick asks the server first");
            assert_eq!(requests(&mut s, |s, fx| s.activate(0, fx)), [], "one pick at a time");
            // Stand in for the app's worker, which holds the sender while it asks.
            let (tx, rx) = mpsc::channel();
            assert_eq!(s.checking.replace((1, rx)).map(|(i, _)| i), Some(1), "checking Sam");
            assert_eq!(requests(&mut s, |s, fx| s.drain(fx)), [], "no answer yet");
            tx.send(JfAuthReply::Checked(0, Ok(()))).unwrap();
            assert_eq!(requests(&mut s, |s, fx| s.drain(fx)), [], "another pick's answer is not this one's");
            tx.send(JfAuthReply::Checked(1, verdict)).unwrap();
            assert_eq!(requests(&mut s, |s, fx| s.drain(fx)), [want]);
            assert!(s.checking.is_none());
        }
    }
}
