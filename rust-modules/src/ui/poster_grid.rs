//! The wall of cards: the one component every page with cards in rows and columns is drawn, pointed at
//! and focused through, posters and people alike.
//!
//! [`Wall`] is the wall of one frame. [`CardPops`] is the motion it has: how far each card
//! is popped, which the columns give way to, and how far each row is open, which the rows give way to,
//! by the same rule (`card_row::give_way`). The free
//! functions are what a page scrolls by, and the D-pad's [`neighbour`].

use crate::ui::card_row::{self, CardAt, Face, Open, RowStyle, TileLabel};
use crate::ui::consts::{GAP, MARGIN_X, MARGIN_Y, SCR_H, SCR_W};
use crate::ui::screen::{At, Placed};
use crate::ui::widgets::{pop_factor, CARD_FOCUS_SCALE};
use crate::ui::{Painter, Rect, Spring};

pub(crate) const COLS: usize = 6;
pub(crate) const STYLE: RowStyle = spread(RowStyle::HOME, COLS, SCR_W - MARGIN_X);

/// Cards of `kind` in `cols` columns that share out the width up to `right`.
pub(crate) const fn spread(kind: RowStyle, cols: usize, right: f32) -> RowStyle {
    RowStyle { cell_w: (right - kind.margin_x - kind.w) / (cols as f32 - 1.0) - GAP, ..kind }
}

/// A card that lost focus and is still shrinking back to rest.
struct Released {
    elem: u32,
    index: usize,
    spring: Spring,
}

/// **The focus pop of a wall's cards**: the focused card grows, and every card it left shrinks on a
/// spring of its own until it rests, so a held key leaves a trail that lets go card by card. A card
/// focused again on the way down grows from the size it has. This is Leanback's focus highlight
/// (`FocusHighlightHelper.FocusAnimator`: one animator per card, started from its current level, with
/// an `immediate` switch for a card that comes up already in its state).
///
/// A move from one card to another is always animated. When no card had the focus, the page says with
/// [`lift`](Self::lift) that the user came to the wall; any other focus (a page that comes back, a card
/// whose own left the list) is taken over at full size by [`tick`](Self::tick), so a page returns as it
/// was left.
///
/// A card is known by its element key, so its motion follows it when the list is published again;
/// `index` is where it was last, resolved once per publication and never by a search during draw.
pub(crate) struct CardPops {
    focus: Option<(u32, usize)>,
    spring: Spring,
    released: Vec<Released>,
    /// The rows that are open, by their number, so a row is in here once: the one that holds the focused
    /// card opens, and the others close.
    rows: Vec<(usize, Open)>,
}

impl CardPops {
    pub(crate) const fn new() -> Self {
        Self { focus: None, spring: Spring::at(1.0), released: Vec::new(), rows: Vec::new() }
    }

    /// The user moved focus to the card `elem` at `index`: it grows from the size it has.
    pub(crate) fn lift(&mut self, elem: u32, index: usize) {
        if self.focus.is_some_and(|(old, _)| old == elem) { return; }
        self.release();
        let spring = self.released.iter().position(|card| card.elem == elem)
            .map_or(Spring::at(1.0), |at| self.released.remove(at).spring);
        self.focus = Some((elem, index));
        self.spring = spring;
    }

    fn release(&mut self) {
        let Some((elem, index)) = self.focus else { return };
        self.released.retain(|card| card.elem != elem);
        if self.spring.pos != 1.0 || self.spring.vel != 0.0 {
            self.released.push(Released { elem, index, spring: self.spring });
        }
    }

    /// The list may have changed: `elem_at` answers which card is at a place, and `index_of` where a
    /// card is; the second is asked only for a card that moved. A card that left takes its motion with
    /// it, so what replaced it starts at rest.
    pub(crate) fn follow(&mut self, elem_at: impl Fn(usize) -> Option<u32>, index_of: impl Fn(u32) -> Option<usize>) {
        let locate = |elem, index| if elem_at(index) == Some(elem) { Some(index) } else { index_of(elem) };
        self.released.retain_mut(|card| match locate(card.elem, card.index) {
            Some(index) => { card.index = index; true }
            None => false,
        });
        self.focus = self.focus.and_then(|(elem, index)| locate(elem, index).map(|index| (elem, index)));
    }

