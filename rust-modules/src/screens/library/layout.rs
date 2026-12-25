//! Pure geometry for the owned Library's single vertical document.

use crate::ui::consts::{CARD_H, CARD_W, MARGIN_X, MARGIN_Y, SCR_H, SCR_W};
use crate::ui::card_row::RowStyle;
use crate::ui::poster_grid::Header;
use crate::ui::theme;
use crate::ui::Rect;

pub(super) const COLS: usize = 6;
const EPISODE_COLS: usize = 4;
pub(super) const MAX_LIBRARY_PILLS: usize = 8;
pub(super) const MAX_SHELVES: usize = 12;
pub(super) use crate::ui::poster_grid::{GridBand, MAX_GRID_BANDS};
pub(super) const CONTENT_TOP: f32 = crate::ui::consts::GRID_TOP_Y;
pub(super) const CHIP_H: f32 = 52.0;
/// Where the toolbar stops on its way up: at the edge of the safe area, where the main bar was.
const PIN_Y: f32 = MARGIN_Y;
/// Where it is while the main bar stands right over it.
const UNDER_BAR: f32 = crate::ui::widgets::TOP_BAR_BOTTOM + theme::space::MD;
/// How far up the main bar is out of sight, its shadow included.
const BAR_AWAY: f32 = 146.0;
pub(super) const LIBRARY_ROW_H: f32 = crate::ui::widgets::StatusOverlay::CTRL_H + crate::ui::consts::CARD_DY + crate::ui::consts::TITLE_DY;
pub(super) const GRID_HEAD_H: f32 = crate::ui::consts::TITLE_DY
    + crate::ui::consts::CARD_DY
    + CHIP_H
    + crate::ui::consts::CARD_DY;
/// How far the page scrolls past the grid's heading for the toolbar under it to reach `y`.
const fn toolbar_drop(y: f32) -> f32 { CONTENT_TOP + GRID_HEAD_H - crate::ui::consts::CARD_DY - CHIP_H - y }
/// The header's lower edge under the toolbar's top: above a lifted poster of the row at rest there.
const HEADER_END: f32 = CHIP_H + theme::space::XS + 4.0;
#[cfg(test)]
pub(super) const GRID_PITCH: f32 = CARD_H
    + crate::ui::card_row::LABEL_BAND_COLLAPSED
    + crate::ui::consts::UNDER_LABEL_AIR;
pub(super) const RAIL_TRACK_W: f32 = 44.0;
pub(super) const RAIL_PITCH: f32 = 34.0;
pub(super) const RAIL_CAP_PAD: f32 = 10.0;
pub(super) const RAIL_BAND: f32 = RAIL_TRACK_W + theme::space::XS;
pub(super) const GRID_RIGHT: f32 = SCR_W - MARGIN_X - RAIL_BAND;
pub(super) const GRID_GAP: f32 =
    (GRID_RIGHT - MARGIN_X - COLS as f32 * CARD_W) / (COLS as f32 - 1.0);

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
    pitches: [f32; MAX_SHELVES],
    grid_bands: [GridBand; MAX_GRID_BANDS],
}

impl Layout {
    pub(super) const SHAPE: &'static str = "LibraryLayout{libraries:bool,shelves:u32,rows:u32,grid_head:bool,status:bool,empty:bool,more:bool,episodes:bool,pitches:[f32;12],grid_bands:[(row:u32,expansion:f32)]}";

    pub(super) fn write(&self, c: &mut nj_machine::machine::Canon) {
        let Self { libraries, shelves, rows, grid_head, status, empty, more, episodes, pitches, grid_bands } = self;
        c.bool(*libraries).u32(*shelves as u32).u32(*rows as u32).bool(*grid_head).bool(*status).bool(*empty).bool(*more).bool(*episodes);
        for pitch in pitches { c.f32(*pitch); }
        c.seq(grid_bands.iter().filter(|band| band.row != usize::MAX).count());
        for band in grid_bands.iter().filter(|band| band.row != usize::MAX) {
            c.u32(band.row as u32).f32(band.expansion);
        }
    }

