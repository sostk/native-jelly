//! The standing playlist tab and its contents share the library's six-column portrait grid.
//! The detail readout stays in view as the user moves through long lists or duplicate entries.
use std::ffi::CStr;

use super::*;
use crate::ui::card_row::{Face, RowStyle, TileLabel};
use crate::ui::consts::{CARD_H, GAP, MARGIN_X, MARGIN_Y, POSTER_POP, SCR_H, SCR_W};
use crate::ui::control_line::{ControlLine, Edge as LineEdge, Way};
use crate::ui::fmt::{self, RatingScale};
use crate::ui::icons::Icon;
use crate::ui::label::{HAlign, Label, VAlign};
use crate::ui::poster_grid::{self, Wall, COLS};
use crate::ui::screen::{Activate, AxisMask, EdgeRule, ElemKind, GroupKind, Hover, Seat, Stop};
use crate::ui::text_view::TextView;
use crate::ui::theme::{self, size, space};
use crate::ui::tile::{TileFacts, TileKind};
use crate::ui::widgets::{self, Art, Button, RatingCell, StatusKind, StatusOverlay, StatusTiles};
use crate::ui::{Env, Painter, View};
use nj_machine::machine::Measure;
use nj_machine::present::PresentEvent;

const TOOLS: GroupId = GroupId(1);
pub(super) const GRID: GroupId = GroupId(2);
/// The group of the *Try again* of a page that could not be read.
const READ_OUT: GroupId = GroupId(3);
pub(super) const EDIT: u32 = 13;
/// The first grid element key; the toolbar's controls sit below it.
const FIRST: u32 = 32;
const CREATE: u32 = 1;
pub(super) const RETRY: u32 = 12;
/// The header: the page's or the list's name, the selected item's title and one line of facts. Its
/// height never depends on the item, so the wall never moves.
pub(super) const HEADER: f32 = widgets::TOP_BAR_BOTTOM + space::MD;
/// The capitals of a LABEL line and of a DISPLAY title.
const LABEL_CAP: f32 = 20.0;
const TITLE_CAP: f32 = 36.0;
/// The title's cap top.
const TITLE: f32 = HEADER + LABEL_CAP + space::SM;
/// The middle of the line of facts.
const META: f32 = TITLE + TITLE_CAP + space::MD + LABEL_CAP * 0.5;
/// The posters of a playlist carry their names on the picture, and nothing under it.
const STYLE: RowStyle = RowStyle { text_h: 0.0, ..poster_grid::STYLE };
/// The header stays where it is, so its distance is kept from the focused poster.
const GRID_TOP: f32 = META + LABEL_CAP * 0.5 + GAP + POSTER_POP;
const GRID_CLIP: Rect = Rect::new(0.0, GRID_TOP - space::MD, SCR_W, SCR_H - GRID_TOP + space::MD);
/// Where the grid stands, for what is said in its place.
const GRID_REGION: Rect = Rect::new(0.0, GRID_TOP, SCR_W, SCR_H - GRID_TOP - MARGIN_Y);

