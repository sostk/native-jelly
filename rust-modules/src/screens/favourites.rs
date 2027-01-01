//! The Favourites tab: what the signed-in Jellyfin user marked as a favourite, one shelf a kind —
//! Movies, TV Shows, Episodes (landscape stills, newest first) and Cast & Crew (round headshots) —
//! each shown only while it has something in it, and a quiet read-out when none has.
//!
//! The page owns its data ([`crate::jf::favourites::list`], read off the loop through
//! [`AppFx::Favourites`]) and reads it again each time it comes back into view, so an item
//! unmarked on its detail page has left the shelf by the time Back lands here. A kind whose read
//! fails keeps the shelf it had, and a page left with nothing to show offers to try again. Selecting
//! a card opens its detail page, or a person's page.
//!
//! A card is keyed by its kind and item identity, never by position, so a re-read that drops the
//! focused card leaves focus at the same place in its shelf, and one that only reorders keeps it on
//! the same card.
use std::borrow::Cow;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use crate::catalog::ServerId;
use crate::catalog_fetch::PmsMovie;
use crate::jf::favourites::{Favourites, Person};
use crate::screens::registry::{hold_card, tile_facts, AppFx, AppLike, ContentArg, ContentReq, HomeTab};
use crate::ui::card_row::{self, CardRow, RowStyle, TileLabel};
use crate::ui::consts::{CARD_H, CARD_W, MARGIN_X, MARGIN_Y, SCR_H, SCR_W};
use crate::ui::frame::Budget;
use crate::ui::screen::{Activate, At, AxisMask, Dir, DrawFrame, EdgeRule, ElemKind, Focusable, GroupKind,
    GroupSpec, Hover, Link, Placed, RenderStrategy, Screen, ScreenEvent, Seat, Step, Stop};
use crate::ui::theme::{self, space};
use crate::ui::widgets::{self, Art, PageGround, StatusKind, StatusOverlay};
use crate::ui::{Env, Painter, Rect, Spring};
use nj_machine::machine::{Canon, Cx, Edge, Effects, EntryId, FocusKey, Fx, GroupId, Handled, InputKind, Key,
    LogicalState, Machine};
use nj_machine::present::Provenance;
use nj_platform::i18n::msg;

pub(crate) const NAME: &str = "favourites";
pub(crate) const SHAPE: &str = "Favourites{sid:u32,busy:bool,landed:bool,failed:bool,next_elem:u32,keys:[{kind:u32,id:str,elem:u32,slot:u64}],rows:[{kind:u32,elems:[u32],motion:CardRow}],scroll:f32,velocity:f32,scroll_target:f32,ground:PageGround}";

/// Where the first shelf's heading sits: under the tab strip.
const CONTENT_TOP: f32 = widgets::TOP_BAR_BOTTOM + space::LG;
/// From a shelf's heading to its row of cards, as on Search.
const HEAD_TO_ROW: f32 = 60.0;
/// The *Try again* control of a page that could not be read, and its group.
const RETRY_ELEM: u32 = 1;
const STATUS_GROUP: GroupId = GroupId(0x4641_5610);
/// The first card's element; the tab strip's namespace starts far above.
const FIRST_ELEM: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind { Movie, Show, Episode, Person }

impl Kind {
    fn ordinal(self) -> u32 {
        match self { Kind::Movie => 0, Kind::Show => 1, Kind::Episode => 2, Kind::Person => 3 }
    }
    fn group(self) -> GroupId { GroupId(0x4641_5600 + self.ordinal()) }
    fn title(self) -> &'static str {
        match self {
            Kind::Movie => msg::browse_kind_movies(),
            Kind::Show => msg::browse_kind_tv_shows(),
            Kind::Episode => msg::browse_kind_episodes(),
            Kind::Person => msg::browse_detail_cast(),
        }
    }
    /// Search's typed shelves: posters, 16:9 stills for episodes, round headshots for people.
    fn style(self) -> RowStyle {
        let (w, h, circular) = match self {
            Kind::Episode => (420.0, 236.0, false),
            Kind::Person => (250.0, 250.0, true),
            _ => (CARD_W, CARD_H, false),
        };
        RowStyle { w, h, circular, ..RowStyle::HOME }
    }
    /// A person has no poster to press into: their page opens at once, as on Search.
    fn elem_kind(self) -> ElemKind {
        if self == Kind::Person { ElemKind::Bare } else { ElemKind::Card }
    }
}

#[derive(Clone)]
enum Card {
    Media(PmsMovie),
    Person(Person),
}

impl Card {
    fn id(&self) -> &str {
        match self { Card::Media(m) => &m.rk, Card::Person(p) => &p.guid }
    }
}

struct Row {
    kind: Kind,
    cards: Vec<Card>,
    elems: Vec<u32>,
    motion: CardRow,
}

/// A card's engine key, minted once per identity, with the place it last stood.
#[derive(Clone, Debug)]
struct KeyEntry {
    kind: Kind,
    id: String,
    elem: u32,
    slot: usize,
}

fn block_h(kind: Kind, expansion: f32) -> f32 {
    HEAD_TO_ROW + kind.style().h + crate::ui::consts::UNDER_LABEL_AIR + card_row::under_band(expansion)
}

/// The top of shelf `index` among `kinds`, each shelf as tall as its own block.
fn top(kinds: &[Kind], index: usize, expansion: impl Fn(usize) -> f32) -> f32 {
    CONTENT_TOP + kinds.iter().take(index).enumerate().map(|(i, kind)| block_h(*kind, expansion(i))).sum::<f32>()
}

/// The page scroll that shows shelf `focused` whole, moving no further than it must.
fn reveal(scroll: f32, kinds: &[Kind], focused: usize) -> f32 {
    if focused >= kinds.len() {
        return 0.0;
    }
    let expansion = |i| if i == focused { 1.0 } else { 0.0 };
    let origin = top(kinds, focused, expansion);
    let content = top(kinds, kinds.len(), expansion) + MARGIN_Y;
    card_row::reveal(scroll, origin + block_h(kinds[focused], 1.0) - (SCR_H - MARGIN_Y), origin - CONTENT_TOP,
        (content - SCR_H).max(0.0))
}

