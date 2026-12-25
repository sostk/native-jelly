//! Pure geometry for the owned Library's single vertical document.

use crate::ui::consts::{CARD_W, GAP, MARGIN_X, MARGIN_Y, SCR_H, SCR_W};
use crate::ui::card_row::RowStyle;
use crate::ui::poster_grid;
use crate::ui::theme;
use crate::ui::Rect;

pub(super) const COLS: usize = 6;
const EPISODE_COLS: usize = 4;
pub(super) const MAX_LIBRARY_PILLS: usize = 8;
pub(super) const MAX_SHELVES: usize = 12;
pub(super) const CONTENT_TOP: f32 = crate::ui::consts::GRID_TOP_Y;
pub(super) const CHIP_H: f32 = 52.0;
const PIN_Y: f32 = crate::ui::widgets::TOP_BAR_BOTTOM + theme::space::LG;
/// The library pills' top at the head of the page.
pub(super) const LIBRARY_ROW_Y: f32 = crate::ui::widgets::TOP_BAR_BOTTOM + theme::space::MD;
/// The pills' block, down to the origin of the shelf after it.
pub(super) const LIBRARY_ROW_H: f32 = LIBRARY_ROW_Y + crate::ui::widgets::StatusOverlay::CTRL_H
    + theme::space::MD + crate::ui::consts::POSTER_POP + crate::ui::consts::TITLE_DY - CONTENT_TOP;
/// How far the page scrolls past the grid's heading for the toolbar under it to reach [`PIN_Y`].
const TOOLBAR_DROP: f32 = CONTENT_TOP + crate::ui::consts::CARD_DY - PIN_Y;
pub(super) const RAIL_TRACK_W: f32 = 44.0;
pub(super) const RAIL_PITCH: f32 = 34.0;
pub(super) const RAIL_CAP_PAD: f32 = 10.0;
/// The rail, and what stands between it and the last column at rest: that column's focused card keeps
/// the distance of two cards.
pub(super) const RAIL_BAND: f32 = RAIL_TRACK_W + GAP + CARD_W * (crate::ui::widgets::CARD_FOCUS_SCALE - 1.0) * 0.5;
pub(super) const GRID_RIGHT: f32 = SCR_W - MARGIN_X - RAIL_BAND;

/// The band under the last row of a listing still being read: a spinner, or why it stopped.
const MORE_H: f32 = 2.0 * crate::ui::widgets::StatusOverlay::CTRL_H;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Block {
    LibraryRow,
    Shelf(usize),
    Toolbar,
    Grid(usize),
    Status,
}

