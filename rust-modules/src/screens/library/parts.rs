//! The concrete master/detail pair: A–Z rail (master) and portrait or episode listing (detail).

pub(super) use super::rail::RailPart;

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::screens::registry::{tile_facts, LibraryIdentity, LibraryLike, LibrarySectionIdentity};
use crate::ui::card_row;
use crate::ui::consts::{MARGIN_X, SCR_H};
use crate::ui::frame::Budget;
use nj_machine::machine::{Cx, EntryId, FocusKey, GroupId};
use crate::ui::screen::{
    Activate, At, AxisMask, Dir, EdgeRule, ElemKind, Focusable, GroupKind, GroupSpec, Hover, Part,
    Placed, Seat, Step, Stop,
};
use crate::ui::widgets::Art;
use crate::ui::Rect;

use super::identity::KeyRegistry;
use super::layout::Layout;
use crate::ui::poster_grid::{CardPops, Wall};

pub(super) const GRID_GROUP: GroupId = GroupId(0x4c49_4201);
pub(super) const RAIL_GROUP: GroupId = GroupId(0x4c49_4202);
const NO_HOLES: &[(usize, usize)] = &[];

pub(super) fn grid_art(item: &crate::catalog_fetch::PmsMovie) -> Art<'_> {
    if item.kind == 3 { Art::Still(Some(tile_facts::of(item))) } else { Art::Poster(Some(tile_facts::of(item))) }
}

/// One label construction for the normal and modal-lifted focused grid card.
pub(super) fn grid_label(item: &crate::catalog_fetch::PmsMovie) -> card_row::TileLabel {
    if item.kind == 3 {
        let name = if item.title.is_empty() || item.title == item.show_title {
            crate::ui::fmt::episode_address(item.season_index as i64, item.ep_index as i64)
        } else { item.title.clone() };
        // The shared still overlay already names the show and episode address on the artwork.
        // Focus reveals the episode title and release date, as it does on an episode shelf.
        return if item.aired.is_empty() && item.year <= 0 { card_row::TileLabel::title(&name) }
        else { card_row::TileLabel::titled(&name,
            &crate::ui::fmt::pretty_date(&item.aired, item.year as i64)) };
    }
    card_row::poster_label(&tile_facts::of(item))
}

#[derive(Default)]
struct GridIndexes {
    elems: HashMap<u32, ElemPositions>,
    known: HashMap<u32, usize>,
}

enum ElemPositions {
    One(usize),
    Many(Vec<usize>),
}

impl GridIndexes {
    fn add_elem(&mut self, elem: u32, index: usize) {
        use std::collections::hash_map::Entry;
        match self.elems.entry(elem) {
            Entry::Vacant(entry) => { entry.insert(ElemPositions::One(index)); }
            Entry::Occupied(mut entry) => match entry.get_mut() {
                ElemPositions::One(old) if *old != index => {
                    let mut positions = vec![*old, index];
                    positions.sort_unstable();
                    *entry.get_mut() = ElemPositions::Many(positions);
                }
                ElemPositions::Many(positions) => {
                    if let Err(at) = positions.binary_search(&index) { positions.insert(at, index); }
                }
                ElemPositions::One(_) => {}
            },
        }
    }

    fn remove_elem(&mut self, elem: u32, index: usize) {
        let mut remove = false;
        if let Some(positions) = self.elems.get_mut(&elem) {
            match positions {
                ElemPositions::One(at) => remove = *at == index,
                ElemPositions::Many(at) => {
                    if let Ok(found) = at.binary_search(&index) { at.remove(found); }
                    if at.len() == 1 { *positions = ElemPositions::One(at[0]); }
                }
            }
        }
        if remove { self.elems.remove(&elem); }
    }

    fn index_of(&self, elem: u32) -> Option<usize> {
        match self.elems.get(&elem)? {
            ElemPositions::One(index) => Some(*index),
            ElemPositions::Many(indices) => indices.first().copied(),
        }
    }