pub(crate) struct FavouritesScreen {
    entry: EntryId,
    sid: ServerId,
    receipt: Option<Receiver<Option<Favourites>>>,
    /// One read has answered for every kind, so a page without shelves is empty.
    landed: bool,
    /// The last read left nothing to show, and none has landed.
    failed: bool,
    wait: widgets::PageWait,
    keys: Vec<KeyEntry>,
    next_elem: u32,
    rows: Vec<Row>,
    scroll: Spring,
    scroll_target: f32,
    ground: PageGround,
}

impl FavouritesScreen {
    pub(crate) fn new(entry: EntryId, sid: ServerId) -> Self {
        Self { entry, sid, receipt: None, landed: false, failed: false, wait: Default::default(), keys: Vec::new(), next_elem: FIRST_ELEM,
            rows: Vec::new(), scroll: Spring::at(0.0), scroll_target: 0.0, ground: PageGround::new() }
    }

    fn key(&self, elem: u32) -> FocusKey<u32> { FocusKey { entry: self.entry, elem } }

    /// Read the favourites, unless a read is already on its way.
    fn request<H: AppLike>(&mut self, fx: &mut Effects<'_, H>) {
        if self.receipt.is_some() { return; }
        let (reply, receipt) = mpsc::channel();
        self.receipt = Some(receipt);
        fx.push(Fx::App(AppFx::Favourites { sid: self.sid, reply }));
    }

    /// Read again after a change. An answer still on its way, or not yet looked at, may be older.
    fn read_again<H: AppLike>(&mut self, fx: &mut Effects<'_, H>) {
        self.receipt = None;
        self.request(fx);
    }