    pub(super) fn new(libraries: bool, shelf_pitches: &[f32], rows: usize, grid_head: bool) -> Self {
        let mut pitches = [crate::ui::consts::ROW_PITCH; MAX_SHELVES];
        for (to, from) in pitches.iter_mut().zip(shelf_pitches.iter().take(MAX_SHELVES)) {
            *to = *from;
        }
        Self {
            libraries,
            shelves: shelf_pitches.len().min(MAX_SHELVES),
            rows,
            grid_head,
            status: false,
            empty: false,
            more: false,
            episodes: false,
            pitches,
            grid_bands: [GridBand::CLOSED; MAX_GRID_BANDS],
        }
    }

    pub(super) fn failed(libraries: bool, shelf_pitches: &[f32]) -> Self {
        Self { status: true, ..Self::new(libraries, shelf_pitches, 0, false) }
    }

    pub(super) fn with_episodes(self, episodes: bool) -> Self { Self { episodes, ..self } }

    pub(super) fn with_grid_bands(mut self, bands: [GridBand; MAX_GRID_BANDS]) -> Self {
        self.grid_bands = bands;
        self
    }

    pub(super) fn with_grid_focus(mut self, row: Option<usize>) -> Self {
        self.grid_bands = [GridBand::CLOSED; MAX_GRID_BANDS];
        self.grid_bands[..1].copy_from_slice(&crate::ui::poster_grid::settled(row.filter(|&row| row < self.rows)));
        self
    }

    pub(super) fn row_expansion(&self, row: usize) -> f32 {
        self.grid_bands.iter().find(|band| band.row == row).map_or(0.0, |band| band.expansion)
    }

    fn band_growth_before(&self, row: usize) -> f32 {
        crate::ui::poster_grid::growth_before(row.min(self.rows), &self.grid_bands)
    }

    fn row_top(&self, row: usize) -> f32 {
        self.grid_top() + row as f32 * self.grid_pitch() + self.band_growth_before(row)
    }

    pub(super) fn is_episodes(&self) -> bool { self.episodes }

    pub(super) fn cols(&self) -> usize { if self.episodes { EPISODE_COLS } else { COLS } }

    /// The grid keeps the shared episode treatment and gap, fitting four stills in the band
    /// before the alphabet rail. Its height follows the shared aspect, so the grid's hit boxes,
    /// scroll window and draws all describe the same cards.
    pub(super) fn style(&self) -> RowStyle {
        let style = if self.episodes {
            let base = RowStyle::EPISODE;
            let w = (GRID_RIGHT - MARGIN_X - (EPISODE_COLS - 1) as f32 * base.gap)
                / EPISODE_COLS as f32;
            RowStyle { w, h: w * base.h / base.w, ..base }
        } else { RowStyle { gap: GRID_GAP, ..RowStyle::HOME } };
        style.with_right_reserve(SCR_W - GRID_RIGHT)
    }

    pub(super) fn card_w(&self) -> f32 { self.style().w }

    pub(super) fn card_h(&self) -> f32 { self.style().h }

    /// Are `total` items all on one screen of this grid?
    pub(super) fn fits_screen(&self, total: usize) -> bool {
        total.div_ceil(self.cols()) <= ((SCR_H - CONTENT_TOP) / self.grid_pitch()) as usize
    }

    pub(super) fn grid_pitch(&self) -> f32 {
        self.card_h() + crate::ui::card_row::LABEL_BAND_COLLAPSED + crate::ui::consts::UNDER_LABEL_AIR
    }

    pub(super) fn cell_x(&self, col: usize) -> f32 {
        let style = self.style();
        MARGIN_X + col as f32 * (style.w + style.gap)
    }

    pub(super) fn library_h(&self) -> f32 {
        if self.libraries { LIBRARY_ROW_H } else { 0.0 }
    }

    pub(super) fn shelf_pitch(&self, index: usize) -> f32 {
        self.pitches.get(index).copied().unwrap_or(crate::ui::consts::ROW_PITCH)
    }

    pub(super) fn shelf_origin(&self, index: usize) -> f32 {
        self.library_h() + self.pitches[..index.min(self.shelves)].iter().sum::<f32>()
    }

    /// Whether the grid stands at the head of the page, with nothing above it.
    fn bare(&self) -> bool { self.grid_head && !self.libraries && self.shelves == 0 }