    fn last_index_of(&self, elem: u32) -> Option<usize> {
        match self.elems.get(&elem)? {
            ElemPositions::One(index) => Some(*index),
            ElemPositions::Many(indices) => indices.last().copied(),
        }
    }
}

#[cfg(test)]
#[derive(Default)]
struct PublicationOps {
    slot_visits: usize,
    known_probes: usize,
}

pub(super) struct GridPart {
    entry: EntryId,
    group: GroupId,
    pub(super) elems: Vec<u32>,
    known: Vec<(u32, usize)>,
    identity: Option<(u32, crate::catalog::ServerId, i64, u32)>,
    layout: Layout,
    scroll: f32,
    target_layout: Layout,
    scroll_target: f32,
    /// The cards' focus pop, which every wall shares. [`lift`](Self::lift) tells it that the user came
    /// to the wall; a page coming back from a Detail push lands exactly as it was left.
    pops: CardPops,
    snapshot: Option<crate::stores::browse::ListingSnapshot>,
    indexes: GridIndexes,
    rest: super::lookahead::Rest,
    #[cfg(test)]
    test_ops: PublicationOps,
}

impl GridPart {
    pub(super) fn clear_projection(&mut self) {
        self.elems.clear();
        self.indexes.elems.clear();
        self.identity = None;
        self.snapshot = None;
        self.pops = CardPops::new();
    }

    pub(super) const SHAPE: &'static str = "LibraryGrid{group:u32,elems:[u32],known:[(elem:u32,index:u32)],identity:Option<(epoch:u32,sid:u32,section:u64,query:u32)>,layout:LibraryLayout,scroll:f32,target_layout:LibraryLayout,scroll_target:f32,pop:(card:Option<(elem:u32,index:u32)>,sp:Spring{pos:f32,vel:f32}),let_gos:[(elem:u32,index:u32,sp:Spring{pos:f32,vel:f32})],open_rows:[(row:u32,sp:Spring{pos:f32,vel:f32})]}";