    fn poll<H: AppLike>(&mut self, fx: &mut Effects<'_, H>) {
        let Some(receipt) = &self.receipt else { return };
        let answer = match receipt.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Disconnected) => None,
            Err(TryRecvError::Empty) => return,
        };
        self.receipt = None;
        match answer {
            Some(favourites) => self.land(favourites),
            None => self.land(Favourites::default()),
        }
        fx.invalidate(Provenance::Landing(fx.from()));
    }

    fn intern(&mut self, kind: Kind, id: &str, slot: usize) -> u32 {
        if let Some(key) = self.keys.iter_mut().find(|key| key.kind == kind && key.id == id) {
            key.slot = slot;
            return key.elem;
        }
        let elem = self.next_elem;
        self.next_elem += 1;
        self.keys.push(KeyEntry { kind, id: id.into(), elem, slot });
        elem
    }

    /// Lay out the shelves from a read: one a kind with something in it, each keeping its motion. A
    /// kind that was not read keeps the shelf it had.
    fn land(&mut self, favourites: Favourites) {
        let sid = self.sid;
        let media = |items: Option<Vec<crate::jf::models::BaseItemDto>>| -> Option<Vec<Card>> {
            Some(items?.iter().map(|it| Card::Media(crate::catalog_fetch::jf_row::row(it, sid, 0))).collect())
        };
        let shelves = [
            (Kind::Movie, media(favourites.movies)),
            (Kind::Show, media(favourites.shows)),
            (Kind::Episode, media(favourites.episodes)),
            (Kind::Person, favourites.people.map(|people| people.into_iter().map(Card::Person).collect())),
        ];
        self.landed |= shelves.iter().all(|(_, cards)| cards.is_some());
        let mut previous = std::mem::take(&mut self.rows);
        for (kind, cards) in shelves {
            let had = previous.iter().position(|row| row.kind == kind).map(|i| previous.remove(i));
            let Some(cards) = cards else {
                self.rows.extend(had);
                continue;
            };
            if cards.is_empty() { continue; }
            let elems = cards.iter().enumerate().map(|(slot, card)| self.intern(kind, card.id(), slot)).collect();
            let motion = had.map_or_else(CardRow::new, |row| row.motion);
            self.rows.push(Row { kind, cards, elems, motion });
        }
        self.failed = self.rows.is_empty() && !self.landed;
        self.scroll_target = self.scroll_target.min(self.max_scroll());
    }

    fn kinds(&self) -> Vec<Kind> { self.rows.iter().map(|row| row.kind).collect() }

    fn max_scroll(&self) -> f32 {
        let kinds = self.kinds();
        (top(&kinds, kinds.len(), |i| self.rows[i].motion.band_expand()) + MARGIN_Y - SCR_H).max(0.0)
    }

    /// Where element `elem` is: its shelf and column.
    fn locate(&self, elem: u32) -> Option<(usize, usize)> {
        self.rows.iter().enumerate()
            .find_map(|(row, model)| model.elems.iter().position(|e| *e == elem).map(|col| (row, col)))
    }

    fn rect(&self, row: usize, col: usize, at: At) -> Rect {
        let kinds = self.kinds();
        let shelf = &self.rows[row];
        let style = shelf.kind.style();
        let scroll = if at == At::Drawn { self.scroll.pos } else { self.scroll_target };
        let origin = top(&kinds, row, |i| self.rows[i].motion.band_expand());
        card_row::tile_rect(col, style.margin_x, style.w + style.gap, shelf.motion.scroll_x(),
            origin + HEAD_TO_ROW - scroll, (style.w, style.h))
    }

    fn reveal(&mut self, key: FocusKey<u32>) {
        if let Some((row, _)) = self.locate(key.elem) {
            self.rows[row].motion.unfree();
            self.scroll_target = reveal(self.scroll_target, &self.kinds(), row);
        } else if key.elem >= crate::ui::dispatch::STRIP_BASE {
            self.scroll_target = 0.0;
        }
    }

    /// The title of the focused card; a person has nothing a menu could offer.
    fn held(&self, focus: Option<FocusKey<u32>>) -> Option<&PmsMovie> {
        let (row, col) = self.locate(focus.filter(|key| key.entry == self.entry)?.elem)?;
        match &self.rows[row].cards[col] { Card::Media(m) => Some(m), Card::Person(_) => None }
    }

    /// The page to open for element `elem`: a title's detail page, or a person's page.
    fn target(&self, elem: u32) -> Option<ContentArg> {
        let (row, col) = self.locate(elem)?;
        Some(match &self.rows[row].cards[col] {
            Card::Media(m) => ContentArg::Detail { sid: m.sid, rk: m.rk.clone() },
            Card::Person(p) => ContentArg::Person { sid: self.sid, key: p.key.clone(), guid: p.guid.clone(),
                name: p.name.clone(), thumb: p.thumb.clone() },
        })
    }

    fn activate<H: AppLike>(&mut self, elem: u32, fx: &mut Effects<'_, H>) {
        if elem >= crate::ui::dispatch::STRIP_BASE {
            let request = match HomeTab::from_strip_elem(elem) {
                Some(HomeTab::Favourites) => return,
                Some(tab) => ContentReq::MainTab(tab),
                None if elem == crate::ui::dispatch::STRIP_BASE + 4 => ContentReq::Account,
                None => return,
            };
            fx.push(Fx::App(AppFx::Content(request)));
            return;
        }
        if elem == RETRY_ELEM {
            self.request(fx);
            fx.invalidate(Provenance::Input);
            return;
        }
        if let Some(arg) = self.target(elem) {
            fx.push(Fx::App(AppFx::Content(ContentReq::Push(arg))));
        }
    }

    fn tick<H: AppLike>(&mut self, t: nj_machine::machine::Tick, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) {
        self.poll(fx);
        self.wait.tick(!self.landed && self.receipt.is_some(), t, &mut fx.present());
        let focus = cx.focus.current.filter(|key| key.entry == self.entry).and_then(|key| self.locate(key.elem));
        for (i, row) in self.rows.iter_mut().enumerate() {
            let focused = focus.filter(|(r, _)| *r == i).map(|(_, col)| col);
            row.motion.update(row.elems.len(), focused, &row.kind.style(), t.dt());
        }
        let colours = focus.and_then(|(row, col)| match &self.rows[row].cards[col] {
            Card::Media(m) if m.has_blur => Some(m.blur),
            _ => None,
        });
        self.ground.key(colours, PageGround::CARD_W, t.dt());
        let mut present = fx.present();
        nj_machine::motion::spring(&mut self.scroll.pos, &mut self.scroll.vel, self.scroll_target,
            crate::ui::consts::K_SCROLL, t, &mut present);
    }

    /// The read-out in place of the shelves, `ms` into the wait.
    fn status_overlay(&self, ms: u32) -> StatusOverlay<'static> {
        let band = Rect::new(0.0, CONTENT_TOP, SCR_W, SCR_H - CONTENT_TOP - MARGIN_Y);
        if !self.landed && !self.failed {
            StatusOverlay::new(band, msg::jellyfin_favourites_loading_c(), StatusKind::Working).phase(ms)
        } else if self.failed {
            let overlay = StatusOverlay::new(band, msg::jellyfin_favourites_failed_c(), StatusKind::Failed)
                .page(crate::appkit::unread::GLYPH).action(msg::browse_action_retry_c())
                // Reading again: the control stays, with the wait under it.
                .note(self.receipt.is_some().then(msg::jellyfin_favourites_loading_c)).note_busy(true).phase(ms);
            match crate::appkit::unread::check(self.sid) {
                Some(check) => overlay.reason(check),
                None => overlay,
            }
        } else {
            StatusOverlay::new(band, msg::jellyfin_favourites_empty_c(), StatusKind::Empty)
                .reason(msg::jellyfin_favourites_empty_detail_c())
        }
    }

    /// The *Try again* control, while the page offers it.
    fn retry_rect(&self, measure: &dyn nj_machine::machine::Measure) -> Option<Rect> {
        self.failed.then(|| self.status_overlay(0).action_frame_measured(measure)).flatten()
    }

    fn tile<H: AppLike>(&self, row: usize, col: usize, focused: bool, f: &mut DrawFrame<'_, '_, H>, p: Painter) {
        let model = &self.rows[row];
        let style = model.kind.style();
        let rest = self.rect(row, col, At::Drawn);
        let press = if focused && f.press.scale > 0.0 { f.press.scale } else { 1.0 };
        let scale = model.motion.scale(col) * press;
        let rect = rest.scaled(scale);
        if crate::ui::on_axis(rect.x, rect.w, SCR_W, 32.0) {
            let settle = model.motion.settle_lag(model.elems.len(), col, &style);
            let reveal = model.motion.band_reveal();
            match &model.cards[col] {
                Card::Media(m) => {
                    let still = model.kind == Kind::Episode;
                    let art = |m| if still { Art::Still(Some(tile_facts::of(m))) } else { Art::Poster(Some(tile_facts::of(m))) };
                    let resume = if still { None } else { m.resume_frac() };
                    if focused {
                        let label = card_row::poster_label(&tile_facts::of(m)).revealed(reveal).settling(settle);
                        card_row::draw_focused(p, art(m), rect, scale, &style, resume, &label, f.measure);
                    } else {
                        card_row::draw_tile(p, art(m), rect, scale, &style, resume);
                    }
                    if still {
                        widgets::still_overlay(p, &tile_facts::of(m), rect, style.tile_radius(rect, scale), false, f.measure);
                    }
                }
                Card::Person(person) => {
                    let art = Art::Person { sid: self.sid.raw(), key: &person.thumb, res: (300, 300) };
                    if focused {
                        let label = TileLabel::title(&person.name).revealed(reveal).settling(settle);
                        card_row::draw_focused(p, art, rect, scale, &style, None, &label, f.measure);
                    } else {
                        card_row::draw_tile(p, art, rect, scale, &style, None);
                    }
                }
            }
        }
        if !f.records_stops() { return; }
        let elem = model.elems[col];
        let Some(placed) = <Self as Focusable<H>>::place(self, &elem, f.cx, At::Drawn) else { return };
        f.stop(p, Stop { key: self.key(elem), rect: placed.rect, rest_rect: placed.rest_rect, clip: placed.clip,
            hover: Hover::Focus,
            activate: if model.kind.elem_kind() == ElemKind::Bare { Activate::Immediate } else { Activate::Press } });
    }
}