    /// One frame. `focused` is the key and place of the card that holds focus.
    pub(crate) fn tick(&mut self, focused: Option<(u32, usize)>, cols: usize, sty: &RowStyle, dt: f32) {
        let target = if focused.is_some() { CARD_FOCUS_SCALE } else { 1.0 };
        if let (Some((elem, index)), Some(_)) = (focused, self.focus) {
            self.lift(elem, index);
        } else if focused != self.focus {
            if focused.is_some() { self.released.clear(); } else { self.release(); }
            self.spring = Spring::at(target);
        }
        self.focus = focused;
        // Rows open and close by the same spring, so together they are open by no more than one row and what
        // is above and below the two stays. The first one starts as open as its card has popped: whole
        // when a page comes back.
        let row = focused.map(|(_, index)| index / cols);
        if let Some(row) = row.filter(|row| self.rows.iter().all(|(at, _)| at != row)) {
            let open = if self.rows.is_empty() { pop_factor(self.spring.pos) } else { 0.0 };
            self.rows.push((row, Open::at(open)));
        }
        self.spring.step(target, sty.k_scale, dt);
        self.released.retain_mut(|card| {
            card.spring.step(1.0, sty.k_scale, dt);
            !card.spring.land(1.0, dt)
        });
        self.rows.retain_mut(|(at, open)| {
            open.step(Some(*at) == row, sty, dt);
            Some(*at) == row || open.get() > 0.0
        });
    }

    /// **Every card off its resting scale while `focus` holds focus, by place.** The rectangle, the corner
    /// radius, the shadow and the label of a card all follow the one scale, and so does the room its
    /// neighbours leave it.
    ///
    /// This is what the next [`tick`](Self::tick) goes on from: a card that has only just lost the focus
    /// keeps its size until then, and a focus that is taken over stands alone at full size already.
    fn live(&self, focus: Option<(u32, usize)>) -> impl Iterator<Item = (usize, f32)> + '_ {
        let taken = focus.filter(|_| self.focus.is_none());
        let held = self.focus.map(|(_, at)| (at, self.spring.pos));
        self.released.iter().map(|card| (card.index, card.spring.pos)).chain(held)
            .filter(move |_| taken.is_none()).chain(taken.map(|(_, at)| (at, CARD_FOCUS_SCALE)))
    }

    /// The rows that are open, and how far. A focus that is taken over while none is has its row open at once.
    fn open(&self, focus_row: Option<usize>) -> impl Iterator<Item = (usize, f32)> + '_ {
        let taken = focus_row.filter(|_| self.focus.is_none() && self.rows.is_empty());
        self.rows.iter().map(|(at, open)| (*at, open.get())).chain(taken.map(|row| (row, 1.0)))
    }

    /// Canonical animation state: a spring mid-flight decides the next frames even when two walls
    /// draw the same rectangles.
    pub(crate) fn write(&self, c: &mut nj_machine::machine::Canon) {
        c.option(self.focus, |c, (elem, index)| { c.u32(elem).u32(index as u32); });
        c.f32(self.spring.pos).f32(self.spring.vel);
        c.seq(self.released.len());
        for card in &self.released {
            c.u32(card.elem).u32(card.index as u32).f32(card.spring.pos).f32(card.spring.vel);
        }
        c.seq(self.rows.len());
        for (row, open) in &self.rows { c.u32(*row as u32); open.write(c); }
    }

    #[cfg(test)]
    pub(crate) fn releasing(&self) -> usize { self.released.len() }
}

/// From the top of one row to the top of the next while nothing between them is popped. The rows stand
/// as far apart as the columns do: from card to card, or from name to name where every card shows one.
pub(crate) const fn row_pitch(sty: &RowStyle) -> f32 {
    sty.bottom(0.0) + if sty.name_h > 0.0 { GAP } else { sty.gap() }
}

/// The top of row `row` below the resting top of the first one. `open` are the rows that are
/// open, with how far; a page that asks where things will settle gives the focused row
/// alone, at 1.
pub(crate) fn row_top(row: usize, sty: &RowStyle, open: impl Iterator<Item = (usize, f32)>) -> f32 {
    row as f32 * row_pitch(sty) + card_row::give_way(row, open.map(|(at, p)| {
        let (before, after) = sty.room(p);
        (at, before, after)
    }))
}