    pub(super) fn write(&self, c: &mut nj_machine::machine::Canon) {
        // The retained snapshot is a read-publication cache, not another cursor. Its placement
        // projection and identity are traversed below; its Arc address never enters logical state.
        let Self { entry: _, group, elems, known, identity, layout, scroll, target_layout,
            scroll_target, pops, snapshot: _, indexes: _, rest: _, #[cfg(test)] test_ops: _ } = self;
        c.u32(group.0).seq(elems.len());
        for elem in elems { c.u32(*elem); }
        c.seq(known.len());
        for (elem, index) in known { c.u32(*elem).u32(*index as u32); }
        c.option(*identity, |c, (epoch, sid, section, query)| {
            c.u32(epoch).u32(u32::from(sid.raw())).u64(section as u64).u32(query);
        });
        layout.write(c); c.f32(*scroll);
        target_layout.write(c); c.f32(*scroll_target);
        pops.write(c);
    }

    pub(super) fn new(entry: EntryId, group: GroupId) -> Self {
        Self {
            entry, group,
            elems: Vec::new(),
            known: Vec::new(),
            identity: None,
            layout: Layout::new(false, &[], 0, false),
            scroll: 0.0,
            target_layout: Layout::new(false, &[], 0, false),
            scroll_target: 0.0,
            pops: CardPops::new(),
            snapshot: None,
            indexes: GridIndexes::default(),
            rest: Default::default(),
            #[cfg(test)] test_ops: PublicationOps::default(),
        }
    }

    /// The user moved the focus to the cell at `index`, perhaps from outside the wall: its card grows
    /// from rest.
    pub(super) fn lift(&mut self, index: usize) {
        self.follow_motion();
        if let Some(elem) = self.elem_at(index) { self.pops.lift(elem, index); }
    }

    /// The full retained key index resolves a moved card without a scan of the list.
    fn follow_motion(&mut self) {
        let (elems, indexes) = (&self.elems, &self.indexes);
        self.pops.follow(|index| elems.get(index).copied(), |elem| indexes.index_of(elem));
    }

    pub(super) fn tick(&mut self, focused: Option<usize>, dt: f32) {
        self.follow_motion();
        let style = self.layout.style();
        let card = focused.and_then(|index| self.elem_at(index).map(|elem| (elem, index)));
        self.pops.tick(card, self.layout.cols(), &style, dt);
    }

    pub(super) fn set_geometry(&mut self, layout: Layout, scroll: f32, target_layout: Layout, scroll_target: f32) {
        self.layout = layout;
        self.scroll = scroll;
        self.target_layout = target_layout;
        self.scroll_target = scroll_target;
    }

    pub(super) fn restore_keys(&mut self, keys: &KeyRegistry) {
        self.known = keys.keys().iter().filter(|key| matches!(key.identity,
            LibraryIdentity::Grid { .. } | LibraryIdentity::GridSlot { .. }))
            .map(|key| (key.elem, key.last_index as usize)).collect();
        self.indexes.known.clear();
        self.indexes.known.reserve(self.known.len());
        for (at, (elem, _)) in self.known.iter().enumerate() {
            self.indexes.known.entry(*elem).or_insert(at);
        }
        self.elems.clear();
        self.indexes.elems.clear();
        self.identity = None;
        self.snapshot = None;
    }

    pub(super) fn refresh<H: LibraryLike>(&mut self, cx: &Cx<'_, H>, keys: &mut KeyRegistry) {
        let view = H::listing(cx);
        if self.snapshot.as_ref().is_some_and(|old| view.same_items(old.view())) { return; }
        let changed = self.snapshot.as_ref().and_then(|old|
            view.changed_page_ranges(old.view()).map(|ranges| ranges.collect::<Vec<_>>()));
        self.snapshot = Some(view.retain());
        let Some(id) = view.id() else {
            self.elems.clear();
            self.indexes.elems.clear();
            self.identity = None;
            self.follow_motion();
            return;
        };
        let section = LibrarySectionIdentity { sid: id.sid, key: id.section };
        let total = view.total().max(0) as usize;
        let stamp = (id.epoch, id.sid, id.section, id.query);
        if self.identity != Some(stamp) || self.elems.len() != total || changed.is_none() {
            self.elems.clear();
            self.elems.reserve(total);
            self.indexes.elems.clear();
            self.indexes.elems.reserve(total);
            for index in 0..total {
                let elem = self.publish_slot(view, &section, id.query, index, keys);
                self.elems.push(elem);
                self.indexes.add_elem(elem, index);
                self.remember(elem, index);
            }
            self.identity = Some(stamp);
        } else {
            let mut affected = HashSet::new();
            for range in changed.unwrap_or_default() {
                affected.extend(self.elems[range.clone()].iter().copied());
                self.replace_range(view, &section, id.query, range.clone(), keys);
                affected.extend(self.elems[range].iter().copied());
            }
            // Full projection visits every occurrence in order: first is the active position,
            // last is recovery metadata. An unchanged page may contain that last occurrence.
            // Finalize only affected identities after ALL pages, including identities whose
            // highest occurrence was removed. Absent identities retain their prior tombstone.
            // These writes touch existing entries only; set iteration cannot alter vector order.
            for elem in affected {
                if let Some(index) = self.indexes.last_index_of(elem) {
                    if keys.last_place(elem) != Some((self.group, index)) {
                        keys.update_last_place(elem, self.group, index);
                        self.remember(elem, index);
                    }
                }
            }
        }
        self.follow_motion();
    }

    fn publish_slot(&mut self, view: crate::stores::browse::ListingView<'_>,
        section: &LibrarySectionIdentity, query: u32, index: usize, keys: &mut KeyRegistry) -> u32 {
        #[cfg(test)] { self.test_ops.slot_visits += 1; }
        keys.register(item_identity(view, section, query, index), self.group, index)
    }

    fn replace_range(&mut self, view: crate::stores::browse::ListingView<'_>,
        section: &LibrarySectionIdentity, query: u32, range: Range<usize>, keys: &mut KeyRegistry) {
        // Remove the whole old page first so a reorder within it cannot temporarily make a moved
        // identity resolve to the wrong occurrence.
        for index in range.clone() {
            self.indexes.remove_elem(self.elems[index], index);
        }
        for index in range {
            let elem = self.publish_slot(view, section, query, index, keys);
            self.elems[index] = elem;
            self.indexes.add_elem(elem, index);
            self.remember(elem, index);
        }
    }

    fn remember(&mut self, elem: u32, index: usize) {
        #[cfg(test)] { self.test_ops.known_probes += 1; }
        if let Some(&at) = self.indexes.known.get(&elem) {
            self.known[at].1 = index;
        } else {
            let at = self.known.len();
            self.known.push((elem, index));
            self.indexes.known.insert(elem, at);
        }
    }

    pub(super) fn index_of(&self, elem: u32) -> Option<usize> {
        self.indexes.index_of(elem)
    }

    pub(super) fn elem_at(&self, index: usize) -> Option<u32> {
        self.elems.get(index).copied()
    }

    pub(super) fn fallback_for(&self, elem: u32) -> Option<u32> {
        let index = self.known.get(*self.indexes.known.get(&elem)?)?.1;
        self.elems.get(index.min(self.elems.len().saturating_sub(1))).copied()
    }

    #[cfg(test)]
    pub(super) fn publication_ops(&self) -> (usize, usize) {
        (self.test_ops.slot_visits, self.test_ops.known_probes)
    }

    #[cfg(test)]
    pub(super) fn reset_publication_ops(&mut self) { self.test_ops = PublicationOps::default(); }

    /// The wall as this frame draws it while `focus` holds focus.
    pub(super) fn wall(&self, focus: Option<FocusKey<u32>>, press: f32) -> Wall<'_> {
        self.wall_in(&self.layout, self.scroll, focus, press)
    }