impl<H: AppLike> Machine<H> for FavouritesScreen {
    type Ev = ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        match ev {
            // Read on mount and again whenever the page comes back into view: what was unmarked
            // on a detail page has gone by the time Back lands here.
            ScreenEvent::Mount | ScreenEvent::Enter(_) => self.request(fx),
            ScreenEvent::Uncover => self.read_again(fx),
            // A watched mark has gone out, and later once more: the server has answered it.
            ScreenEvent::StoreChanged(ord, _) if *ord == crate::stores::StoreId::ViewState.ord() => self.read_again(fx),
            ScreenEvent::Tick(t) => self.tick(*t, cx, fx),
            ScreenEvent::Activate(elem) => self.activate(*elem, fx),
            ScreenEvent::PressCommit(_) => {
                if let Some(key) = cx.focus.current.filter(|k| k.entry == self.entry) {
                    self.activate(key.elem, fx);
                }
            }
            ScreenEvent::PressHold(_) => return hold_card(self, self.held(cx.focus.current), cx, fx),
            ScreenEvent::FocusMoved { to, .. } => {
                // A hover moves focus, never the page.
                if !cx.focus.page_held { self.reveal(*to); }
                fx.invalidate(Provenance::Input);
            }
            ScreenEvent::Input(input) => match &input.kind {
                InputKind::Key { key: Key::Back, edge: Edge::Down, .. } => {
                    fx.push(Fx::App(AppFx::Content(ContentReq::Back)));
                }
                InputKind::Wheel { dy } => {
                    self.scroll_target = card_row::wheel(self.scroll_target, *dy, self.max_scroll());
                    fx.invalidate(Provenance::Input);
                }
                // The pointer's sideways glide moves the shelf under it, left where it put it until a
                // key moves along it or a click lands on one of its cards.
                InputKind::Pan { dx, y, .. } => {
                    let kinds = self.kinds();
                    let at = |i| top(&kinds, i, |i| self.rows[i].motion.band_expand()) - self.scroll.pos;
                    if let Some(i) = (0..kinds.len()).find(|&i| dx.is_finite() && *y >= at(i) && *y < at(i + 1)) {
                        let row = &mut self.rows[i];
                        fx.invalidate(Provenance::Input);
                        return row.motion.glide(*dx, row.elems.len(), &row.kind.style());
                    }
                    return Handled::No;
                }
                // A click brings the page to what it clicked, the way a key's move does.
                InputKind::Click { hit: Some(hit), .. } => {
                    self.reveal(self.key(*hit));
                    return Handled::No;
                }
                _ => return Handled::No,
            },
            _ => return Handled::No,
        }
        Handled::Yes
    }
}

impl<H: AppLike> Focusable<H> for FavouritesScreen {
    fn groups(&self, cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        if let Some(extent) = self.retry_rect(cx.measure) {
            out.push(GroupSpec { id: STATUS_GROUP, kind: GroupKind::Free, seat: Seat::First,
                reachable: AxisMask::BOTH, edge: [EdgeRule::Stop; 4], extent, len: 1, elem: ElemKind::Bare });
        }
        for (i, row) in self.rows.iter().enumerate() {
            out.push(GroupSpec { id: row.kind.group(), kind: GroupKind::Row { wrap: false }, seat: Seat::Projected,
                reachable: AxisMask::BOTH,
                edge: [EdgeRule::Geometric, EdgeRule::Geometric, EdgeRule::Stop, EdgeRule::Stop],
                extent: self.rect(i, 0, At::SpringTarget), len: row.elems.len(), elem: row.kind.elem_kind() });
        }
    }
    fn group_of(&self, key: &u32, _: &Cx<'_, H>) -> Option<GroupId> {
        if *key == RETRY_ELEM { return self.failed.then_some(STATUS_GROUP); }
        self.locate(*key).map(|(row, _)| self.rows[row].kind.group())
    }
    fn neighbour(&self, key: FocusKey<u32>, dir: Dir, _: &Cx<'_, H>) -> Step<u32> {
        let Some((row, col)) = self.locate(key.elem) else { return Step::Edge };
        let next = match dir {
            Dir::Left => col.checked_sub(1),
            Dir::Right => Some(col + 1),
            _ => None,
        };
        next.and_then(|col| self.rows[row].elems.get(col)).map_or(Step::Edge, |elem| Step::Move(self.key(*elem)))
    }
    fn place(&self, key: &u32, cx: &Cx<'_, H>, at: At) -> Option<Placed> {
        if *key == RETRY_ELEM {
            let rect = self.retry_rect(cx.measure)?;
            return Some(Placed { rect, rest_rect: rect, clip: Rect::FULL, index: Some(0) });
        }
        let (row, col) = self.locate(*key)?;
        let rect = self.rect(row, col, at);
        let painted = if at == At::Drawn { rect.scaled(self.rows[row].motion.scale(col)) } else { rect };
        // The page paints beneath the glass, but the standing strip owns those hits.
        let floor = widgets::TOP_BAR_BOTTOM;
        Some(Placed { rect: painted, rest_rect: rect, clip: Rect::new(0.0, floor, SCR_W, SCR_H - floor),
            index: Some(col as u32) })
    }
    fn reconcile(&self, want: FocusKey<u32>, _: &Cx<'_, H>) -> FocusKey<u32> {
        if want.entry == self.entry && self.locate(want.elem).is_some() { return want; }
        // A card that left its shelf hands focus to whatever now stands in its place there.
        if let Some(old) = self.keys.iter().find(|key| key.elem == want.elem) {
            if let Some(row) = self.rows.iter().find(|row| row.kind == old.kind) {
                return self.key(row.elems[old.slot.min(row.elems.len() - 1)]);
            }
        }
        match self.rows.first() {
            Some(row) => self.key(row.elems[0]),
            None if self.failed => self.key(RETRY_ELEM),
            None => self.key(HomeTab::Favourites.strip_elem()),
        }
    }
    fn seat(&self, group: GroupId, from: Placed, _: &Cx<'_, H>) -> FocusKey<u32> {
        if group == STATUS_GROUP { return self.key(RETRY_ELEM); }
        let Some(row) = self.rows.iter().find(|row| row.kind.group() == group) else {
            return self.key(HomeTab::Favourites.strip_elem());
        };
        let style = row.kind.style();
        let col = card_row::column_near_x(from.rect.cx(), style.margin_x, style.w + style.gap, style.w,
            row.motion.scroll_x(), row.elems.len(), from.index.unwrap_or(0) as usize);
        self.key(row.elems[col.min(row.elems.len() - 1)])
    }
}