/// A shelf above the wall: does it show stills, and how far its row is open.
pub(super) type ShelfRow = (bool, f32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Layout {
    pub libraries: bool,
    pub shelves: usize,
    pub rows: usize,
    pub grid_head: bool,
    pub status: bool,
    /// An empty answer under the heading row: the document keeps one grid pitch below the
    /// heading for its read-out, so the read-out scrolls with the page and never lands on a shelf.
    pub empty: bool,
    /// The listing goes on after the last row: the document keeps [`Layout::more_band`] below it.
    pub more: bool,
    episodes: bool,
    shelf_rows: [ShelfRow; MAX_SHELVES],
    /// The row that holds the focus once everything has settled: the rows around it leave it room.
    focus: Option<usize>,
}

impl Layout {
    pub(super) const SHAPE: &'static str = "LibraryLayout{libraries:bool,shelves:u32,rows:u32,grid_head:bool,status:bool,empty:bool,more:bool,episodes:bool,shelf_rows:[(landscape:bool,open:f32);12],focus:Option<u32>}";

    pub(super) fn write(&self, c: &mut nj_machine::machine::Canon) {
        let Self { libraries, shelves, rows, grid_head, status, empty, more, episodes, shelf_rows, focus } = self;
        c.bool(*libraries).u32(*shelves as u32).u32(*rows as u32).bool(*grid_head).bool(*status).bool(*empty).bool(*more).bool(*episodes);
        for (landscape, open) in shelf_rows { c.bool(*landscape).f32(*open); }
        c.option(*focus, |c, row| { c.u32(row as u32); });
    }

    pub(super) fn new(libraries: bool, shelves: &[ShelfRow], rows: usize, grid_head: bool) -> Self {
        let mut shelf_rows = [(false, 0.0); MAX_SHELVES];
        for (to, from) in shelf_rows.iter_mut().zip(shelves) { *to = *from; }
        Self {
            libraries,
            shelves: shelves.len().min(MAX_SHELVES),
            rows,
            grid_head,
            status: false,
            empty: false,
            more: false,
            episodes: false,
            shelf_rows,
            focus: None,
        }
    }

    pub(super) fn failed(libraries: bool, shelves: &[ShelfRow]) -> Self {
        Self { status: true, ..Self::new(libraries, shelves, 0, false) }
    }

    pub(super) fn with_episodes(self, episodes: bool) -> Self { Self { episodes, ..self } }

    pub(super) fn with_grid_focus(self, row: Option<usize>) -> Self {
        Self { focus: row.filter(|&row| row < self.rows), ..self }
    }

    fn row_top(&self, row: usize) -> f32 {
        self.grid_top() + poster_grid::row_top(row, &self.style(), self.focus.map(|at| (at, 1.0)).into_iter())
    }

    pub(super) fn is_episodes(&self) -> bool { self.episodes }

    pub(super) fn cols(&self) -> usize { if self.episodes { EPISODE_COLS } else { COLS } }

    /// Where the wall ends: before the alphabet rail, which a listing of episodes does not have.
    pub(super) fn right(&self) -> f32 { if self.episodes { SCR_W - MARGIN_X } else { GRID_RIGHT } }

    pub(super) fn style(&self) -> RowStyle {
        let kind = if self.episodes { RowStyle::EPISODE } else { RowStyle::HOME };
        poster_grid::spread(kind, self.cols(), self.right()).with_right_reserve(SCR_W - self.right())
    }

    /// From the toolbar to the first row at rest. The toolbar stays where it is, so what a card of that
    /// row grows upwards comes on top of the distance.
    fn wall_dy(&self) -> f32 { GAP + self.style().room(1.0).0 }

    /// The grid's head from its origin, the heading's baseline as a shelf's is: the toolbar and the
    /// air on both sides of it.
    pub(super) fn grid_head_h(&self) -> f32 {
        if self.grid_head { crate::ui::consts::CARD_DY + CHIP_H + self.wall_dy() } else { 0.0 }
    }

    #[cfg(test)]
    pub(super) fn card_w(&self) -> f32 { self.style().w }

    pub(super) fn card_h(&self) -> f32 { self.style().h }

    /// Are `total` items all on one screen of this grid?
    pub(super) fn fits_screen(&self, total: usize) -> bool {
        total.div_ceil(self.cols()) <= ((SCR_H - CONTENT_TOP) / self.grid_pitch()) as usize
    }

    pub(super) fn grid_pitch(&self) -> f32 {
        poster_grid::row_pitch(&self.style())
    }

    #[cfg(test)]
    pub(super) fn cell_x(&self, col: usize) -> f32 {
        let style = self.style();
        MARGIN_X + col as f32 * style.pitch()
    }

    pub(super) fn library_h(&self) -> f32 {
        if self.libraries { LIBRARY_ROW_H } else { 0.0 }
    }

    pub(super) fn shelf_pitch(&self, index: usize) -> f32 {
        let (landscape, open) = self.shelf_rows.get(index).copied().unwrap_or_default();
        let style = shelf_style(landscape);
        style.row_h() + style.room(open).1
    }

    pub(super) fn shelf_origin(&self, index: usize) -> f32 {
        self.library_h() + crate::ui::card_row::row_top(index.min(self.shelves),
            self.shelf_rows[..self.shelves].iter().map(|&(landscape, open)| (shelf_style(landscape), open)))
    }

    /// Where the grid's heading starts. With nothing above it the page opens where the toolbar
    /// rests ([`Self::toolbar_rest`] is the head, 0), its heading already under the main bar.
    pub(super) fn grid_block_top(&self) -> f32 {
        if self.grid_head && !self.libraries && self.shelves == 0 { return -TOOLBAR_DROP; }
        self.shelf_origin(self.shelves)
    }

    /// The scroll that puts the toolbar at the top of the page, under the main bar. It is the one
    /// place the page rests while focus is on the toolbar or the first row, and every row below
    /// keeps the toolbar there, so the row never moves once focus is on it or under it.
    pub(super) fn toolbar_rest(&self) -> f32 { self.grid_block_top() + TOOLBAR_DROP }

    pub(super) fn grid_top(&self) -> f32 {
        self.grid_block_top() + self.grid_head_h()
    }

    pub(super) fn grid_heading_y(&self, scroll: f32) -> Option<f32> {
        self.grid_head.then(|| CONTENT_TOP + self.grid_block_top() - crate::ui::consts::TITLE_DY - scroll)
    }

    pub(super) fn toolbar_y(&self, scroll: f32) -> f32 {
        (CONTENT_TOP + self.grid_top() - self.wall_dy() - CHIP_H - scroll).max(PIN_Y)
    }

    /// How much of the blocks above the toolbar still shows, the grid's own heading included: all of
    /// it while the page is on them, and nothing by the time the toolbar rests under the main bar.
    /// They melt away over the last stretch of the toolbar's way, so nothing is cut off at a line and
    /// nothing is left showing over the bar.
    pub(super) fn head_alpha(&self, scroll: f32) -> f32 {
        const MELT: f32 = 64.0;
        if self.grid_head { ((self.toolbar_y(scroll) - PIN_Y) / MELT).min(1.0) } else { 1.0 }
    }

    pub(super) fn grid_clip_top(&self) -> f32 {
        if self.grid_head { PIN_Y + CHIP_H + theme::space::XS } else { CONTENT_TOP }
    }

    fn row_rest_y(&self) -> f32 {
        if self.grid_head { PIN_Y + CHIP_H + self.wall_dy() } else { CONTENT_TOP }
    }

    /// The first row's top at `scroll` with nothing popped, which is what a wall is placed by.
    pub(super) fn wall_y(&self, scroll: f32) -> f32 { CONTENT_TOP + self.grid_top() - scroll }

    pub(super) fn row_y(&self, row: usize, scroll: f32) -> f32 {
        CONTENT_TOP + self.row_top(row) - scroll
    }

    pub(super) fn shelf_y(&self, shelf: usize, scroll: f32) -> f32 {
        CONTENT_TOP + self.shelf_origin(shelf) - scroll
    }

    pub(super) fn doc_h(&self) -> f32 {
        self.row_top(self.rows) + self.empty_band().or(self.more_band()).map_or(0.0, |(_, h)| h)
    }

    /// `(top, height)` in document space of the band that says the listing goes on, when it does.
    pub(super) fn more_band(&self) -> Option<(f32, f32)> {
        (self.more && self.rows > 0).then(|| (self.row_top(self.rows), MORE_H))
    }

    /// The document band an empty answer's read-out stands in — `(top, height)` in document
    /// space, directly under the heading row — when the layout reserves one.
    pub(super) fn empty_band(&self) -> Option<(f32, f32)> {
        (self.empty && self.grid_head && self.rows == 0).then(|| (self.grid_top(), self.grid_pitch()))
    }

    /// The page scrolls to its end, and always far enough for the toolbar to rest at the top:
    /// however few titles an answer has, and while one is being read, the room below stays empty
    /// rather than the page dropping back onto its shelves.
    pub(super) fn max_scroll(&self) -> f32 {
        let head = if self.grid_head { self.toolbar_rest() } else { 0.0 };
        (self.doc_h() - (SCR_H - CONTENT_TOP) + MARGIN_Y).max(head)
    }

    /// The scroll that rests row `row` under the toolbar; row 0's is [`Self::toolbar_rest`].
    pub(super) fn row_reveal(&self, row: usize) -> f32 {
        (self.row_top(row) - (self.row_rest_y() - CONTENT_TOP)).clamp(0.0, self.max_scroll())
    }

    pub(super) fn shelf_reveal(&self, shelf: usize) -> f32 {
        self.shelf_origin(shelf).clamp(0.0, self.max_scroll())
    }

    pub(super) fn first(&self) -> Option<Block> {
        if self.libraries { Some(Block::LibraryRow) }
        else if self.shelves > 0 { Some(Block::Shelf(0)) }
        else if self.status { Some(Block::Status) }
        else if self.grid_head { Some(Block::Toolbar) }
        else { None }
    }

    pub(super) fn seat_for_scroll(&self, scroll: f32, saved_row: usize) -> Option<Block> {
        let first = self.first()?;
        if scroll <= 0.5 { return Some(first); }
        let mut best = (f32::INFINITY, first);
        for shelf in 0..self.shelves {
            let d = (self.shelf_reveal(shelf) - scroll).abs();
            if d < best.0 { best = (d, Block::Shelf(shelf)); }
        }
        if self.grid_head {
            for row in [saved_row.min(self.rows.saturating_sub(1)), 0] {
                let d = (self.row_reveal(row) - scroll).abs();
                if d < best.0 {
                    best = (d, if self.rows > 0 { Block::Grid(row) } else { Block::Toolbar });
                }
            }
        }
        Some(best.1)
    }

    /// Grid rows one screenful spans below the content top: a row revealed at the top of the
    /// viewport leaves every row at least this far below it undrawn. The grid head band only
    /// pushes rows further down, so the document's head shows no more than this either.
    #[cfg(any(test, feature = "devtriggers"))]
    pub(super) fn rows_per_screen(&self) -> usize {
        ((SCR_H - self.row_rest_y()) / self.grid_pitch()).ceil() as usize
    }

    pub(super) fn visible_rows(&self, scroll: f32) -> (usize, usize) {
        let rows = poster_grid::rows_on_screen(self.wall_y(scroll), &self.style(), self.rows);
        (rows.start, rows.end)
    }

}

/// The original fixed rail band: it never follows the scrolling first grid row.
pub(super) fn rail_geom(n: usize) -> Rect {
    const TOP: f32 = 232.0 + 8.0;
    super::strip::band(SCR_W - MARGIN_X - RAIL_TRACK_W * 0.5, TOP, SCR_H - MARGIN_Y, n)
}

/// Preserve the selected favourite while reserving a visible overflow control.
pub(super) fn library_window(widths: &[f32], selected: usize, available: f32, gap: f32, more: f32, cap: usize) -> (usize, usize) {
    if widths.is_empty() || cap == 0 { return (0, 0); }
    let total = widths.iter().sum::<f32>() + gap * widths.len().saturating_sub(1) as f32;
    if widths.len() <= cap && total <= available { return (0, widths.len()); }
    let budget = available - more - gap;
    let room = cap.saturating_sub(1).max(1);
    let selected = selected.min(widths.len() - 1);
    for start in 0..=selected {
        let mut width = 0.0;
        let mut len = 0;
        for &pill in widths.iter().skip(start).take(room) {
            let step = pill + if len == 0 { 0.0 } else { gap };
            if len > 0 && width + step > budget { break; }
            width += step;
            len += 1;
        }
        if selected < start + len { return (start, len); }
    }
    (selected, 1)
}

pub(super) fn shelf_style(landscape: bool) -> RowStyle {
    if landscape { RowStyle::EPISODE } else { RowStyle::HOME }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rows_around_the_focus_leave_it_room_and_its_text_fits_on_the_last_row() {
        for episodes in [false, true] {
            let resting = Layout::new(true, &[(false, 0.0)], 40, true).with_episodes(episodes);
            let (before, after) = resting.style().room(1.0);
            assert!((resting.row_y(1, 0.0) - resting.row_y(0, 0.0) - resting.card_h() - resting.style().gap()).abs() < 0.002);
            for focused in [0, 3, 39] {
                let layout = resting.with_grid_focus(Some(focused));
                assert!((layout.doc_h() - resting.doc_h() - after).abs() < 0.002);
                for row in [0, 3, 39] {
                    let aside = match row.cmp(&focused) {
                        std::cmp::Ordering::Less => -before,
                        std::cmp::Ordering::Equal => 0.0,
                        std::cmp::Ordering::Greater => after,
                    };
                    assert!((layout.row_y(row, 0.0) - resting.row_y(row, 0.0) - aside).abs() < 0.002);
                }
                let scroll = layout.row_reveal(focused);
                let (lo, hi) = layout.visible_rows(scroll);
                assert!((lo..hi).contains(&focused));
                assert!(hi - lo <= 8, "paging remains bounded for both card shapes");
                assert!(layout.row_y(focused, scroll) + layout.card_h() + after <= SCR_H - MARGIN_Y + 0.01);
            }
        }
    }

    /// The focused card of the first row and of the last column keep the distance of two cards from the
    /// toolbar and the rail, which do not move.
    #[test]
    fn a_focused_card_keeps_its_distance_from_the_toolbar_and_the_rail() {
        for episodes in [false, true] {
            let lay = posters(false, 0, 40, true).with_episodes(episodes);
            for row in [0, 5] {
                let lay = lay.with_grid_focus(Some(row));
                let scroll = lay.row_reveal(row);
                let card = Rect::new(lay.cell_x(lay.cols() - 1), lay.row_y(row, scroll), lay.card_w(), lay.card_h())
                    .scaled(crate::ui::widgets::CARD_FOCUS_SCALE);
                assert!((card.y - (lay.toolbar_y(scroll) + CHIP_H) - GAP).abs() < 0.01, "row {row} at {}", card.y);
                if !episodes {
                    let rail = rail_geom(27);
                    assert!((rail.x - (card.x + card.w) - GAP).abs() < 0.01, "{} beside {}", card.x + card.w, rail.x);
                }
            }
            assert!(lay.style().gap() >= GAP - 0.001, "{}", lay.style().gap());
        }
    }

    fn posters(libraries: bool, shelves: usize, rows: usize, grid_head: bool) -> Layout {
        Layout::new(libraries, &vec![(false, 0.0); shelves], rows, grid_head)
    }

    #[test]
    fn the_document_stacks_chip_then_shelves_then_the_grid() {
        let bare = posters(false, 0, 40, true);
        assert_eq!(bare.toolbar_rest(), 0.0, "no chip, no shelves: the toolbar heads the page");
        assert_eq!(bare.toolbar_y(0.0), PIN_Y);
        assert_eq!(bare.head_alpha(0.0), 0.0, "with nothing above it the grid needs no heading");

        let chipped = posters(true, 0, 40, true);
        assert_eq!(chipped.grid_block_top(), LIBRARY_ROW_H, "the chip's block leads");

        let shelved = posters(true, 12, 40, true);
        assert_eq!(
            shelved.grid_block_top(),
            LIBRARY_ROW_H + 12.0 * crate::ui::consts::ROW_PITCH,
            "twelve shelves push the grid exactly twelve pitches down"
        );
        // …and a shelf's own origin is the one Home hangs a shelf from, so `card_row` draws here
        // unchanged: heading at origin − TITLE_DY, cards at origin + CARD_DY
        assert_eq!(shelved.shelf_origin(0), LIBRARY_ROW_H);
        assert_eq!(
            shelved.shelf_origin(3) - shelved.shelf_origin(2),
            crate::ui::consts::ROW_PITCH
        );

        // a grid with nothing in it draws no heading and no control row, so the block IS the grid
        let empty = posters(true, 2, 0, false);
        assert_eq!(empty.grid_top(), empty.grid_block_top());
    }

    /// **The page window counts from the grid's own top.** `browse::want` once derived
    /// its page window straight from `SCROLL`, i.e. assuming scroll 0 is grid row 0 — so under a
    /// document with a header and twelve shelves it asked for pages thirteen rows into the catalog
    /// while row 0's own slots sat unloaded.
    #[test]
    fn the_page_window_is_grid_local_whatever_is_above_the_grid() {
        let rows = 1667; // a 10k-item section
        let flat = posters(false, 0, rows, true);
        let deep = posters(true, 12, rows, true);

        // at each document's own head, both ask for row 0 — the bug was that only the flat one did
        assert_eq!(flat.visible_rows(0.0).0, 0);
        assert_eq!(deep.visible_rows(0.0).0, 0);
        assert_eq!(
            deep.visible_rows(deep.grid_top()).0,
            0,
            "scrolled exactly to the grid's top, the first wanted row is still 0"
        );
        // …and one pitch further down, both have moved by exactly one row
        assert_eq!(
            deep.visible_rows(deep.grid_top() + deep.grid_pitch()).0,
            flat.visible_rows(flat.grid_top() + flat.grid_pitch()).0
        );
        // the window never runs past the catalog
        assert!(deep.visible_rows(1.0e9).1 <= rows);
    }

    /// **`max_scroll` and `row_reveal` are ONE invariant**, and this is the test that holds them to
    /// it: if they disagree the last row's caption sits off the panel, which is the bug the old
    /// hand-written `max_y`/`lo` pair carried a paragraph about.
    #[test]
    fn the_last_row_can_always_reach_its_own_caption() {
        for shelves in [0usize, 1, 12] {
            for rows in [1usize, 2, 40, 1667] {
                let lay = posters(true, shelves, rows, true);
                let last = lay.row_reveal(rows - 1);
                assert!(
                    last <= lay.max_scroll() + 0.001,
                    "row_reveal must never ask past max_scroll ({shelves} shelves, {rows} rows)"
                );
                // the whole last row — card, label band and the air under it — is on the panel
                let bottom = CONTENT_TOP + lay.doc_h() - last;
                assert!(
                    bottom <= SCR_H + 0.001,
                    "the last row's caption is off the panel ({shelves} shelves, {rows} rows): {bottom}"
                );
            }
        }
    }

    /// The shelves and the *All* heading leave with the toolbar's last stretch, a little a pixel, and
    /// none of them shows once it rests. A page resting on any of them shows them whole.
    #[test]
    fn the_blocks_above_the_toolbar_melt_away_as_it_comes_to_rest() {
        for (libraries, shelves) in [(true, 0), (false, 1), (true, 3)] {
            let lay = posters(libraries, shelves, 40, true);
            let rest = lay.toolbar_rest();
            assert_eq!(lay.head_alpha(0.0), 1.0);
            if shelves > 0 { assert_eq!(lay.head_alpha(lay.shelf_reveal(shelves - 1)), 1.0); }
            let mut last = 1.0;
            for scroll in 0..=(rest + 300.0) as usize {
                let now = lay.head_alpha(scroll as f32);
                assert!(now <= last && last - now < 0.02, "{last} to {now} at {scroll}");
                last = now;
            }
            for past in [0.0, 1.0, 500.0] { assert_eq!(lay.head_alpha(rest + past), 0.0); }
        }
    }

    /// A focused row rests beneath the pinned controls until the document reaches its end.
    #[test]
    fn row_snapping_targets_the_rows_own_top_edge() {
        let lay = posters(false, 0, 40, true);
        assert_eq!(lay.row_y(3, lay.row_reveal(3)), lay.row_rest_y());
        // …and the clamp is the document's, so the last rows share one resting scroll
        assert_eq!(lay.row_reveal(39), lay.max_scroll());
    }

    /// Whatever stands above the grid and however short its answer is, down to none while one is
    /// being read, the toolbar can rest at the top of the page, and it is at that same height for
    /// the toolbar, the first row and every row below.
    #[test]
    fn the_toolbar_has_one_resting_place_whatever_the_answer() {
        for (libraries, shelves) in [(false, 0), (true, 0), (false, 3), (true, 12)] {
            for rows in [0usize, 1, 2, 40] {
                for empty in [false, true] {
                    let mut lay = posters(libraries, shelves, rows, true);
                    lay.empty = empty && rows == 0;
                    let rest = lay.toolbar_rest();
                    assert!(rest <= lay.max_scroll(), "{libraries} {shelves} {rows}");
                    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
                    assert!(near(lay.toolbar_y(rest), PIN_Y));
                    assert!(near(lay.row_reveal(0), rest));
                    for row in 0..rows.max(1) {
                        let at = lay.row_reveal(row);
                        assert!(at >= rest - 0.01, "row {row} of {rows}");
                        assert!(near(lay.toolbar_y(at), PIN_Y));
                    }
                }
            }
        }
    }

    // ---- the focus projection ----------------------------------------------------------------

    #[test]
    fn six_column_grid_fills_only_the_reserved_content_band() {
        let layout = posters(false, 0, 40, true);
        assert_eq!(layout.cell_x(0), MARGIN_X);
        let right = layout.cell_x(COLS - 1) + layout.card_w();
        assert!((right - GRID_RIGHT).abs() < 0.01);
        assert!(right + RAIL_BAND <= SCR_W - MARGIN_X + 0.01);
    }

    #[test]
    fn episode_grid_fits_four_stills_and_reveals_the_last_caption() {
        let lay = posters(true, 2, 40, true).with_episodes(true);
        assert_eq!(lay.cols(), 4);
        assert_eq!(lay.cell_x(0), MARGIN_X);
        assert_eq!(lay.card_w(), RowStyle::EPISODE.w);
        assert!(lay.cell_x(lay.cols() - 1) + lay.card_w() <= SCR_W - MARGIN_X);
        assert!((lay.card_w() / lay.card_h() - RowStyle::EPISODE.w / RowStyle::EPISODE.h).abs() < 0.001);
        assert!(lay.grid_pitch() < posters(true, 2, 40, true).grid_pitch());
        assert!((lay.row_y(8, lay.row_reveal(8)) - lay.row_rest_y()).abs() < 0.001);
        let last = lay.row_reveal(39);
        assert!(lay.row_y(39, last) + lay.grid_pitch() <= SCR_H - MARGIN_Y + 0.01);
        let (lo, hi) = lay.visible_rows(lay.row_reveal(8));
        assert!(lo <= 8 && hi > 8);
        assert!(hi - lo <= 8, "the episode page window stays bounded: {lo}..{hi}");
    }

    #[test]
    fn document_stacks_the_library_row_shelves_and_grid() {
        let lay = Layout::new(true, &[(false, 0.0), (true, 0.0)], 10, true);
        assert_eq!(lay.shelf_origin(0), LIBRARY_ROW_H);
        assert_eq!(lay.shelf_origin(1), LIBRARY_ROW_H + RowStyle::HOME.row_h());
        assert_eq!(lay.grid_block_top(), LIBRARY_ROW_H + RowStyle::HOME.row_h() + RowStyle::EPISODE.row_h());
        assert_eq!(lay.grid_top(), lay.grid_block_top() + lay.grid_head_h());
    }

    #[test]
    fn page_window_is_grid_local_with_a_large_header() {
        let pitches = [(false, 1.0); MAX_SHELVES];
        let lay = Layout::new(true, &pitches, 80, true);
        assert_eq!(lay.visible_rows(0.0), (0, 1), "the legacy window prefetches row zero above the grid");
        let at_grid = lay.row_reveal(8);
        let (lo, hi) = lay.visible_rows(at_grid);
        assert!(lo <= 8 && hi > 8, "{lo}..{hi}");
    }

    #[test]
    fn rows_per_screen_bounds_what_a_revealed_row_leaves_on_screen() {
        // The poster-gate scenes derive their targets from this: a row this far below the
        // revealed one (or below the document's head) must not be on screen at all.
        let lay = posters(true, 2, 40, true);
        let per = lay.rows_per_screen();
        assert!(per >= 2, "{per}");
        for row in [0, 8, 20] {
            let scroll = lay.row_reveal(row);
            assert!(lay.row_y(row + per, scroll) >= SCR_H, "row {row}: +{per} is on screen");
            // Tight, not merely safe: below the head band a full screenful really is this many.
            assert!(row == 0 || lay.row_y(row + per - 1, scroll) < SCR_H, "row {row}: +{} is off screen", per - 1);
        }
    }

    #[test]
    fn last_row_caption_settles_inside_overscan() {
        let lay = Layout::new(false, &[], 17, true);
        let scroll = lay.row_reveal(16);
        let bottom = lay.row_y(16, scroll) + lay.grid_pitch();
        assert!(bottom <= SCR_H - MARGIN_Y + 0.01, "{bottom}");
    }

    #[test]
    fn restored_scroll_seats_the_block_it_displays() {
        let lay = Layout::new(true, &[(false, 0.0), (true, 0.0)], 20, true);
        assert_eq!(lay.seat_for_scroll(0.0, 12), Some(Block::LibraryRow));
        assert_eq!(lay.seat_for_scroll(lay.shelf_reveal(1), 12), Some(Block::Shelf(1)));
        assert_eq!(lay.seat_for_scroll(lay.row_reveal(12), 12), Some(Block::Grid(12)));
    }
}