    /// Where the grid's heading starts. With nothing above it the page opens with the toolbar right
    /// under the main bar, its heading already behind that.
    pub(super) fn grid_block_top(&self) -> f32 {
        if self.bare() { return -toolbar_drop(UNDER_BAR); }
        self.library_h() + self.pitches[..self.shelves].iter().sum::<f32>()
    }

    /// The scroll that brings the toolbar to its pin. Every row below keeps it there.
    pub(super) fn toolbar_rest(&self) -> f32 { self.grid_block_top() + toolbar_drop(PIN_Y) }

    /// The one place the page rests while focus is on the toolbar or the first row: the toolbar at
    /// its pin, so that it does not move once focus is on it or under it; or, with nothing above the
    /// grid, the head of the page, which keeps the main bar.
    pub(super) fn grid_rest(&self) -> f32 { if self.bare() { 0.0 } else { self.toolbar_rest() } }

    /// The rail stands beside the wall, under the toolbar; it never follows the scrolling first row.
    pub(super) fn rail_top(&self, scroll: f32) -> f32 { (self.toolbar_y(scroll) + RAIL_DROP).min(RAIL_TOP) }

    /// How far the main bar has gone up: the toolbar takes its place and pushes it out.
    pub(super) fn bar_lift(&self, scroll: f32) -> f32 {
        if !self.grid_head { return 0.0; }
        let way = (UNDER_BAR - self.toolbar_y(scroll)) / (UNDER_BAR - PIN_Y);
        way.clamp(0.0, 1.0) * BAR_AWAY
    }

    pub(super) fn grid_top(&self) -> f32 {
        self.grid_block_top() + if self.grid_head { GRID_HEAD_H } else { 0.0 }
    }

    pub(super) fn grid_heading_y(&self, scroll: f32) -> Option<f32> {
        self.grid_head.then(|| CONTENT_TOP + self.grid_block_top() - scroll)
    }

    /// The grid's heading while there is no toolbar under it, because the listing could not be read: it goes
    /// no higher than above the first row at rest, where the toolbar would be.
    pub(super) fn lone_heading_y(&self, scroll: f32) -> Option<f32> {
        self.grid_heading_y(scroll).map(|y| y.max(self.row_rest_y() - crate::ui::consts::CARD_DY - crate::ui::consts::TITLE_DY))
    }

    pub(super) fn toolbar_y(&self, scroll: f32) -> f32 {
        (CONTENT_TOP + self.grid_top() - crate::ui::consts::CARD_DY - CHIP_H - scroll).max(PIN_Y)
    }

    pub(super) fn grid_clip_top(&self) -> f32 {
        if self.grid_head { PIN_Y + CHIP_H + theme::space::XS } else { CONTENT_TOP }
    }

    /// How far the wall has come: 0 while the page rests on the shelves above it, 1 with the toolbar
    /// at the top. It follows the scroll from the last shelf's resting place.
    fn arrived(&self, scroll: f32) -> f32 {
        let (from, rest) = (self.last_shelf_rest(), self.toolbar_rest());
        // half a pixel: a spring comes to rest beside its target
        if scroll >= rest - 0.5 { 1.0 } else if scroll <= from + 0.5 { 0.0 } else { ((scroll - from) / (rest - from)).clamp(0.0, 1.0) }
    }

    fn last_shelf_rest(&self) -> f32 {
        if self.shelves == 0 { 0.0 } else { self.shelf_reveal(self.shelves - 1) }
    }

    /// What the page's header does at `scroll`: nothing to the shelves; they and the grid's own
    /// heading go as the toolbar rises to its place; then the wall passes under it.
    pub(super) fn header(&self, scroll: f32) -> Header {
        if !self.grid_head { return Header::Open; }
        let wall = Header::Wall { bottom: self.toolbar_y(scroll) + HEADER_END, text: None };
        if self.bare() { return wall; }
        let above = |scroll: f32| (self.toolbar_y(scroll) - theme::space::XS).min(SCR_H);
        match self.arrived(scroll) {
            0.0 => Header::Open,
            1.0 => wall,
            gone => Header::Leaving { bottom: above(scroll), tallest: above(self.last_shelf_rest()), gone },
        }
    }