impl<H: AppLike> Screen<H> for FavouritesScreen {
    fn name(&self) -> &'static str { NAME }
    fn strip_reachable(&self) -> bool { true }
    fn state(&self) -> &dyn LogicalState { self }
    fn crumb(&self, _: &Cx<'_, H>) -> Option<Cow<'_, str>> { None }
    fn prepare(&mut self, _: &mut Budget, _: &Cx<'_, H>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        nj_gfx::gfx::frame_clear(theme::CLEAR_RGB.0, theme::CLEAR_RGB.1, theme::CLEAR_RGB.2);
        let p = f.painter.alpha(f.page_alpha);
        self.ground.draw(p, Rect::FULL);
        if self.rows.is_empty() {
            let key = self.key(RETRY_ELEM);
            self.status_overlay(self.wait.ms()).focused(f.focus.current == Some(key)).draw_measured(&Env::inert(), p, f.measure);
            if let Some(rect) = self.retry_rect(f.measure) {
                f.stop(p, Stop { key, rect, rest_rect: rect, clip: Rect::FULL, hover: Hover::Focus,
                    activate: Activate::Direct });
            }
            return;
        }
        let kinds = self.kinds();
        let focus = f.focus.current.filter(|key| key.entry == self.entry).and_then(|key| self.locate(key.elem));
        for (i, row) in self.rows.iter().enumerate() {
            let shelf = top(&kinds, i, |j| self.rows[j].motion.band_expand()) - self.scroll.pos;
            if !crate::ui::on_axis(shelf, block_h(row.kind, row.motion.band_expand()), SCR_H, 0.0) { continue; }
            card_row::draw_heading(p, row.kind.title(), "", MARGIN_X, shelf - row.motion.lift(), f32::INFINITY,
                f.measure);
            let focused = focus.filter(|(r, _)| *r == i).map(|(_, col)| col);
            for col in (0..row.elems.len()).filter(|col| Some(*col) != focused) {
                self.tile(i, col, false, f, p);
            }
            if let Some(col) = focused {
                self.tile(i, col, true, f, p);
            }
        }
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn redraw_focused(&self, f: &mut DrawFrame<'_, '_, H>, focus: Option<FocusKey<u32>>) {
        let Some((row, col)) = focus.filter(|key| key.entry == self.entry).and_then(|key| self.locate(key.elem)) else { return };
        let p = f.painter.alpha(f.page_alpha);
        self.tile(row, col, true, f, p);
    }
    fn glides(&self) -> bool { true }
    fn links(&self, out: &mut Vec<Link>) {
        use crate::ui::containers::tabs::STRIP;
        if self.failed {
            out.push(Link { from: STRIP, dir: Dir::Down, to: STATUS_GROUP });
            out.push(Link { from: STATUS_GROUP, dir: Dir::Up, to: STRIP });
        }
        if let Some(first) = self.rows.first() {
            out.push(Link { from: STRIP, dir: Dir::Down, to: first.kind.group() });
            out.push(Link { from: first.kind.group(), dir: Dir::Up, to: STRIP });
        }
        for pair in self.rows.windows(2) {
            out.push(Link { from: pair[0].kind.group(), dir: Dir::Down, to: pair[1].kind.group() });
            out.push(Link { from: pair[1].kind.group(), dir: Dir::Up, to: pair[0].kind.group() });
        }
    }
    fn as_any(&self) -> Option<&dyn std::any::Any> { Some(self) }
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> { Some(self) }
}

impl LogicalState for FavouritesScreen {
    fn write(&self, c: &mut Canon) {
        c.u32(u32::from(self.sid.raw())).bool(self.receipt.is_some()).bool(self.landed).bool(self.failed)
            .u32(self.next_elem).seq(self.keys.len());
        for key in &self.keys {
            c.u32(key.kind.ordinal()).str(&key.id).u32(key.elem).u64(key.slot as u64);
        }
        c.seq(self.rows.len());
        for row in &self.rows {
            c.u32(row.kind.ordinal()).seq(row.elems.len());
            for elem in &row.elems { c.u32(*elem); }
            row.motion.write_motion(c);
        }
        c.f32(self.scroll.pos).f32(self.scroll.vel).f32(self.scroll_target);
        self.ground.write_motion(c);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("favourites sid={} busy={} landed={} failed={} rows={}", self.sid.raw(),
            self.receipt.is_some(), self.landed, self.failed,
            self.rows.iter().map(|row| row.elems.len().to_string()).collect::<Vec<_>>().join(",")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jf::models::BaseItemDto;
    use crate::ui::screen::By;

    struct TestHost;
    impl nj_machine::machine::Host for TestHost {
        type Arg = crate::ui::fixture::FixtureArg;
        type Fx = AppFx;
        type Msg = crate::screens::registry::AppMsg;
        type Elem = u32;
        type Views<'a> = ();
        type Init = crate::ui::fixture::FixtureArg;
        type Memory = ();
    }

    fn effects(f: impl FnOnce(&mut Effects<'_, TestHost>)) -> Vec<AppFx> {
        let mut out = Vec::new();
        let mut present = nj_machine::present::Present::new();
        f(&mut Effects::new(&mut out, nj_machine::machine::MachineId::Session, &mut present));
        out.into_iter().filter_map(|e| match e.fx { Fx::App(fx) => Some(fx), _ => None }).collect()
    }

    fn item(kind: &str, n: u32, name: &str) -> BaseItemDto {
        BaseItemDto { id: format!("{n:032x}"), kind: kind.into(), name: name.into(), ..Default::default() }
    }

    fn person(n: u32, name: &str) -> Person {
        Person { name: name.into(), key: n.to_string(), guid: format!("{n:032x}"), thumb: format!("/thumb/{n}") }
    }

    fn screen() -> FavouritesScreen { FavouritesScreen::new(EntryId(3), ServerId::UNSET) }

    /// Every kind read, and nothing in any of them.
    fn nothing() -> Favourites {
        Favourites { movies: Some(vec![]), shows: Some(vec![]), episodes: Some(vec![]), people: Some(vec![]) }
    }

    fn with_cx<R>(s: &FavouritesScreen, f: impl FnOnce(&Cx<'_, TestHost>) -> R) -> R {
        let measure = crate::ui::fixture::FixtureMeasure;
        f(&Cx { views: (), tick: Default::default(), measure: &measure, press: Default::default(),
            focus: Default::default(), owner: nj_machine::machine::InputOwner::Entry(s.entry) })
    }

    fn reconciled(s: &FavouritesScreen, want: u32) -> u32 {
        with_cx(s, |cx| <FavouritesScreen as Focusable<TestHost>>::reconcile(s, s.key(want), cx).elem)
    }

    fn elem(screen: &FavouritesScreen, kind: Kind, col: usize) -> u32 {
        screen.rows.iter().find(|row| row.kind == kind).unwrap().elems[col]
    }

    /// One shelf a kind with something in it, in the page's order; an empty kind has no shelf.
    #[test]
    fn only_the_kinds_with_favourites_get_a_shelf_in_order() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        s.land(Favourites {
            movies: Some(vec![item("Movie", 1, "Alien")]),
            episodes: Some(vec![item("Episode", 2, "Pilot"), item("Episode", 3, "Finale")]),
            people: Some(vec![person(4, "Ada")]),
            ..nothing()
        });
        assert_eq!(s.kinds(), [Kind::Movie, Kind::Episode, Kind::Person]);
        assert_eq!(s.rows[1].elems.len(), 2);
        // Each shelf stacks one block below the last, and the episodes are landscape stills.
        let tops: Vec<f32> = (0..3).map(|i| s.rect(i, 0, At::SpringTarget).y).collect();
        assert!(tops[0] < tops[1] && tops[1] < tops[2]);
        assert!(s.rect(1, 0, At::SpringTarget).w > s.rect(1, 0, At::SpringTarget).h);
        assert!(s.rows[2].kind.style().circular);
    }

    /// A title opens its detail page; a person opens the page Search would have opened.
    #[test]
    fn a_card_opens_its_detail_page_and_a_person_their_page() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        s.land(Favourites { shows: Some(vec![item("Series", 5, "Show")]), people: Some(vec![person(6, "Ada")]), ..nothing() });
        let show = elem(&s, Kind::Show, 0);
        let sent = effects(|fx| s.activate(show, fx));
        let rk = match &s.rows[0].cards[0] { Card::Media(m) => m.rk.clone(), Card::Person(_) => unreachable!() };
        assert!(matches!(&sent[..], [AppFx::Content(ContentReq::Push(ContentArg::Detail { rk: r, .. }))] if *r == rk));
        let ada = elem(&s, Kind::Person, 0);
        let sent = effects(|fx| s.activate(ada, fx));
        assert!(matches!(&sent[..], [AppFx::Content(ContentReq::Push(ContentArg::Person { key, guid, name, thumb, .. }))]
            if key == "6" && *guid == format!("{:032x}", 6) && name == "Ada" && thumb == "/thumb/6"));
        // The strip's own pill is where the page already is; another pill is a tab change.
        assert!(effects(|fx| s.activate(HomeTab::Favourites.strip_elem(), fx)).is_empty());
        assert!(matches!(&effects(|fx| s.activate(HomeTab::Home.strip_elem(), fx))[..],
            [AppFx::Content(ContentReq::MainTab(HomeTab::Home))]));
    }

    /// Every entry into view reads again, one read at a time; a failed read keeps the shelves.
    #[test]
    fn the_page_reads_again_on_return_and_keeps_its_shelves_when_a_read_fails() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        let reply = |fx: &[AppFx]| match fx {
            [AppFx::Favourites { reply, .. }] => reply.clone(),
            other => panic!("expected one read, got {}", other.len()),
        };
        let first = reply(&effects(|fx| s.request(fx)));
        assert!(effects(|fx| s.request(fx)).is_empty(), "one read at a time");
        first.send(Some(Favourites { movies: Some(vec![item("Movie", 1, "Alien")]), ..nothing() })).unwrap();
        effects(|fx| s.poll(fx));
        assert_eq!(s.kinds(), [Kind::Movie]);
        let again = reply(&effects(|fx| s.request(fx)));
        again.send(None).unwrap();
        effects(|fx| s.poll(fx));
        assert_eq!(s.kinds(), [Kind::Movie], "a failed read keeps what was on show");
        assert!(!s.failed);
        // Unmarked elsewhere: the next read empties the page into its read-out.
        let last = reply(&effects(|fx| s.request(fx)));
        last.send(Some(nothing())).unwrap();
        effects(|fx| s.poll(fx));
        assert!(s.rows.is_empty() && s.landed && !s.failed);
    }

    /// A re-read keeps a card's key, and one that drops the focused card leaves focus in its place.
    #[test]
    fn focus_follows_identity_and_falls_back_within_the_shelf() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        let movies = |ids: &[u32]| Favourites { movies: Some(ids.iter().map(|n| item("Movie", *n, "M")).collect()),
            people: Some(vec![person(9, "Ada")]), ..nothing() };
        s.land(movies(&[1, 2, 3]));
        let second = elem(&s, Kind::Movie, 1);
        let third = elem(&s, Kind::Movie, 2);
        s.land(movies(&[3, 1]));
        assert_eq!(elem(&s, Kind::Movie, 0), third, "the same card keeps its key");
        assert_eq!(reconciled(&s, second), elem(&s, Kind::Movie, 1), "focus stays at its place in the shelf");
        s.land(Favourites { people: Some(vec![person(9, "Ada")]), ..nothing() });
        assert_eq!(reconciled(&s, second), elem(&s, Kind::Person, 0), "a vanished shelf hands focus to the first");
        s.land(nothing());
        assert_eq!(reconciled(&s, second), HomeTab::Favourites.strip_elem(), "nothing left: the pill");
    }

    /// Each kind fails on its own: its shelf stays, where it stood, and the others show what was read.
    #[test]
    fn a_kind_that_was_not_read_keeps_its_shelf_and_the_others_move_on() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        let movies = |n| Some(vec![item("Movie", n, "M")]);
        let shows = Some(vec![item("Series", 5, "Show")]);
        let people = Some(vec![person(9, "Ada")]);
        s.land(Favourites { shows: None, movies: movies(1), people: people.clone(), ..nothing() });
        assert_eq!(s.kinds(), [Kind::Movie, Kind::Person], "one failed read does not take the page");
        assert!(!s.failed);
        s.land(Favourites { shows, movies: movies(1), people, ..nothing() });
        let show = elem(&s, Kind::Show, 0);
        s.land(Favourites { shows: None, movies: movies(2), ..nothing() });
        assert_eq!(s.kinds(), [Kind::Movie, Kind::Show], "an empty answer removes a shelf, a failed one does not");
        assert_eq!(elem(&s, Kind::Show, 0), show);
        assert!(matches!(&s.rows[0].cards[0], Card::Media(m) if m.rk == crate::jf::ids::intern(&format!("{:032x}", 2)).to_string()));
        s.land(nothing());
        s.land(Favourites::default());
        assert!(s.rows.is_empty() && !s.failed, "known to be empty: a failed read says nothing else");
    }

    /// With nothing to show, the page offers Try again. The control keeps its place and its way to the
    /// strip while the read is out, says so, and gives way to what was read.
    #[test]
    fn a_page_that_could_not_be_read_offers_to_try_again() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        let groups = |s: &FavouritesScreen| with_cx(s, |cx| {
            let mut out = Vec::new();
            <FavouritesScreen as Focusable<TestHost>>::groups(s, cx, &mut out);
            out.iter().map(|group| group.id).collect::<Vec<_>>()
        });
        let links = |s: &FavouritesScreen| {
            let mut out = Vec::new();
            <FavouritesScreen as Screen<TestHost>>::links(s, &mut out);
            out.iter().map(|link| (link.from, link.to)).collect::<Vec<_>>()
        };
        use crate::ui::containers::tabs::STRIP;
        assert!(groups(&s).is_empty(), "still loading");
        s.land(Favourites { movies: Some(vec![]), ..Default::default() });
        assert!(s.failed, "nothing is known of the other kinds, so this is not an empty page");
        assert_eq!(groups(&s), [STATUS_GROUP]);
        assert_eq!(links(&s), [(STRIP, STATUS_GROUP), (STATUS_GROUP, STRIP)]);
        assert!(with_cx(&s, |cx| <FavouritesScreen as Focusable<TestHost>>::place(&s, &RETRY_ELEM, cx, At::Drawn)).is_some());

        let sent = effects(|fx| s.activate(RETRY_ELEM, fx));
        let [AppFx::Favourites { reply, .. }] = &sent[..] else { panic!("one read") };
        assert!(s.status_overlay(0).note.is_some() && s.status_overlay(0).note_busy);
        assert_eq!((groups(&s), links(&s)), (vec![STATUS_GROUP], vec![(STRIP, STATUS_GROUP), (STATUS_GROUP, STRIP)]));
        assert!(effects(|fx| s.activate(RETRY_ELEM, fx)).is_empty(), "one read at a time");
        reply.send(None).unwrap();
        effects(|fx| s.poll(fx));
        assert!(s.failed && s.status_overlay(0).note.is_none());
        assert_eq!(reconciled(&s, RETRY_ELEM), RETRY_ELEM);
        s.land(Favourites { movies: Some(vec![item("Movie", 1, "Alien")]), ..Default::default() });
        assert_eq!(groups(&s), [Kind::Movie.group()]);
        assert_eq!(reconciled(&s, RETRY_ELEM), elem(&s, Kind::Movie, 0));
        s.land(nothing());
        assert_eq!(reconciled(&s, RETRY_ELEM), HomeTab::Favourites.strip_elem(), "an empty page has no control");
    }