/// **The grid's stable element keys.** A playlist (on the Lists page) or an entry (on a playlist's
/// page) keeps one key for the screen's life, interned from its id the first time it appears, so the
/// engine's focus and remembered seat follow the item when the list around it changes. A key whose
/// item left falls back to whatever now sits at the position it was last seen at (`fallback`), as
/// the Library grid does.
#[derive(Default)]
pub(super) struct GridKeys {
    ids: Vec<(Page, String)>,
    /// id → key, one map per grid page (Lists, Entries), so a lookup by `&str` allocates nothing.
    elems: [HashMap<String, u32>; 2],
    /// Each key's position at the last sync it was present at.
    known: HashMap<u32, usize>,
}
impl GridKeys {
    fn slot(page: Page) -> usize {
        usize::from(page != Page::Lists)
    }
    /// Intern every id of both lists (a new one gets the next key; only that allocates) and record
    /// their positions. Runs after every event, so a settled page pays one lookup per item.
    pub(super) fn sync(&mut self, lists: &[Playlist], entries: &[Entry]) {
        for (index, p) in lists.iter().enumerate() {
            self.place(Page::Lists, &p.id, index);
        }
        for (index, e) in entries.iter().enumerate() {
            self.place(Page::Entries, &e.id, index);
        }
    }
    fn place(&mut self, page: Page, id: &str, index: usize) {
        let elem = match self.elems[Self::slot(page)].get(id) {
            Some(&elem) => elem,
            None => {
                let elem = FIRST + self.ids.len() as u32;
                self.ids.push((page, id.to_string()));
                self.elems[Self::slot(page)].insert(id.to_string(), elem);
                elem
            }
        };
        if self.known.get(&elem) != Some(&index) {
            self.known.insert(elem, index);
        }
    }
    pub(super) fn elem(&self, page: Page, id: &str) -> Option<u32> {
        self.elems[Self::slot(page)].get(id).copied()
    }
    fn id(&self, elem: u32) -> Option<&(Page, String)> {
        self.ids.get(elem.checked_sub(FIRST)? as usize)
    }
    /// Where a key's item was last seen.
    fn last_index(&self, elem: u32) -> Option<usize> {
        self.known.get(&elem).copied()
    }
    pub(super) fn write(&self, c: &mut Canon) {
        c.seq(self.ids.len());
        for (page, id) in &self.ids {
            c.u8(*page as u8).str(id);
        }
        let mut known: Vec<_> = self.known.iter().collect();
        known.sort();
        c.seq(known.len());
        for (elem, index) in known {
            c.u32(*elem).u32(*index as u32);
        }
    }
}

enum Card<'a> { List(&'a Playlist, &'a str), Video(&'a Entry) }

impl<'a> Card<'a> {
    fn facts(&self, sid: ServerId) -> TileFacts<'a> {
        let (owner, kind, title, thumb) = match self {
            Self::List(p, thumb) => (*p as *const Playlist as usize, TileKind::Collection, &p.name, *thumb),
            Self::Video(e) => (*e as *const Entry as usize, TileKind::Other, &e.name, e.thumb.as_str()),
        };
        TileFacts { owner, src: sid.raw(), kind, title, thumb, ..Default::default() }
    }
}

/// Localized display strings for the selected card, rebuilt when the source rows or focus change.
pub(super) struct Preview {
    key: (Page, usize),
    line: String,
    rating: Option<String>,
}

impl Preview {
    fn new(key: (Page, usize), card: Card<'_>) -> Self {
        let (line, rating) = match card {
            Card::List(p, _) => (p.count.map_or_else(String::new, |n| fmt::item_count(i64::from(n))), None),
            Card::Video(e) => {
                let mut parts = Vec::new();
                if let Some(year) = e.year { parts.push(year.to_string()); }
                if let Some(ms) = e.runtime_ms { parts.push(fmt::dur_short(ms)); }
                if !e.certificate.is_empty() { parts.push(e.certificate.clone()); }
                parts.extend(e.genres.iter().cloned());
                (parts.join("  ·  "), e.rating.map(|v| fmt::rating_score(RatingScale::OutOfTen, v)))
            }
        };
        Self { key, line, rating }
    }
}

impl PlaylistsScreen {
    pub(super) fn browsing(&self) -> bool {
        self.item.is_none() && matches!(self.page, Page::Lists | Page::Entries)
    }

    #[cfg(test)]
    pub(super) fn len_for_test(&self) -> usize {
        self.len()
    }

    pub(super) fn len(&self) -> usize {
        if self.page == Page::Lists { self.lists.len() } else { self.entries.len() }
    }