    /// The wall once the page has settled.
    fn target_wall(&self, focus: Option<FocusKey<u32>>) -> Wall<'_> {
        self.wall_in(&self.target_layout, self.scroll_target, focus, 1.0)
    }

    fn wall_in(&self, layout: &Layout, scroll: f32, focus: Option<FocusKey<u32>>, press: f32) -> Wall<'_> {
        let focus = focus.filter(|key| key.entry == self.entry)
            .and_then(|key| self.index_of(key.elem).map(|index| (key.elem, index)));
        let cols = layout.cols();
        Wall { sty: layout.style(), cols, n: self.elems.len().min(layout.rows * cols), y: layout.wall_y(scroll),
            pops: &self.pops, focus, press, centred: false }
    }

    /// The contiguous artwork run actually painted, excluding buffered metadata rows.
    pub(super) fn painted(&self) -> Range<usize> {
        let (lo, hi) = self.visible_window();
        let p = crate::ui::Painter::root();
        let wall = self.wall(None, 1.0);
        let visible = |index: &usize| {
            let at = wall.at(*index);
            card_row::paint_visible(p, at.rect(), at.scale, false)
        };
        let Some(first) = (lo..hi).find(visible) else { return 0..0 };
        let last = (first..hi).rfind(visible).unwrap_or(first);
        first..last + 1
    }

    /// At rest, ask for one nearby poster behind all visible source and upload work.
    pub(super) fn prepare_ahead<H: LibraryLike>(&mut self, ahead: usize, cx: &Cx<'_, H>) {
        use crate::ui::tex::{self, Warm};
        if ahead == 0 { return; }
        let resting = self.rest.observe(self.scroll, self.scroll_target);
        if !resting || self.elems.is_empty() || !tex::source_idle() { return; }
        let view = H::listing(cx);
        let (len, cols) = (self.elems.len(), self.layout.cols());
        let rows = len.div_ceil(cols).min(self.layout.rows);
        for index in super::lookahead::candidates(self.painted(), cols, rows, len, ahead, self.rest.forward()) {
            let Some(item) = view.item(index) else { continue };
            let Some((srv, path, w, h)) = crate::ui::widgets::card_art_request(&grid_art(item)) else { continue };
            if tex::warm_ahead_on(srv, path, w, h, false) != Warm::Known { return; }
        }
    }

    /// How far row `row` is open while `focus` holds focus.
    #[cfg(test)]
    pub(super) fn row_open(&self, row: usize, focus: Option<FocusKey<u32>>) -> f32 { self.wall(focus, 1.0).row_open(row) }

    #[cfg(test)]
    fn card(&self, index: usize, focused: bool, press: f32) -> card_row::CardAt {
        let focus = focused.then(|| FocusKey { entry: self.entry, elem: self.elems[index] });
        self.wall(focus, press).at(index)
    }

    #[cfg(test)]
    pub(super) fn rect_at(&self, index: usize, focused: bool, press: f32) -> Rect {
        self.card(index, focused, press).rect()
    }

    pub(super) fn visible_window(&self) -> (usize, usize) {
        let (lo, hi) = self.layout.visible_rows(self.scroll);
        let cols = self.layout.cols();
        (lo.saturating_mul(cols), hi.saturating_mul(cols).min(self.elems.len()))
    }

    pub(super) fn record_stops<H: LibraryLike>(&self, f: &mut crate::ui::screen::DrawFrame<'_, '_, H>) {
        if !f.records_stops() { return; }
        for index in self.wall(f.focus.current, f.press.scale).each() {
            let elem = self.elems[index];
            let Some(placed) = <Self as Focusable<H>>::place(self, &elem, f.cx, At::Drawn) else { continue };
            f.stop(f.painter, Stop { key: FocusKey { entry: self.entry, elem },
                rect: placed.rect, rest_rect: placed.rest_rect, clip: placed.clip,
                hover: Hover::Focus, activate: Activate::Press });
        }
    }

    /// The cards on screen, or the focused card `alone`. Metadata still pages ahead via
    /// `LibraryWork::Want`; the wall asks for no artwork of a card that does not show, and the bounded
    /// at-rest prepare pass alone may warm nearby hidden rows.
    pub(super) fn draw_cards<H: LibraryLike>(&self, f: &crate::ui::screen::DrawFrame<'_, '_, H>, focus: Option<FocusKey<u32>>, alone: bool) {
        let view = H::listing(f.cx);
        let wall = self.wall(focus, f.press.scale);
        let face = |index| {
            let item = view.item(index)?;
            Some(card_row::Face { art: grid_art(item), resume: if item.kind == 3 { None } else { item.resume_frac() } })
        };
        let label = |index| view.item(index).map_or_else(card_row::TileLabel::default, grid_label);
        let over = |p, index, at: &card_row::CardAt, _| {
            let Some(item) = view.item(index).filter(|item| item.kind == 3) else { return };
            crate::ui::widgets::still_overlay(p, &tile_facts::of(item), at.rect(),
                wall.sty.tile_radius(at.rect(), at.scale), false, f.measure);
        };
        let p = f.painter.alpha(f.page_alpha);
        if alone { wall.draw_focused(p, f.measure, face, label, over); } else { wall.draw(p, f.measure, face, label, over); }
    }
}