    fn stepped(s: &mut FavouritesScreen, ev: ScreenEvent<TestHost>, focus: Option<u32>) -> (Handled, Vec<AppFx>) {
        let measure = crate::ui::fixture::FixtureMeasure;
        let cx = Cx::<TestHost> { views: (), tick: Default::default(), measure: &measure, press: Default::default(),
            focus: nj_machine::machine::FocusRead { current: focus.map(|elem| s.key(elem)), ..Default::default() },
            owner: nj_machine::machine::InputOwner::Entry(s.entry) };
        let mut handled = Handled::No;
        let sent = effects(|fx| handled = Machine::<TestHost>::step(s, &ev, &cx, fx));
        (handled, sent)
    }

    /// Holding OK on a title sends its menu, beside the card; a person has none.
    #[test]
    fn holding_a_title_sends_its_menu_and_a_person_has_none() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        s.land(Favourites { movies: Some(vec![item("Movie", 1, "Alien"), item("Movie", 2, "Brazil")]),
            people: Some(vec![person(9, "Ada")]), ..nothing() });
        let hold = || ScreenEvent::PressHold(nj_machine::machine::PressId(1));
        let second = elem(&s, Kind::Movie, 1);
        let at = with_cx(&s, |cx| <FavouritesScreen as Focusable<TestHost>>::place(&s, &second, cx, At::Drawn)).unwrap().rect;
        let (handled, sent) = stepped(&mut s, hold(), Some(second));
        assert_eq!(handled, Handled::Yes);
        let [AppFx::Content(ContentReq::ItemMenu(arg))] = &sent[..] else { panic!("one menu") };
        let Card::Media(row) = &s.rows[0].cards[1] else { unreachable!() };
        assert_eq!((&arg.rk, arg.host, arg.focus), (&row.rk, s.entry, Some(s.key(second))));
        assert_eq!(arg.anchor, [at.x, at.y, at.w, at.h].map(f32::to_bits));
        let ada = elem(&s, Kind::Person, 0);
        let (handled, sent) = stepped(&mut s, hold(), Some(ada));
        assert!(handled == Handled::No && sent.is_empty());
    }

    /// A mark set from the menu is written after the menu has closed, and a favourite is unmarked while a
    /// title's page covers this one. Each reads again and takes no answer from before.
    #[test]
    fn a_change_is_read_again_and_an_earlier_answer_is_not_taken() {
        let _lock = nj_base::testlock::serial();
        for changed in [ScreenEvent::StoreChanged(crate::stores::StoreId::ViewState.ord(), 1), ScreenEvent::Uncover] {
            let mut s = screen();
            let early = effects(|fx| s.request(fx));
            let [AppFx::Favourites { reply: early, .. }] = &early[..] else { panic!("one read") };
            early.send(Some(nothing())).unwrap();
            let (_, sent) = stepped(&mut s, changed, None);
            let [AppFx::Favourites { reply, .. }] = &sent[..] else { panic!("read again") };
            reply.send(Some(Favourites { movies: Some(vec![item("Movie", 1, "Alien")]), ..nothing() })).unwrap();
            effects(|fx| s.poll(fx));
            assert_eq!(s.kinds(), [Kind::Movie]);
        }
    }

    /// A short wait shows nothing. A longer one is told, although nothing else moves on the page, and
    /// a wait that ended counts from the start the next time.
    #[test]
    fn the_loading_read_out_appears_only_when_the_wait_is_long() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        let measure = crate::ui::fixture::FixtureMeasure;
        let tick = |s: &mut FavouritesScreen, ms: u32| {
            let cx = Cx::<TestHost> { views: (), tick: Default::default(), measure: &measure, press: Default::default(),
                focus: Default::default(), owner: nj_machine::machine::InputOwner::Entry(s.entry) };
            let (mut out, mut present) = (Vec::new(), nj_machine::present::Present::new());
            s.tick(nj_machine::machine::Tick { ms, dt_us: 16_000 }, &cx,
                &mut Effects::new(&mut out, nj_machine::machine::MachineId::Session, &mut present));
            (s.status_overlay(s.wait.ms()).shows(), present.changed())
        };
        let _reply = effects(|fx| s.request(fx));
        assert_eq!(tick(&mut s, 10_000), (false, true));
        assert_eq!(tick(&mut s, 10_499), (false, true), "the page keeps drawing towards the read-out");
        assert_eq!(tick(&mut s, 10_500), (true, true));
        s.receipt = None;
        tick(&mut s, 10_516);
        let _reply = effects(|fx| s.request(fx));
        assert!(!tick(&mut s, 20_000).0);
        s.receipt = None;
        s.failed = true;
        assert!(tick(&mut s, 20_016).0, "a failure is said at once");
    }

    /// The wheel moves the page and a hover does not; a key's move brings it to the focused shelf.
    #[test]
    fn the_wheel_moves_the_page_and_a_hover_does_not() {
        let _lock = nj_base::testlock::serial();
        let mut s = screen();
        s.land(Favourites { movies: Some(vec![item("Movie", 1, "Alien")]), shows: Some(vec![item("Series", 2, "Lost")]),
            people: Some(vec![person(4, "Ada")]), ..nothing() });
        assert!(<FavouritesScreen as Screen<TestHost>>::glides(&s));
        let (first, last) = (s.key(elem(&s, Kind::Movie, 0)), s.key(elem(&s, Kind::Person, 0)));
        let run = |s: &mut FavouritesScreen, on: FocusKey<u32>, ev: ScreenEvent<TestHost>| {
            let cx = Cx { views: (), tick: Default::default(), measure: &crate::ui::fixture::FixtureMeasure,
                press: Default::default(), focus: nj_machine::machine::FocusRead { current: Some(on),
                    // the dispatcher hands the page to the pointer before it delivers a hover
                    page_held: matches!(ev, ScreenEvent::FocusMoved { by: By::Pointer, .. }), ..Default::default() },
                owner: nj_machine::machine::InputOwner::Entry(EntryId(3)) };
            effects(|fx| { s.step(&ev, &cx, fx); });
        };
        let wheel = |dy| ScreenEvent::Input(nj_machine::machine::InputEvent { at: Default::default(),
            source: nj_machine::machine::Source::Script, kind: InputKind::Wheel { dy } });
        run(&mut s, first, wheel(-0.5));
        let rolled = s.scroll_target;
        assert!((rolled - 0.5 * card_row::ROW_PITCH_FIXED).abs() < 0.01, "half a row: {rolled}");
        run(&mut s, last, ScreenEvent::FocusMoved { from: Some(first), to: last, by: By::Pointer });
        assert_eq!(s.scroll_target, rolled, "a hover moves focus, not the page");
        run(&mut s, last, ScreenEvent::FocusMoved { from: Some(first), to: last, by: By::Dir });
        assert!(s.scroll_target > rolled, "a key brings the page to its shelf");
        for _ in 0..50 { run(&mut s, last, wheel(-1.0)); }
        assert!(s.scroll_target <= s.max_scroll().max(reveal(0.0, &s.kinds(), 2)), "never past the end");
        for _ in 0..50 { run(&mut s, last, wheel(1.0)); }
        assert_eq!(s.scroll_target, 0.0, "nor past the top");
    }

    #[test]
    fn a_shelf_scrolls_only_as_far_as_its_own_block_needs() {
        let all = [Kind::Movie, Kind::Show, Kind::Episode, Kind::Person];
        assert_eq!(reveal(0.0, &all, 0), 0.0);
        let want = reveal(0.0, &all, 3);
        assert!(want > 0.0);
        let shelf = top(&all, 3, |i| if i == 3 { 1.0 } else { 0.0 });
        assert!(shelf + block_h(Kind::Person, 1.0) - want <= SCR_H);
        assert!(shelf - want >= CONTENT_TOP);
    }
}