    fn card(&self, index: usize) -> Option<Card<'_>> {
        if self.page == Page::Lists { self.lists.get(index).map(|p| {
            Card::List(p, self.member_covers.get(&p.id).unwrap_or(&p.thumb))
        }) }
        else { self.entries.get(index).map(Card::Video) }
    }

    /// The page whose items the grid shows: the Lists page, or a playlist's entries.
    fn grid_page(&self) -> Page {
        if self.page == Page::Lists { Page::Lists } else { Page::Entries }
    }

    /// The grid position of element `elem`'s item on this page, `None` when it is not here.
    pub(super) fn index(&self, elem: u32) -> Option<usize> {
        let (page, id) = self.keys.id(elem)?;
        if *page != self.grid_page() {
            return None;
        }
        if self.page == Page::Lists { self.lists.iter().position(|p| &p.id == id) }
        else { self.entries.iter().position(|e| &e.id == id) }
    }

    /// The element key of the item at grid position `index`.
    pub(super) fn elem(&self, index: usize) -> Option<u32> {
        let id = if self.page == Page::Lists { &self.lists.get(index)?.id } else { &self.entries.get(index)?.id };
        self.keys.elem(self.grid_page(), id)
    }

    /// A key whose item left this page: the item now at the position it was last seen at (the
    /// last item when the list got shorter), as the Library grid recovers.
    pub(super) fn fallback(&self, elem: u32) -> Option<u32> {
        let (page, _) = self.keys.id(elem)?;
        if *page != self.grid_page() || self.len() == 0 {
            return None;
        }
        self.elem(self.keys.last_index(elem)?.min(self.len() - 1))
    }

    pub(super) fn key(&self, elem: u32) -> FocusKey<u32> { FocusKey { entry: self.entry, elem } }

    fn primary(&self) -> u32 { if self.page == Page::Lists { CREATE } else { EDIT } }

    fn control_label(&self, elem: u32) -> &'static CStr {
        if elem == CREATE { msg::jellyfin_playlist_new_c() } else { msg::jellyfin_playlist_edit_c() }
    }

    /// The toolbar: New or Edit, as a line that ends at the page's right margin.
    pub(super) fn toolbar(&self, press: f32, measure: &dyn Measure) -> ControlLine<1> {
        let primary = self.primary();
        let w = Button::pill_w_measured(self.control_label(primary), size::BODY, primary == CREATE, false, measure);
        ControlLine { way: Way::Row, x: LineEdge::End(SCR_W - MARGIN_X), y: LineEdge::Start(HEADER), gap: widgets::CTRL_GAP,
            widest: 0.0, sizes: [(w, 64.0)], n: 1, pops: self.ctl_pop.pops(press) }
    }

    /// The page has nothing to show because its read failed or was refused.
    pub(super) fn unread(&self) -> bool {
        self.browsing() && self.len() == 0 && self.notice != Notice::None
    }

    /// What stands where the grid would while the page has nothing, `ms` into the
    /// wait. `None` with items on the page, and for an empty playlist, whose sentence
    /// is too long for the read-out's one line.
    pub(super) fn read_out(&self, ms: u32) -> Option<StatusOverlay<'static>> {
        if self.len() > 0 { return None; }
        let lists = self.page == Page::Lists;
        let loading = if lists { msg::jellyfin_playlist_loading_c() } else { msg::jellyfin_playlist_loading_entries_c() };
        let (caption, kind) = if self.unread() {
            let verdict = if self.notice == Notice::Forbidden { msg::jellyfin_playlist_denied_c() }
                else { msg::jellyfin_playlist_failed_c() };
            (verdict, StatusKind::Failed)
        } else if self.pending.is_some() {
            (loading, StatusKind::Working)
        } else if lists {
            return Some(StatusOverlay::new(GRID_REGION, msg::jellyfin_playlist_none_c(), StatusKind::Empty));
        } else {
            return None;
        };
        let mut read_out = StatusOverlay::new(GRID_REGION, caption, kind).phase(ms);
        read_out = if lists { read_out.page(crate::appkit::unread::GLYPH) } else {
            // The playlist's header stays on the page: only the grid's part of it failed.
            let first = Rect::new(STYLE.margin_x, GRID_TOP, STYLE.w, STYLE.h);
            read_out.block(crate::appkit::unread::GLYPH, StatusTiles::row(first, STYLE.gap(), COLS))
        };
        if kind != StatusKind::Failed { return Some(read_out); }
        if lists && self.notice == Notice::Failed {
            if let Some(line) = crate::appkit::unread::check(self.sid) { read_out = read_out.reason(line); }
        }
        // Reading again: the control stays, with the wait under it.
        Some(read_out.action(msg::browse_action_retry_c())
            .note(self.pending.is_some().then_some(loading)).note_busy(true))
    }

    /// The *Try again* control, while the page offers it.
    fn retry_rect(&self, measure: &dyn Measure) -> Option<Rect> {
        if !self.unread() { return None; }
        self.read_out(0).and_then(|read_out| read_out.action_frame_measured(measure))
    }

    pub(super) fn grid_group(&self, elem: u32) -> Option<GroupId> {
        if elem == self.primary() { return Some(TOOLS); }
        if elem == RETRY { return self.unread().then_some(READ_OUT); }
        self.index(elem).map(|_| GRID)
    }

    pub(super) fn grid_groups(&self, measure: &dyn Measure, out: &mut Vec<GroupSpec>) {
        out.push(GroupSpec { id: TOOLS, kind: GroupKind::Row { wrap: false }, seat: Seat::First,
            reachable: AxisMask::BOTH, edge: [EdgeRule::Stop; 4], extent: self.toolbar(0.0, measure).reach(),
            len: 1, elem: ElemKind::Control });
        if let Some(extent) = self.retry_rect(measure) {
            out.push(GroupSpec { id: READ_OUT, kind: GroupKind::Free, seat: Seat::First,
                reachable: AxisMask::BOTH, edge: [EdgeRule::Stop; 4], extent, len: 1, elem: ElemKind::Bare });
        }
        if self.len() > 0 {
            out.push(GroupSpec { id: GRID, kind: GroupKind::Grid { cols: COLS, holes: &[] },
                seat: Seat::Remembered, reachable: AxisMask::BOTH, edge: [EdgeRule::Stop; 4],
                extent: Rect::new(MARGIN_X, GRID_TOP, SCR_W - 2.0 * MARGIN_X, CARD_H),
                len: self.len(), elem: ElemKind::Card });
        }
    }

    pub(super) fn grid_links(&self, out: &mut Vec<Link>) {
        use crate::ui::containers::tabs::STRIP;
        out.push(Link { from: STRIP, dir: Dir::Down, to: TOOLS });
        out.push(Link { from: TOOLS, dir: Dir::Up, to: STRIP });
        if self.len() > 0 {
            out.push(Link { from: TOOLS, dir: Dir::Down, to: GRID });
            out.push(Link { from: GRID, dir: Dir::Up, to: TOOLS });
        }
        if self.unread() {
            out.push(Link { from: TOOLS, dir: Dir::Down, to: READ_OUT });
            out.push(Link { from: READ_OUT, dir: Dir::Up, to: TOOLS });
        }
    }

    pub(super) fn grid_neighbour(&self, elem: u32, dir: Dir) -> Step<u32> {
        let next = self.index(elem)
            .and_then(|i| poster_grid::neighbour(i, self.len(), COLS, dir))
            .and_then(|n| self.elem(n));
        next.map_or(Step::Edge, |e| Step::Move(self.key(e)))
    }

    pub(super) fn grid_seat<H: AppLike>(&self, group: GroupId, cx: &Cx<'_, H>) -> FocusKey<u32> {
        if group == GRID && self.len() > 0 {
            let remembered = cx.focus.remembered(GRID).and_then(|e| if self.index(e).is_some() { Some(e) } else { self.fallback(e) });
            self.key(remembered.or_else(|| self.elem(0)).unwrap_or(self.primary()))
        } else if group == READ_OUT || (group == GRID && self.page == Page::Lists && self.unread()) {
            self.key(RETRY)
        } else { self.key(self.primary()) }
    }

    /// Where the wall stands for the focused element: a card's row, or the top for the controls and
    /// the tab strip. An element of the page this one replaced, or of an entry that was read again
    /// under another id, says nothing about it: the wall waits for the focus to land.
    fn scroll_for(&self, elem: Option<u32>) -> f32 {
        let Some(e) = elem else { return 0.0 };
        match self.index(e) {
            Some(index) => (index / COLS) as f32 * poster_grid::row_pitch(&STYLE),
            None if self.grid_group(e).is_some() || e >= crate::ui::dispatch::STRIP_BASE => 0.0,
            None => self.scroll.pos,
        }
    }

    /// The Magic Remote wheel advances rows, keeping the same column until a short last row.
    pub(super) fn wheel_destination(&self, elem: Option<u32>, delta: f32) -> Option<FocusKey<u32>> {
        if self.len() == 0 || !delta.is_finite() || delta.abs() < 0.5 { return None; }
        let Some(i) = elem.and_then(|e| self.index(e)) else {
            return (delta < 0.0).then(|| self.elem(0).map(|e| self.key(e))).flatten();
        };
        let row = (i / COLS) as f32 - delta.round();
        let target = if row < 0.0 { self.primary() } else {
            let row = row.min(((self.len() - 1) / COLS) as f32) as usize;
            self.elem((row * COLS + i % COLS).min(self.len() - 1))?
        };
        (Some(target) != elem).then(|| self.key(target))
    }

    pub(super) fn tick_grid<H: AppLike>(&mut self, focus: Option<u32>, dt: f32, fx: &mut Effects<'_, H>) {
        let target = self.scroll_for(focus);
        self.scroll.step(target, STYLE.k_scroll, dt);
        if (self.scroll.pos - target).abs() > 0.25 || self.scroll.vel.abs() > 0.5 {
            fx.note(PresentEvent::Motion);
        }
        self.ctl_pop.step((focus == Some(self.primary())).then_some(0), dt);
        self.follow_cards();
        self.pops.tick(focus.and_then(|elem| self.index(elem).map(|index| (elem, index))), COLS, &STYLE, dt);
    }

    /// The user moved focus to `elem`: if it is a card, it grows from rest.
    pub(super) fn lift_card(&mut self, elem: u32) {
        let Some(index) = self.index(elem) else { return };
        self.follow_cards();
        self.pops.lift(elem, index);
    }

    /// The wall at `scroll` while `focus` holds focus.
    fn wall(&self, focus: Option<u32>, scroll: f32, press: f32) -> Wall<'_> {
        let focus = focus.and_then(|elem| self.index(elem).map(|index| (elem, index)));
        Wall { sty: STYLE, cols: COLS, n: self.len(), y: GRID_TOP - scroll,
            pops: &self.pops, focus, press, centred: false }
    }

    #[cfg(test)]
    pub(super) fn card_scale(&self, index: usize, focus: u32) -> f32 {
        self.wall(Some(focus), self.scroll.pos, 1.0).at(index).scale
    }

    fn follow_cards(&mut self) {
        let mut pops = std::mem::replace(&mut self.pops, poster_grid::CardPops::new());
        pops.follow(|index| self.elem(index), |elem| self.index(elem));
        self.pops = pops;
    }

    pub(super) fn grid_place<H: AppLike>(&self, elem: u32, cx: &Cx<'_, H>, at: At) -> Option<Placed> {
        if let Some(index) = self.index(elem) {
            let focus = cx.focus.current.filter(|k| k.entry == self.entry).map(|k| k.elem);
            let scroll = if at == At::Drawn { self.scroll.pos } else { self.scroll_for(focus) };
            Some(self.wall(focus, scroll, cx.press.scale).placed(index, at, GRID_CLIP))
        } else if self.grid_group(elem) == Some(TOOLS) {
            Some(self.toolbar(cx.press.scale, cx.measure).placed(0, at, Rect::FULL))
        } else if elem == RETRY {
            let rect = self.retry_rect(cx.measure)?;
            Some(Placed { rect, rest_rect: rect, clip: Rect::FULL, index: Some(0) })
        } else { None }
    }

    fn draw_wall<H: AppLike>(&self, f: &mut DrawFrame<'_, '_, H>, p: Painter, focus: Option<u32>) {
        let wall = self.wall(focus, self.scroll.pos, f.press.scale);
        let facts = |i| self.card(i).map(|card| card.facts(self.sid));
        wall.draw(p, f.measure,
            |i| Some(Face { art: Art::Poster(Some(facts(i)?)), resume: None }),
            |_| TileLabel::default(),
            |p, i, at, _| {
                // The neutral collection widget draws its own multiline name when artwork is absent.
                let Some(facts) = facts(i).filter(|t| t.kind != TileKind::Collection || !t.thumb.is_empty()) else { return };
                widgets::poster_label(p, at.rect(), STYLE.tile_radius(at.rect(), at.scale), facts.title, f.measure);
            });
        if !f.records_stops() { return; }
        for i in wall.each() {
            let Some(elem) = self.elem(i) else { continue };
            let Placed { rect, rest_rect, clip, .. } = wall.placed(i, At::Drawn, GRID_CLIP);
            f.stop(p, Stop { key: self.key(elem), rect, rest_rect, clip, hover: Hover::Focus, activate: Activate::Press });
        }
    }

    pub(super) fn draw_grid<H: AppLike>(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        let focused = f.focus.current.filter(|k| k.entry == self.entry).map(|k| k.elem);
        let current = focused.and_then(|e| self.index(e));
        let index = current.unwrap_or(0);
        let key = (self.page, index);
        if self.preview.as_ref().map(|p| p.key) != Some(key) {
            self.preview = self.card(index).map(|card| Preview::new(key, card));
        }
        let p = f.painter.alpha(f.page_alpha);
        let crumb = if self.page == Page::Lists { msg::jellyfin_playlist_title() }
            else { self.list.as_ref().map_or(msg::jellyfin_playlist_title(), |p| p.name.as_str()) };
        let primary = self.primary();
        let line = self.toolbar(f.press.scale, f.measure);
        let text_w = line.reach().x - MARGIN_X - space::LG;
        let heading = f.measure.fit_line(crumb, text_w, size::LABEL, true);
        Label::new(heading.as_ptr(), size::LABEL, theme::TEXT_SECONDARY).bold().v(VAlign::CapTop)
            .draw(p, Rect::new(MARGIN_X, HEADER, text_w, 0.0));
        let mut button = line.button(0, self.control_label(primary))
            .palette(self.ground.palette()).focused(focused == Some(primary));
        if primary == CREATE { button = button.icon(Icon::Plus); }
        button.draw(&Env::inert(), p);
        if f.records_stops() { f.stop(p, line.stop(0, self.key(primary), Activate::Press, Rect::FULL)); }

        if let (Some(card), Some(info)) = (self.card(index), &self.preview) {
            // The title stands beside the controls, not under them.
            let title = f.measure.fit_line(card.facts(self.sid).title, text_w, size::DISPLAY, true);
            Label::new(title.as_ptr(), size::DISPLAY, theme::TEXT_PRIMARY).bold().v(VAlign::CapTop)
                .draw(p, Rect::new(MARGIN_X, TITLE, text_w, 0.0));
            // What went wrong takes the place of the facts.
            let (line, rating) = if self.notice == Notice::None { (info.line.as_str(), info.rating.as_ref()) }
                else { (self.status(), None) };
            let mut x = MARGIN_X;
            if let Some(score) = rating {
                x += widgets::rating_group(p, x, META, msg::jellyfin_playlist_rating(), &[RatingCell {
                    mark: &[], value: score, suffix: fmt::rating_suffix(RatingScale::OutOfTen),
                }], f.measure) + space::MD;
            }
            let meta_w = SCR_W - MARGIN_X - x;
            let line = f.measure.fit_line(line, meta_w, size::LABEL, false);
            Label::new(line.as_ptr(), size::LABEL, theme::TEXT_SECONDARY)
                .draw(p, Rect::new(x, META, meta_w, 0.0));
        } else if let Some(read_out) = self.read_out(self.wait.ms()) {
            read_out.focused(focused == Some(RETRY)).draw_measured(&Env::inert(), p, f.measure);
            if let Some(rect) = self.retry_rect(f.measure) {
                if f.records_stops() { f.stop(p, Stop { key: self.key(RETRY), rect, rest_rect: rect,
                    clip: Rect::FULL, hover: Hover::Focus, activate: Activate::Direct }); }
            }
        } else {
            let width = SCR_W - 2.0 * MARGIN_X;
            let empty = TextView::new(msg::jellyfin_playlist_empty(), size::BODY, theme::TEXT_READING)
                .with_measure(f.measure).h(HAlign::Center).max_lines(3);
            let h = empty.measure_h(width);
            empty.draw(p, Rect::new(MARGIN_X, GRID_REGION.cy() - h * 0.5, width, h));
        }

        let _scope = f.clip(p, GRID_CLIP);
        let clipped = p.clipped(GRID_CLIP);
        self.draw_wall(f, clipped, focused);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poster_sources_and_visible_names_survive_missing_images() {
        let sid = ServerId::UNSET;
        let p = Playlist { name: "Family night".into(), ..Default::default() };
        let facts = Card::List(&p, &p.thumb).facts(sid);
        assert_eq!(facts.kind, TileKind::Collection);
        assert_eq!(facts.title, "Family night");
        assert_eq!(facts.thumb, "");
        let e = Entry { name: "Pilot".into(), thumb: "/art/series".into(), ..Default::default() };
        let facts = Card::Video(&e).facts(sid);
        assert_eq!(facts.title, "Pilot");
        let (srv, key, w, h) = widgets::card_art_request(&Art::Poster(Some(facts))).unwrap();
        assert_eq!((srv, key), (sid.raw(), "/art/series"));
        assert_eq!((w, h), widgets::POSTER_RES);
    }

    #[test]
    fn the_selected_title_uses_only_available_metadata_and_audience_score() {
        let _lock = nj_base::testlock::serial();
        let key = (Page::Entries, 0);
        let empty = Preview::new(key, Card::Video(&Entry::default()));
        assert!(empty.line.is_empty());
        assert!(empty.rating.is_none());
        let e = Entry { year: Some(2010), runtime_ms: Some(5_400_000),
            certificate: "PG".into(), genres: vec!["Drama".into(), "Family".into()], rating: Some(8.4),
            ..Default::default() };
        let info = Preview::new(key, Card::Video(&e));
        for part in ["2010", &fmt::dur_short(5_400_000), "PG", "Drama", "Family"] {
            assert!(info.line.contains(part));
        }
        assert_eq!(info.rating.unwrap(), fmt::rating_score(RatingScale::OutOfTen, 8.4));
    }

    #[test]
    fn a_partial_last_row_is_reachable_and_scrolls_below_the_header() {
        let mut s = PlaylistsScreen::new(EntryId(3), InstanceId(4), ServerId::UNSET, None);
        s.lists = (0..=COLS).map(|i| Playlist { id: format!("p{i}"), ..Playlist::default() }).collect();
        s.keys.sync(&s.lists, &s.entries);
        let last = FIRST + COLS as u32;
        assert!(matches!(s.grid_neighbour(last - 1, Dir::Down), Step::Move(k) if k == s.key(last)));
        assert!(matches!(s.grid_neighbour(last, Dir::Right), Step::Edge));
        assert!(matches!(s.grid_neighbour(last, Dir::Up), Step::Move(k) if k == s.key(FIRST)));
        assert_eq!(s.wheel_destination(Some(last - 1), -1.0), Some(s.key(last)));
        assert_eq!(s.wheel_destination(Some(last), -1.0), None);
        assert_eq!(s.wheel_destination(Some(FIRST), 1.0), Some(s.key(CREATE)));
        let cell = s.wall(Some(last), s.scroll_for(Some(last)), 1.0).at(COLS).rest;
        assert_eq!(cell.y, GRID_TOP);
        assert!(cell.scaled(crate::ui::widgets::CARD_FOCUS_SCALE).y >= GRID_CLIP.y);
        assert!(cell.y + CARD_H < SCR_H - crate::ui::consts::MARGIN_Y);
    }
}