fn item_identity(
    view: crate::stores::browse::ListingView<'_>,
    section: &LibrarySectionIdentity,
    query: u32,
    index: usize,
) -> LibraryIdentity {
    match view.item(index) {
        Some(item) if !item.rk.is_empty() => LibraryIdentity::Grid {
            section: section.clone(),
            sid: item.sid,
            rk: item.rk.clone(),
        },
        _ => LibraryIdentity::GridSlot {
            section: section.clone(),
            query,
            slot: index as u32,
        },
    }
}

impl<H: LibraryLike> Focusable<H> for GridPart {
    fn groups(&self, _cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        if self.elems.is_empty() { return; }
        out.push(GroupSpec {
            id: self.group,
            kind: GroupKind::Grid { cols: self.target_layout.cols(), holes: NO_HOLES },
            seat: Seat::Remembered,
            reachable: AxisMask::BOTH,
            edge: [EdgeRule::Geometric; 4],
            extent: Rect::new(MARGIN_X, self.target_layout.row_y(0, self.scroll_target), self.target_layout.right() - MARGIN_X, self.target_layout.card_h()),
            len: self.elems.len(),
            elem: ElemKind::Card,
        });
    }

    fn group_of(&self, key: &u32, _cx: &Cx<'_, H>) -> Option<GroupId> {
        self.index_of(*key).map(|_| self.group)
    }