    /// From where down the blocks above the toolbar can be pointed at: they are there until they are
    /// more gone than not.
    pub(super) fn blocks_shown_from(&self, scroll: f32) -> f32 {
        match self.header(scroll) {
            Header::Leaving { bottom, gone, .. } if gone >= 0.5 => bottom,
            Header::Wall { bottom, .. } => bottom,
            _ => 0.0,
        }
    }

    fn row_rest_y(&self) -> f32 {
        if self.grid_head { PIN_Y + CHIP_H + crate::ui::consts::CARD_DY } else { CONTENT_TOP }
    }

    pub(super) fn row_y(&self, row: usize, scroll: f32) -> f32 {
        CONTENT_TOP + self.row_top(row) - scroll
    }

    pub(super) fn shelf_y(&self, shelf: usize, scroll: f32) -> f32 {
        CONTENT_TOP + self.shelf_origin(shelf) - scroll
    }

    pub(super) fn doc_to_grid(&self, scroll: f32) -> f32 { scroll - self.grid_top() }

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
        let end = self.doc_h() - (SCR_H - CONTENT_TOP) + MARGIN_Y;
        // A page that scrolls at all goes far enough for the toolbar to take the main bar's place whole.
        let head = if !self.grid_head || self.bare() && end <= 0.0 { 0.0 } else { self.toolbar_rest() };
        end.max(head)
    }

    /// The scroll that rests row `row` under the toolbar; row 0's is [`Self::grid_rest`].
    pub(super) fn row_reveal(&self, row: usize) -> f32 {
        if row == 0 && self.bare() { return 0.0; }
        (self.row_top(row) - (self.row_rest_y() - CONTENT_TOP)).clamp(0.0, self.max_scroll())
    }

    pub(super) fn shelf_reveal(&self, shelf: usize) -> f32 {
        (self.shelf_origin(shelf) - crate::ui::consts::TITLE_DY).clamp(0.0, self.max_scroll())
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
        if self.rows == 0 { return (0, 0); }
        let local = self.doc_to_grid(scroll);
        let pitch = self.grid_pitch();
        // Prefix growth is nonnegative and at most the sparse bands' total. This conservative
        // inverse retains only nearby rows without scanning a catalog or binary-searching it.
        let growth = self.band_growth_before(self.rows);
        let lo = ((local - self.card_h() - growth) / pitch).floor().max(0.0) as usize;
        let hi = (((local + SCR_H - CONTENT_TOP) / pitch).ceil().max(0.0) as usize + 1).min(self.rows);
        (lo.min(hi), hi)
    }

}

/// How far under the toolbar's top the rail starts, a little under the row at rest there.
const RAIL_DROP: f32 = CHIP_H + crate::ui::consts::CARD_DY + theme::space::XS;
/// The lowest the rail starts: with the toolbar under the main bar.
pub(super) const RAIL_TOP: f32 = UNDER_BAR + RAIL_DROP;