/// The rows out of `rows` that can touch the screen when the first one rests at `y`, and the one after
/// them. A popped card moves a row by no more than [`RowStyle::room`], so this holds wherever the focus is.
pub(crate) fn rows_on_screen(y: f32, sty: &RowStyle, rows: usize) -> std::ops::Range<usize> {
    let (before, _) = sty.room(1.0);
    let first = ((-y - sty.bottom(1.0)) / row_pitch(sty)).floor().max(0.0) as usize;
    let end = (((SCR_H - y + before) / row_pitch(sty)).ceil().max(0.0) as usize + 1).min(rows);
    first.min(end)..end
}

/// **A wall of cards as a frame sees it**: the kind of card, the columns, how many cards there are and
/// the resting top of the first row. It owns the distance between cards, the room for the focused one,
/// the pop, which cards are on screen and which is drawn last; the page says what is on a card and
/// where the wall starts.
#[derive(Clone, Copy)]
pub(crate) struct Wall<'a> {
    pub sty: RowStyle,
    pub cols: usize,
    pub n: usize,
    pub y: f32,
    pub pops: &'a CardPops,
    /// The key and place of the focused card.
    pub focus: Option<(u32, usize)>,
    /// The live press on the focused card; 0 or 1 for none.
    pub press: f32,
    /// A last row that is not full stands in the middle, not under the first columns.
    pub centred: bool,
}

impl Wall<'_> {
    fn focus_row(&self) -> Option<usize> { self.focus.map(|(_, at)| at / self.cols) }

    /// How far row `row` is open.
    pub(crate) fn row_open(&self, row: usize) -> f32 {
        self.pops.open(self.focus_row()).find(|(at, _)| *at == row).map_or(0.0, |(_, open)| open)
    }

    /// The top of row `row` on this frame, which may be the one after the last.
    pub(crate) fn row_top(&self, row: usize) -> f32 {
        self.y + row_top(row, &self.sty, self.pops.open(self.focus_row()))
    }

    /// Card `i` as this frame draws it.
    pub(crate) fn at(&self, i: usize) -> CardAt {
        let at = self.line(i, self.row_top(i / self.cols), self.pops.live(self.focus));
        if self.focus.is_some_and(|(_, focus)| focus == i) { at.pressed(self.press) } else { at }
    }

    /// Card `i` once the pop has settled.
    pub(crate) fn settled(&self, i: usize) -> CardAt {
        let top = self.y + row_top(i / self.cols, &self.sty, self.focus_row().map(|row| (row, 1.0)).into_iter());
        self.line(i, top, self.focus.map(|(_, at)| (at, CARD_FOCUS_SCALE)).into_iter())
    }

    pub(crate) fn placed(&self, i: usize, at: At, clip: Rect) -> Placed {
        match at {
            At::Drawn => self.at(i),
            At::SpringTarget => self.settled(i),
        }
        .placed(i, clip)
    }

    /// The card a move from `from` into this wall lands on: the nearest column of the nearest row, once
    /// everything has settled.
    pub(crate) fn nearest(&self, from: &Placed) -> usize {
        let (last, x, y) = (self.n.saturating_sub(1), from.rect.cx(), from.rect.cy());
        let nearest = |all: std::ops::Range<usize>, away: &dyn Fn(usize) -> f32| all
            .min_by(|&a, &b| away(a).total_cmp(&away(b))).unwrap_or(0);
        let col = nearest(0..self.cols, &|col| (self.settled(col).rest.cx() - x).abs());
        // Room for a popped card moves a row by less than a pitch, so the nearest row is next to the estimate.
        let row = ((y - self.settled(0).rest.cy()) / row_pitch(&self.sty)).round().max(0.0) as usize;
        let row = row.min(last / self.cols);
        let rows = row.saturating_sub(1)..(row + 1).min(last / self.cols) + 1;
        let row = nearest(rows, &|row| (self.settled(row * self.cols).rest.cy() - y).abs());
        (row * self.cols + col).min(last)
    }

    fn line(&self, i: usize, y: f32, pops: impl Iterator<Item = (usize, f32)>) -> CardAt {
        let (row, cols) = (i / self.cols, self.cols);
        let missing = if self.centred { cols - self.n.saturating_sub(row * cols).min(cols) } else { 0 };
        let x = self.sty.margin_x + missing as f32 * self.sty.pitch() * 0.5;
        let beside = pops.filter(|(at, _)| at / cols == row).map(|(at, s)| (at % cols, s));
        CardAt::in_line(i % cols, (x, y), &self.sty, beside)
    }

    /// The cards that can touch the screen.
    pub(crate) fn on_screen(&self) -> std::ops::Range<usize> {
        let rows = rows_on_screen(self.y, &self.sty, self.n.div_ceil(self.cols));
        rows.start * self.cols..(rows.end * self.cols).min(self.n)
    }

    /// The places of the cards on screen, the focused one last so that it stands over its neighbours.
    pub(crate) fn each(&self) -> impl Iterator<Item = usize> + '_ {
        let focus = self.focus.map(|(_, i)| i);
        self.on_screen().filter(move |&i| Some(i) != focus).chain(focus)
    }

    pub(crate) fn draw<'f>(&self, p: Painter, measure: &dyn nj_machine::machine::Measure,
        face: impl Fn(usize) -> Option<Face<'f>>, label: impl Fn(usize) -> TileLabel,
        over: impl Fn(Painter, usize, &CardAt, bool)) {
        for i in self.each() {
            self.card(p, i, measure, &face, &label, &over);
        }
    }

    /// The focused card alone, for a page that draws it over something else.
    pub(crate) fn draw_focused<'f>(&self, p: Painter, measure: &dyn nj_machine::machine::Measure,
        face: impl Fn(usize) -> Option<Face<'f>>, label: impl Fn(usize) -> TileLabel,
        over: impl Fn(Painter, usize, &CardAt, bool)) {
        if let Some((_, i)) = self.focus {
            self.card(p, i, measure, &face, &label, &over);
        }
    }

    fn card<'f>(&self, p: Painter, i: usize, measure: &dyn nj_machine::machine::Measure,
        face: &impl Fn(usize) -> Option<Face<'f>>, label: &impl Fn(usize) -> TileLabel,
        over: &impl Fn(Painter, usize, &CardAt, bool)) {
        let (at, focused) = (self.at(i), self.focus.is_some_and(|(_, focus)| focus == i));
        if !card_row::paint_visible(p, at.rect(), at.scale, focused) { return; }
        let Some(face) = face(i) else { return };
        let label = focused.then(|| label(i).revealed(card_row::label_reveal(self.row_open(i / self.cols))));
        at.draw(p, face, label, &self.sty, measure);
        over(p, i, &at, focused);
    }
}