    fn neighbour(&self, key: FocusKey<u32>, dir: Dir, _cx: &Cx<'_, H>) -> Step<u32> {
        let Some(index) = self.index_of(key.elem) else { return Step::Edge };
        let next = crate::ui::poster_grid::neighbour(index, self.elems.len(), self.target_layout.cols(), dir);
        next.map_or(Step::Edge, |i| Step::Move(FocusKey { entry: key.entry, elem: self.elems[i] }))
    }

    fn place(&self, key: &u32, cx: &Cx<'_, H>, at: At) -> Option<Placed> {
        let index = self.index_of(*key)?;
        let (rect, rest_rect) = match at {
            At::Drawn => {
                let wall = self.wall(cx.focus.current, cx.press.scale);
                (wall.at(index).rect(), Wall { press: 1.0, ..wall }.at(index).rect())
            }
            At::SpringTarget => {
                let rect = self.target_wall(cx.focus.current).settled(index).rect();
                (rect, rect)
            }
        };
        Some(Placed {
            rect,
            rest_rect,
            clip: Rect::new(MARGIN_X - 32.0, self.layout.grid_clip_top(), self.layout.right() - MARGIN_X + 32.0, SCR_H - self.layout.grid_clip_top()),
            index: Some(index as u32),
        })
    }

    fn reconcile(&self, want: FocusKey<u32>, _cx: &Cx<'_, H>) -> FocusKey<u32> {
        if self.index_of(want.elem).is_some() { return want; }
        self.fallback_for(want.elem)
            .or_else(|| self.elems.first().copied())
            .map(|elem| FocusKey { entry: want.entry, elem })
            .unwrap_or(want)
    }

    /// The cell a crossing lands on, projected from where the source stands (§7.3 step 4): the
    /// first row from the heading above. A source's own `index` names a slot
    /// in ITS container, never one of these cells.
    fn seat(&self, _group: GroupId, from: Placed, cx: &Cx<'_, H>) -> FocusKey<u32> {
        let index = self.target_wall(cx.focus.current).nearest(&from);
        FocusKey { entry: self.entry, elem: self.elems.get(index).copied().unwrap_or(0) }
    }
}

impl<H: LibraryLike> Part<H> for GridPart {
    fn prepare(&mut self, _budget: &mut Budget, cx: &Cx<'_, H>) {
        self.prepare_ahead(super::lookahead::rows(), cx);
    }

    fn draw(&mut self, f: &mut crate::ui::screen::DrawFrame<'_, '_, H>, _rect: Rect) {
        let top = self.layout.grid_clip_top();
        let _clip = f.clip(f.painter, Rect::new(0.0, top, crate::ui::consts::SCR_W, SCR_H - top));
        self.draw_cards(f, f.focus.current, false);
        self.record_stops(f);
    }
}

#[cfg(test)]
mod pop_tests {
    use super::*;
    use crate::ui::consts::CARD_W;
    use nj_machine::machine::{EntryId, GroupId};