/// The rail's band from `top` to the edge of the safe area ([`Layout::rail_top`]).
pub(super) fn rail_geom(n: usize, top: f32) -> Rect {
    super::strip::band(SCR_W - MARGIN_X - RAIL_TRACK_W * 0.5, top, SCR_H - MARGIN_Y, n)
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

pub(super) fn shelf_pitch(landscape: bool, expanded: f32) -> f32 {
    let art = if landscape { crate::ui::card_row::RowStyle::EPISODE.h } else { CARD_H };
    crate::ui::consts::TITLE_DY + crate::ui::consts::CARD_DY + art
        + crate::ui::card_row::under_band(expanded)
        + crate::ui::consts::UNDER_LABEL_AIR
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_rows_without_focus_use_the_shared_collapsed_band() {
        for episodes in [false, true] {
            let layout = Layout::new(false, &[], 10_000, true).with_episodes(episodes);
            let pitch = layout.card_h() + crate::ui::card_row::under_band(0.0)
                + crate::ui::consts::UNDER_LABEL_AIR;
            assert!((layout.row_y(1, 0.0) - layout.row_y(0, 0.0) - pitch).abs() < 0.001);
        }
    }

    #[test]
    fn only_the_focused_all_row_reserves_its_caption_and_the_last_caption_fits() {
        use crate::ui::card_row::{BAND_OPEN, UNDER_LABEL_H};
        for episodes in [false, true] {
            let compact = Layout::new(true, &[shelf_pitch(false, 0.0)], 40, true)
                .with_episodes(episodes);
            for focused in [0, 3, 39] {
                let layout = compact.with_grid_focus(Some(focused));
                assert!((layout.doc_h() - compact.doc_h() - BAND_OPEN).abs() < 0.002);
                for row in [0, 3, 39] {
                    let growth = if row > focused { BAND_OPEN } else { 0.0 };
                    assert!((layout.row_y(row, 0.0) - compact.row_y(row, 0.0) - growth).abs() < 0.002);
                    assert_eq!(layout.row_expansion(row), f32::from(row == focused));
                }
                let scroll = layout.row_reveal(focused);
                let (lo, hi) = layout.visible_rows(scroll);
                assert!((lo..hi).contains(&focused));
                assert!(hi - lo < 8, "paging remains bounded for both card shapes");
                assert!(layout.row_y(focused, scroll) + layout.card_h() + UNDER_LABEL_H
                    <= SCR_H - MARGIN_Y + 0.01);
            }
        }
    }

    fn posters(libraries: bool, shelves: usize, rows: usize, grid_head: bool) -> Layout {
        Layout::new(libraries, &vec![crate::ui::consts::ROW_PITCH; shelves], rows, grid_head)
    }

    #[test]
    fn the_document_stacks_chip_then_shelves_then_the_grid() {
        let bare = posters(false, 0, 40, true);
        assert_eq!(bare.grid_rest(), 0.0, "no chip, no shelves: the toolbar heads the page");
        assert_eq!((bare.toolbar_y(0.0), bare.bar_lift(0.0)), (UNDER_BAR, 0.0), "under the main bar");
        assert_eq!(bare.header(0.0), Header::Wall { bottom: UNDER_BAR + HEADER_END, text: None }, "with nothing above it the header is whole from the start");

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

    /// **`doc_to_grid` is the fix for this screen's sharpest geometry bug.** `browse::want` derived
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
            deep.visible_rows(deep.grid_top() + GRID_PITCH).0,
            flat.visible_rows(flat.grid_top() + GRID_PITCH).0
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

    /// Nothing happens to the shelves where the page rests on them. On the way to the wall they go
    /// with the scroll, without a jump, and are gone when the toolbar rests; from there on the wall
    /// has the header, a row at rest is clear of it, and its lower edge does not move.
    #[test]
    fn the_header_follows_the_page() {
        for (libraries, shelves) in [(false, 0), (true, 0), (false, 1), (true, 3)] {
            let lay = posters(libraries, shelves, 40, true);
            let rest = lay.toolbar_rest();
            for shelf in 0..shelves {
                // a scroll that comes from below settles a hair past its target
                for past in [0.0, 0.001] { assert_eq!(lay.header(lay.shelf_reveal(shelf) + past), Header::Open, "{libraries} {shelves}: {shelf}"); }
            }
            let mut last = if lay.bare() { 1.0 } else { 0.0 };
            for scroll in 0..rest as usize {
                let gone = match lay.header(scroll as f32) {
                    Header::Open => 0.0,
                    Header::Wall { .. } => 1.0,
                    Header::Leaving { bottom, tallest, gone } => {
                        assert!(bottom <= tallest && bottom < lay.toolbar_y(scroll as f32));
                        gone
                    }
                };
                assert!(gone >= last && gone - last < 0.02, "{last} to {gone} at {scroll}");
                last = gone;
            }
            for past in [0.0, 1.0, 500.0] {
                assert_eq!(lay.header(rest + past), Header::Wall { bottom: PIN_Y + HEADER_END, text: None });
                assert_eq!(lay.bar_lift(rest + past), BAR_AWAY);
            }
            const LIFT: f32 = 14.0;     // half of what a focused poster grows
            assert!(lay.row_y(0, rest) - LIFT >= PIN_Y + HEADER_END);
        }
        assert_eq!(posters(true, 2, 0, false).header(900.0), Header::Open, "no wall, no header");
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
        for (libraries, shelves) in [(true, 0), (false, 3), (true, 12)] {
            for rows in [0usize, 1, 2, 40] {
                for empty in [false, true] {
                    let mut lay = posters(libraries, shelves, rows, true);
                    lay.empty = empty && rows == 0;
                    let rest = lay.toolbar_rest();
                    assert!(rest <= lay.max_scroll(), "{libraries} {shelves} {rows}");
                    assert_eq!(lay.toolbar_y(rest), PIN_Y);
                    assert_eq!(lay.row_reveal(0), rest);
                    for row in 0..rows.max(1) {
                        let at = lay.row_reveal(row);
                        assert!(at >= rest, "row {row} of {rows}");
                        assert_eq!(lay.toolbar_y(at), PIN_Y);
                    }
                }
            }
        }
    }

    /// With nothing above the grid the first row rests under the main bar, at the head of the page. Every
    /// other row has the page to itself, or the page does not scroll: the bar is never cut in half.
    #[test]
    fn a_bare_library_rests_with_the_main_bar_whole_or_gone() {
        for rows in [0usize, 1, 2, 3, 40] {
            let lay = posters(false, 0, rows, true);
            assert_eq!((lay.row_reveal(0), lay.bar_lift(0.0)), (0.0, 0.0));
            for row in 1..rows {
                let at = lay.row_reveal(row);
                assert!(at == 0.0 || lay.bar_lift(at) == BAR_AWAY, "row {row} of {rows} at {at}");
                assert!(lay.row_y(row, at) >= lay.toolbar_y(at) + CHIP_H);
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
    fn episode_grid_fits_four_stills_before_the_rail_and_reveals_the_last_caption() {
        let lay = posters(true, 2, 40, true).with_episodes(true);
        assert_eq!(lay.cols(), 4);
        assert_eq!(lay.cell_x(0), MARGIN_X);
        assert!((lay.cell_x(lay.cols() - 1) + lay.card_w() - GRID_RIGHT).abs() < 0.01);
        assert!((lay.card_w() / lay.card_h() - RowStyle::EPISODE.w / RowStyle::EPISODE.h).abs() < 0.001);
        assert!(lay.grid_pitch() < GRID_PITCH);
        assert_eq!(lay.row_y(8, lay.row_reveal(8)), lay.row_rest_y());
        let last = lay.row_reveal(39);
        assert!(lay.row_y(39, last) + lay.grid_pitch() <= SCR_H - MARGIN_Y + 0.01);
        let (lo, hi) = lay.visible_rows(lay.row_reveal(8));
        assert!(lo <= 8 && hi > 8);
        assert!(hi - lo < 8, "the episode page window stays bounded: {lo}..{hi}");
    }

    #[test]
    fn document_stacks_favourite_row_shelves_and_grid() {
        let portrait = shelf_pitch(false, 1.0);
        let landscape = shelf_pitch(true, 1.0);
        let lay = Layout::new(true, &[portrait, landscape], 10, true);
        assert_eq!(lay.shelf_origin(0), LIBRARY_ROW_H);
        assert_eq!(lay.shelf_origin(1), LIBRARY_ROW_H + portrait);
        assert_eq!(lay.grid_block_top(), LIBRARY_ROW_H + portrait + landscape);
        assert_eq!(lay.grid_top(), lay.grid_block_top() + GRID_HEAD_H);
        assert!(landscape < portrait);
    }

    #[test]
    fn page_window_is_grid_local_with_a_large_header() {
        let pitches = [shelf_pitch(false, 1.0); MAX_SHELVES];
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
        let bottom = lay.row_y(16, scroll) + GRID_PITCH;
        assert!(bottom <= SCR_H - MARGIN_Y + 0.01, "{bottom}");
    }

    #[test]
    fn restored_scroll_seats_the_block_it_displays() {
        let lay = Layout::new(true, &[500.0, 360.0], 20, true);
        assert_eq!(lay.seat_for_scroll(0.0, 12), Some(Block::LibraryRow));
        assert_eq!(lay.seat_for_scroll(lay.shelf_reveal(1), 12), Some(Block::Shelf(1)));
        assert_eq!(lay.seat_for_scroll(lay.row_reveal(12), 12), Some(Block::Grid(12)));
    }
}