/// The scroll that shows row `row` focused on a page whose rows SNAP to a content edge (the
/// Collection page, `Collections.dc.html` C2): the least that shows the focused card and its label,
/// rounded UP to the scroll that puts some row's resting top exactly at `edge`, so the page never rests
/// with a row cut by the edge. It goes by the resting tops, so moving up onto that row leaves the scroll
/// alone and only the row itself moves. Row 0 reveals the document's head (scroll 0), as the Library's `row_reveal(0)`
/// does; no rounding passes `row` itself, so the focused row always shows.
pub(crate) fn snap_row(current: f32, row: usize, sty: &RowStyle, top: f32, edge: f32) -> f32 {
    if row == 0 { return 0.0; }
    let at = |k| top + k as f32 * row_pitch(sty);
    let min = card_row::reveal(current, at(row) + sty.h + sty.room(1.0).1 - (SCR_H - MARGIN_Y),
        at(row) - edge, f32::INFINITY);
    if min <= 0.0 { return 0.0; }
    (0..=row).map(|k: usize| at(k) - edge).find(|&at| at >= min - 0.5).unwrap_or(at(row) - edge)
}

/// The D-pad neighbour of card `index` in a `len`-card grid of `cols` columns. Down from above a
/// short last row lands on its last card rather than stopping where no card sits directly below.
pub(crate) fn neighbour(index: usize, len: usize, cols: usize, dir: crate::ui::screen::Dir) -> Option<usize> {
    use crate::ui::screen::Dir;
    let (row, col) = (index / cols, index % cols);
    match dir {
        Dir::Left => col.checked_sub(1).map(|c| row * cols + c),
        Dir::Right => (col + 1 < cols).then_some(index + 1),
        Dir::Up => row.checked_sub(1).map(|r| r * cols + col),
        Dir::Down => ((row + 1) * cols < len).then(|| ((row + 1) * cols + col).min(len - 1)),
    }
    .filter(|&i| i < len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::consts::{CARD_H, CARD_W, GAP};
    use crate::ui::screen::Dir;

    const DT: f32 = 1.0 / 60.0;
    const EPISODES: RowStyle = spread(RowStyle::EPISODE, 4, SCR_W - MARGIN_X);

    fn wall(pops: &CardPops, focus: Option<usize>) -> Wall<'_> {
        Wall { sty: STYLE, cols: COLS, n: 60, y: 200.0, pops, focus: focus.map(|i| (i as u32, i)), press: 1.0, centred: false }
    }

    /// The focus rests on `from` and moves card by card to each of `to`, one every `frames` frames.
    fn walked(from: usize, to: &[usize], frames: usize) -> CardPops {
        let mut pops = CardPops::new();
        pops.tick(Some((from as u32, from)), COLS, &STYLE, DT);
        for &i in to {
            pops.lift(i as u32, i);
            for _ in 0..frames { pops.tick(Some((i as u32, i)), COLS, &STYLE, DT); }
        }
        pops
    }

    #[test]
    fn the_columns_share_the_width_and_stand_no_closer_than_two_cards_do() {
        for (sty, cols) in [(STYLE, COLS), (EPISODES, 4)] {
            assert!(sty.gap() >= GAP - 0.001, "{}", sty.gap());
            let pops = CardPops::new();
            let last = Wall { sty, cols, ..wall(&pops, None) }.at(cols - 1).rect();
            assert!((last.x + last.w - (SCR_W - MARGIN_X)).abs() < 0.01);
        }
        assert_eq!((STYLE.w, STYLE.h), (CARD_W, CARD_H));
    }

    /// At rest, on the way from one card to the next in any direction, and with the trail of a held key.
    #[test]
    fn no_two_cards_ever_stand_closer_than_the_gap() {
        for (pops, focus) in [(walked(7, &[], 0), 7), (walked(7, &[8], 5), 8), (walked(7, &[13], 5), 13),
            (walked(13, &[7], 5), 7), (walked(5, &[11, 17, 23], 3), 23), (walked(0, &[1, 2, 3], 2), 3)] {
            let wall = wall(&pops, Some(focus));
            for i in 0..36 {
                let a = wall.at(i).rect();
                if i % COLS + 1 < COLS {
                    let b = wall.at(i + 1).rect();
                    assert!((b.x - a.x - a.w - STYLE.gap()).abs() < 0.01, "beside {i} with the focus on {focus}");
                }
                let below = wall.at(i + COLS).rect();
                assert!(below.y - a.y - a.h >= STYLE.gap() - 0.01, "under {i} with the focus on {focus}: {}", below.y - a.y - a.h);
            }
        }
    }

    /// The text under the focused card stands in the room the next row leaves, whatever its lines.
    #[test]
    fn the_next_row_leaves_room_for_the_text_and_a_card_without_text_asks_for_none() {
        let pops = walked(1, &[], 0);
        let under = |sty: RowStyle| {
            let wall = Wall { sty, ..wall(&pops, Some(1)) };
            let card = wall.at(1).rect();
            wall.at(1 + COLS).rect().y - card.y - card.h
        };
        assert!((under(STYLE) - STYLE.text_h - STYLE.gap()).abs() < 0.01);
        assert!((under(RowStyle { text_h: 0.0, ..STYLE }) - STYLE.gap()).abs() < 0.01);
    }

    /// Names that are always there keep their room under every row, so nothing opens under a focused
    /// card, and from a name to the next card is as far as from one name to the next beside it.
    #[test]
    fn cards_with_names_under_them_keep_the_room_for_the_names() {
        let sty = RowStyle::sized(160.0, 160.0).named(192.0, 28);
        let (rest, pops) = (CardPops::new(), walked(1, &[], 0));
        let top = |pops, focus, row| Wall { sty, ..wall(pops, focus) }.row_top(row);
        let name_end = sty.h + sty.name_h;
        assert!((top(&rest, None, 1) - top(&rest, None, 0) - name_end - GAP).abs() < 0.01);
        assert_eq!(top(&pops, Some(1), 1), top(&rest, None, 1), "nothing opens under it");
        let below = walked(COLS, &[], 0);
        assert!((top(&rest, None, 0) - top(&below, Some(COLS), 0) - sty.grow_y()).abs() < 0.01, "the row above gives way");
    }

    #[test]
    fn a_short_last_row_can_stand_in_the_middle() {
        let pops = CardPops::new();
        let wall = Wall { n: COLS + 3, centred: true, ..wall(&pops, None) };
        let middle = |a: usize, b: usize| (wall.at(a).rest.x + wall.at(b).rest.x) * 0.5;
        assert!((middle(0, COLS - 1) - middle(COLS, COLS + 2)).abs() < 0.01);
    }

    /// A focused card has the same distance to the card above it as to the ones beside it.
    #[test]
    fn a_card_stands_as_far_from_the_one_above_as_from_the_ones_beside_it() {
        for (sty, cols) in [(STYLE, COLS), (EPISODES, 4)] {
            let i = cols + 1;
            let mut pops = CardPops::new();
            pops.tick(Some((i as u32, i)), cols, &sty, DT);
            for focus in [None, Some(i)] {
                let rest = CardPops::new();
                let wall = Wall { sty, cols, ..wall(if focus.is_some() { &pops } else { &rest }, focus) };
                let (card, above, left) = (wall.at(i).rect(), wall.at(i - cols).rect(), wall.at(i - 1).rect());
                let (up, side) = (card.y - above.y - above.h, card.x - left.x - left.w);
                assert!((up - side).abs() < 0.01, "{up} above and {side} beside, focus {focus:?}");
            }
        }
    }

    /// From the key until everything has settled: the last frames are where the card that was left is set to
    /// rest.
    #[test]
    fn a_move_along_a_row_never_moves_a_row_up_or_down() {
        let mut pops = walked(7, &[], 0);
        let tops = |pops: &CardPops, focus| (0..8).map(|row| wall(pops, Some(focus)).row_top(row)).collect::<Vec<_>>();
        let before = tops(&pops, 7);
        for (step, &to) in [8, 9, 10, 9, 8, 7, 6].iter().enumerate() {
            pops.lift(to as u32, to);
            for _ in 0..if step % 2 == 0 { 90 } else { 3 } {
                pops.tick(Some((to as u32, to)), COLS, &STYLE, DT);
                for (a, b) in before.iter().zip(tops(&pops, to)) {
                    assert_eq!(*a, b, "a row moved on the way to card {to}");
                }
            }
        }
    }

    /// The focus changes row and the list changes under it, also half way: together the rows are open by
    /// no more than one on every frame, no row jumps, and in the end only the row of the focused card is.
    #[test]
    fn the_rows_are_never_open_by_more_than_one() {
        // Each step is where the card is from then on: `true` for a move of the focus to another card, `false`
        // for a list that puts the same card at another place.
        let cases: [&[(usize, bool)]; 5] = [
            &[(20, true)],
            &[(14, true), (11, false)],
            &[(12, true), (11, false)],
            &[(14, true), (11, false), (14, false), (20, false), (8, false)],
            &[(17, true), (18, true), (17, false), (17, true), (23, false)],
        ];
        let (before, after) = STYLE.room(1.0);
        let jump = (before + after) / 4.0;
        for steps in cases {
            for frames in [1, 3, 8, 90] {
                let (mut pops, mut elem, mut at) = (walked(COLS * 2 - 1, &[], 0), COLS as u32 * 2 - 1, COLS * 2 - 1);
                let open = |pops: &CardPops, elem, at: usize| {
                    let wall = Wall { focus: Some((elem, at)), ..wall(pops, None) };
                    (wall.row_open(at / COLS), pops.open(Some(at / COLS)).map(|(_, open)| open).sum::<f32>(), [0, 1, 2, 3, 4, 8].map(|row| wall.row_top(row)))
                };
                let mut last = open(&pops, elem, at).2;
                for (n, &(to, moves)) in steps.iter().enumerate() {
                    at = to;
                    if moves { elem = 100 + n as u32; } else { pops.follow(|i| (i == at).then_some(elem), |e| (e == elem).then_some(at)); }
                    for _ in 0..if n + 1 == steps.len() { 180 } else { frames } {
                        pops.tick(Some((elem, at)), COLS, &STYLE, DT);
                        let (_, sum, tops) = open(&pops, elem, at);
                        assert!((sum - 1.0).abs() < 0.01, "{steps:?} every {frames}: the rows are open by {sum}");
                        let moved = tops.iter().zip(last).map(|(to, from)| (to - from).abs());
                        assert!(moved.fold(0.0, f32::max) < jump, "{steps:?} every {frames}: a row jumps, from {last:?} to {tops:?}");
                        assert!((tops[5] - last[5]).abs() < 1.0, "{steps:?} every {frames}: the rows below all of them stay");
                        last = tops;
                    }
                }
                assert_eq!(open(&pops, elem, at).0, 1.0);
                assert_eq!(pops.rows.len(), 1);
            }
        }
    }

    /// The user comes to a wall that is at rest: its first row opens as the card grows.
    #[test]
    fn a_row_the_user_comes_to_opens_with_its_card() {
        let mut pops = CardPops::new();
        pops.tick(None, COLS, &STYLE, DT);
        pops.lift(1, 1);
        assert_eq!(wall(&pops, Some(1)).row_open(0), 0.0, "nothing jumps before the first frame");
        pops.tick(Some((1, 1)), COLS, &STYLE, DT);
        let open = wall(&pops, Some(1)).row_open(0);
        assert!(open > 0.0 && open < 0.25, "{open}");
    }

    /// The pointer comes to a row from the one above it and from the one below, on any line of the card.
    /// The pointed card may move, but nothing else comes under the pointer.
    #[test]
    fn a_pointer_on_another_row_moves_the_focus_there_once() {
        for (from, to) in [(7usize, 13usize), (13, 7)] {
            let target = wall(&walked(from, &[], 0), Some(from)).at(to).rect();
            for line in 0..target.h as usize {
                let (x, y) = (target.cx(), target.y + line as f32);
                let (mut pops, mut focus, mut moves) = (walked(from, &[], 0), from, 0);
                for _ in 0..60 {
                    let under = (0..36).find(|&i| {
                        let r = wall(&pops, Some(focus)).at(i).rect();
                        x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
                    });
                    if let Some(i) = under.filter(|&i| i != focus) { focus = i; moves += 1; }
                    pops.tick(Some((focus as u32, focus)), COLS, &STYLE, DT);
                }
                assert_eq!((focus, moves), (to, 1), "from card {from}, on line {line} of the card");
            }
        }
    }

    /// Leaving the wall, the card keeps its size and its room until the next frame begins to let go.
    #[test]
    fn a_card_that_loses_the_focus_does_not_collapse_for_a_frame() {
        let mut pops = walked(1, &[], 0);
        let focused = wall(&pops, Some(1)).at(COLS).rect().y;
        assert_eq!(wall(&pops, None).at(COLS).rect().y, focused);
        assert_eq!(wall(&pops, None).at(1).scale, CARD_FOCUS_SCALE);
        pops.tick(None, COLS, &STYLE, DT);
        let leaving = wall(&pops, None).at(COLS).rect().y;
        assert!(leaving < focused && leaving > wall(&CardPops::new(), None).at(COLS).rect().y);
    }

    /// The wheel and the page keys move the focus without a word to the wall.
    #[test]
    fn a_focus_that_goes_to_another_card_unannounced_moves_there_over_frames() {
        let mut pops = walked(1, &[], 0);
        let before = wall(&pops, Some(1)).row_top(3);
        assert_eq!(wall(&pops, Some(13)).at(13).scale, 1.0, "nothing jumps before the first frame");
        for _ in 0..8 {
            pops.tick(Some((13, 13)), COLS, &STYLE, DT);
            let wall = wall(&pops, Some(13));
            assert!(wall.at(1).scale > 1.0 && wall.at(13).scale < CARD_FOCUS_SCALE);
            assert!((wall.row_top(3) - before).abs() < 0.25, "the rows under both stay");
        }
    }

    #[test]
    fn a_settled_wall_stops_requesting_frames() {
        let mut pops = walked(1, &[7], 2);
        let (_, moving) = nj_machine::idle::scoped_motion(|| pops.tick(Some((7, 7)), COLS, &STYLE, DT));
        assert!(moving, "the pop keeps the presenter awake");
        assert_eq!(card_row::label_reveal(0.0), 0.0, "the text waits for its room");
        for _ in 0..180 { pops.tick(Some((7, 7)), COLS, &STYLE, DT); }
        let (_, moving) = nj_machine::idle::scoped_motion(|| pops.tick(Some((7, 7)), COLS, &STYLE, DT));
        assert!(!moving);
        assert!(card_row::label_reveal(wall(&pops, Some(7)).row_open(1)) > 0.999);
        assert_eq!(wall(&pops, Some(7)).row_open(0), 0.0);
    }

    /// C2: a row focused below the first scrolls the page so that a row's top rests exactly on the
    /// content edge, and row 0 shows the head again.
    #[test]
    fn a_snapped_page_rests_a_row_on_the_content_edge() {
        let (top, edge) = (520.0, 71.0);
        let mut scroll = 0.0;
        for row in [1, 2, 3, 4, 3, 2] {
            scroll = snap_row(scroll, row, &STYLE, top, edge);
            let pops = walked(row * COLS, &[], 0);
            let wall = Wall { y: top - scroll, ..wall(&pops, Some(row * COLS)) };
            let shown = (0..=row).find(|&k| wall.row_top(k) >= MARGIN_Y - 0.5).unwrap();
            assert!((wall.y + shown as f32 * row_pitch(&STYLE) - edge).abs() < 0.01, "row {row}: a row rests on the edge");
            if shown > 0 {
                assert_eq!(snap_row(scroll, shown, &STYLE, top, edge), scroll, "up onto the row on the edge scrolls nothing");
            }
            let card = wall.at(row * COLS).rect();
            assert!(card.y >= MARGIN_Y - 0.5, "row {row} at {}", card.y);
            assert!(card.y + card.h + STYLE.text_h <= SCR_H - MARGIN_Y + 0.5, "row {row}: the text shows whole");
        }
        assert_eq!(snap_row(scroll, 0, &STYLE, top, edge), 0.0, "row 0 reveals the head");
    }

    #[test]
    fn no_row_that_shows_is_left_out() {
        for focus in [0, 13, 30] {
            let pops = walked(focus, &[], 0);
            for y in [600.0, 200.0, -300.0, -1234.0] {
                let wall = Wall { y, ..wall(&pops, Some(focus)) };
                let shows = |i: &usize| { let r = wall.at(*i).rect(); r.y < SCR_H && r.y + r.h + STYLE.text_h > 0.0 };
                for i in (0..60).filter(shows) { assert!(wall.on_screen().contains(&i), "card {i} at {y}"); }
            }
        }
    }

    #[test]
    fn a_press_dips_the_focused_card_alone_and_it_is_drawn_last() {
        let pops = walked(0, &[1], 1);
        let pressed = Wall { press: 0.96, ..wall(&pops, Some(1)) };
        let (leaving, grown) = (pressed.at(0), pressed.at(1));
        assert!(leaving.scale > 1.0 && leaving.scale < CARD_FOCUS_SCALE, "{}", leaving.scale);
        assert_eq!(leaving, wall(&pops, Some(1)).at(0));
        assert_eq!(pressed.at(COLS), wall(&pops, Some(1)).at(COLS), "a press moves no row");
        assert!((grown.scale - 0.96 * wall(&pops, Some(1)).at(1).scale).abs() < 1.0e-6);
        assert_eq!((pressed.settled(0).scale, pressed.settled(1).scale), (1.0, CARD_FOCUS_SCALE));
        let order: Vec<_> = pressed.each().collect();
        assert_eq!((order.last(), order.len()), (Some(&1), pressed.on_screen().len()));
    }

    #[test]
    fn a_move_into_a_wall_lands_on_the_nearest_card() {
        let pops = walked(8, &[], 0);
        let wall = Wall { n: 20, ..wall(&pops, Some(8)) };
        for i in 0..20 { assert_eq!(wall.nearest(&wall.placed(i, At::Drawn, Rect::FULL)), i); }
        let above = Placed { rect: Rect::new(0.0, 0.0, 10.0, 10.0), ..wall.placed(0, At::Drawn, Rect::FULL) };
        assert_eq!(wall.nearest(&above), 0);
        let below = Placed { rect: Rect::new(SCR_W, 5000.0, 10.0, 10.0), ..above };
        assert_eq!(wall.nearest(&below), 19, "a short last row gives its last card");
    }

    #[test]
    fn down_onto_a_short_last_row_lands_on_its_last_card() {
        assert_eq!(neighbour(4, 8, COLS, Dir::Down), Some(7));
        assert_eq!(neighbour(7, 8, COLS, Dir::Down), None);
        assert_eq!(neighbour(5, 8, COLS, Dir::Right), None);
    }
}