    pub(super) fn publish(grid: &mut GridPart, elems: &[u32]) {
        grid.elems = elems.to_vec();
        grid.indexes.elems.clear();
        for (index, &elem) in elems.iter().enumerate() { grid.indexes.add_elem(elem, index); }
        grid.follow_motion();
    }

    #[test]
    fn episode_grid_geometry_and_page_window_share_four_column_rows() {
        let mut grid = GridPart::new(EntryId(7), GroupId(3));
        grid.elems = (1..=80).collect();
        let layout = Layout::new(false, &[], 20, true).with_episodes(true);
        grid.set_geometry(layout, 0.0, layout, 0.0);
        let first = grid.rect_at(0, false, 1.0);
        let next_row = grid.rect_at(4, false, 1.0);
        assert_eq!(next_row.x, first.x);
        assert!((next_row.y - first.y - layout.grid_pitch()).abs() < 0.001);
        assert_eq!((first.w, first.h), (layout.card_w(), layout.card_h()));
        let scroll = layout.row_reveal(12);
        grid.set_geometry(layout, scroll, layout, scroll);
        let (lo, hi) = grid.visible_window();
        assert!((lo..hi).contains(&48), "row 12's first episode must be in its page window");
        assert!(hi - lo <= 32, "the window should request only nearby episode rows");
    }

    /// Owner report, 2026-09-09: "in the All section the poster just pops right away, not
    /// animated — nothing like that on Home". Home's shelves grow a focused tile over frames
    /// (`RowMotion`'s per-tile springs); the owned grid applied `focus_scale` as a step. Watched
    /// red against that: one frame after a focus move the tile was already at full scale.
    ///
    /// The D-pad path is `lift` (the `FocusMoved` arm, `By::Dir`/`By::Pointer`) followed
    /// by the frame's ticks, which is the order the loop runs them in.
    #[test]
    fn a_newly_focused_grid_tile_grows_over_frames_and_the_old_one_lets_go() {
        let mut g = GridPart::new(EntryId(7), GroupId(3));
        publish(&mut g, &(1..=12).collect::<Vec<_>>());
        let full = CARD_W * crate::ui::widgets::CARD_FOCUS_SCALE;
        let dt = 1.0 / 60.0;
        g.lift(3);
        g.tick(Some(3), dt);
        let first = g.rect_at(3, true, 1.0).w;
        assert!(
            first > CARD_W + 0.1 && first < full - 0.1,
            "one frame in, the tile is between rest and full scale: {first} (rest {CARD_W}, full {full})"
        );
        for _ in 0..120 { g.tick(Some(3), dt); }
        assert!((g.rect_at(3, true, 1.0).w - full).abs() < 0.5, "…and settles at full scale");
        g.lift(4);
        g.tick(Some(4), dt);
        let old = g.rect_at(3, false, 1.0).w;
        let new = g.rect_at(4, true, 1.0).w;
        assert!(old > CARD_W + 0.1 && old < full - 0.1, "the old tile lets go rather than snapping: {old}");
        assert!(new > CARD_W + 0.1 && new < full - 0.1, "the new tile starts growing from rest: {new}");
        for _ in 0..120 { g.tick(Some(4), dt); }
        assert_eq!(g.rect_at(3, false, 1.0).w, CARD_W, "a settled neighbour costs nothing");
    }

    /// The other half of the same design, and — unlike the test above — written AFTER it rather
    /// than watched red against the shipped bug: a cell that becomes focused without a
    /// `lift` is a restore, a reconcile or a command seating the cursor, and it must draw
    /// at FULL scale on its first frame, before and after the tick that adopts it. The red that
    /// motivated it was real but was the bridge's, not this module's —
    /// `library_detail_return_restores_engine_card_and_viewport_after_stack_eviction` failed at
    /// 250 px against the 272.5 px it was left at, because a remounted grid re-popped from rest.
    #[test]
    fn a_cell_focused_without_a_move_is_adopted_at_full_scale() {
        let mut g = GridPart::new(EntryId(7), GroupId(3));
        publish(&mut g, &(1..=12).collect::<Vec<_>>());
        let full = CARD_W * crate::ui::widgets::CARD_FOCUS_SCALE;
        let dt = 1.0 / 60.0;
        assert_eq!(g.rect_at(5, true, 1.0).w, full, "the frame BEFORE the tick already draws it whole");
        g.tick(Some(5), dt);
        assert_eq!(g.rect_at(5, true, 1.0).w, full, "and the tick adopts it without a step of animation");
        for _ in 0..3 { g.tick(Some(5), dt); }
        assert_eq!(g.rect_at(5, true, 1.0).w, full, "…and it stays there");
    }
}

#[cfg(test)]
mod held_focus_regressions {
    use super::*;
    use super::pop_tests::publish;

    #[test]
    fn returning_to_a_moving_card_resumes_its_scale_then_all_releases_land() {
        let _guard = nj_base::testlock::serial();
        let mut grid = GridPart::new(EntryId(7), GroupId(3));
        publish(&mut grid, &[1, 2, 3, 4]);
        let dt = 1.0 / 60.0;
        grid.tick(Some(0), dt);
        grid.lift(1);
        for _ in 0..6 { grid.tick(Some(1), dt); }
        let before = grid.card(0, false, 1.0).scale;
        grid.lift(0);
        assert_eq!(grid.card(0, true, 1.0).scale, before, "returning must not restart at rest");
        grid.lift(2);
        assert_eq!(grid.pops.releasing(), 2);
        for _ in 0..180 { grid.tick(Some(2), dt); }
        assert_eq!(grid.pops.releasing(), 0);
        assert_eq!(grid.card(0, false, 1.0).scale, 1.0);
        assert_eq!(grid.card(1, false, 1.0).scale, 1.0);
        use nj_machine::idle::{frame_begin, note_present, reset_for_test, should_present};
        reset_for_test(); note_present(10_000); frame_begin(dt);
        grid.tick(Some(2), dt);
        assert!(!should_present(10_016), "settled grid motion must stop requesting presents");
    }

    #[test]
    fn published_moves_follow_identity_and_removed_cards_cannot_lend_their_scale() {
        let mut grid = GridPart::new(EntryId(7), GroupId(3));
        publish(&mut grid, &[10, 20, 30]);
        let dt = 1.0 / 60.0;
        grid.tick(Some(0), dt);
        grid.lift(1); grid.tick(Some(1), dt);
        let released = grid.card(0, false, 1.0).scale;
        let focused = grid.card(1, true, 1.0).scale;
        publish(&mut grid, &[30, 20, 40, 10]);
        assert_eq!(grid.card(3, false, 1.0).scale, released);
        assert_eq!(grid.card(0, false, 1.0).scale, 1.0);
        grid.lift(1);
        assert_eq!(grid.card(1, true, 1.0).scale, focused, "a repeated focus event must not repop the same card");
        publish(&mut grid, &[30, 40]);
        assert_eq!(grid.pops.releasing(), 0);
        grid.lift(1);
        assert_eq!(grid.card(1, true, 1.0).scale, 1.0, "replacement art must not inherit a removed card's scale");
        assert_eq!(grid.pops.releasing(), 0, "the removed focused card was forgotten, not released");
    }
    #[test]
    fn a_second_press_preserves_the_first_cards_running_release() {
        let mut grid = GridPart::new(EntryId(7), GroupId(3));
        grid.elems = (1..=36).collect();
        let dt = 1.0 / 60.0;
        grid.tick(Some(3), dt);
        grid.lift(4);
        for _ in 0..6 { grid.tick(Some(4), dt); }
        let before = grid.card(3, false, 1.0).scale;
        assert!(before > 1.003, "the first release is still visibly moving");
        grid.lift(5);
        assert_eq!(grid.card(3, false, 1.0).scale, before,
            "another press must not throw away a card still shrinking");
    }
}
