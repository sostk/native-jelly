//! `CardRow` — the shared animated poster-shelf component.
//!
//! Extracts the home shelf's per-row animation state (a focus-scale [`Spring`] per cell + a
//! horizontal scroll spring) and its tile rendering (poster + big glow focus ring + resume bar +
//! centered title) into ONE reusable widget, so the home `Grid` and the detail Related row are
//! literally the same component — [`RowStyle::HOME`] is the single source of the shelf's motion and
//! geometry that both screens read.
//!
//! What stays per-caller is only the x/`base_y` positioning loop, because home threads `env.sp` and
//! splits the loop across the `Grid`'s two-pass **cross-row** focused-last z-order (invariant #3 in
//! `ui/CLAUDE.md`) — which a lone detail row doesn't have. So `CardRow` deliberately owns spring
//! state + the leaf tile draws, and NEVER draws a whole row or applies an in-row focused-last pass
//! on a caller's behalf. It's decoupled from any focus globals / catalog: focus is a plain
//! `Option<usize>`, the item art is a [`Art`] the caller supplies.
use crate::ui::consts::*;
use crate::ui::theme;
use crate::ui::tile::{TileFacts, TileKind};
use crate::ui::widgets::{card, Art};
use crate::ui::{Painter, Rect, Spring};
use std::os::raw::c_char;

/// How many cells of one row can be animating their focus pop at once: every cell a row can show
/// (the cast row, the narrowest pitch, shows at most 10; `max_visible_cells` bounds it at 11) plus a
/// few landing off screen.
/// A held key walks a row at up to 80 cells a second, which leaves many cells landing at once; a
/// full pool first lets go of a cell that has scrolled off screen, so a visible cell is never set
/// down. Sized by `a_held_key_walk_sets_no_visible_cell_down` against a spring per cell.
pub(crate) const POP_CELLS: usize = 16;

/// Can cell `i` show on screen at this scroll, popped and glowing? Generous on purpose: a cell this
/// says is off screen is one whose pop may be set down unseen.
fn cell_on_screen(i: usize, scroll: f32, sty: &RowStyle) -> bool {
    let grow = sty.w * (sty.focus_scale - 1.0).max(0.0) * 0.5 + GLOW_PAD;
    let x = sty.margin_x + i as f32 * (sty.w + sty.gap) - scroll;
    crate::ui::on_axis(x - grow, sty.w + 2.0 * grow, SCR_W, 0.0)
}

/// The most cells of a row in `sty` that [`cell_on_screen`] can count at once, at any scroll.
fn max_visible_cells(sty: &RowStyle) -> usize {
    let grow = sty.w * (sty.focus_scale - 1.0).max(0.0) * 0.5 + GLOW_PAD;
    ((SCR_W + sty.w + 2.0 * grow) / (sty.w + sty.gap)).ceil() as usize + 1
}

/// The focus pops of a row's cells, kept only for the cells that are moving: a cell not held here
/// is at rest at `rest`. A row of any length animates every cell it focuses; the pool, not the
/// row, is bounded.
#[derive(Clone, Copy)]
struct Pops<const N: usize> {
    /// What an unfocused cell's spring rests at: 1 for a card's scale, 0 for a label's lift.
    rest: f32,
    /// `(cell, spring)`; a free slot is cell `-1` at rest.
    cells: [(i32, Spring); N],
}
type CellSprings = Pops<POP_CELLS>;
impl<const N: usize> Pops<N> {
    const fn new(rest: f32) -> Self {
        Self { rest, cells: [(-1, Spring::at(rest)); N] }
    }
    fn at(&self, i: usize) -> f32 {
        self.cells.iter().find(|(c, _)| *c == i as i32).map_or(self.rest, |(_, sp)| sp.pos)
    }
    fn at_rest(&self) -> bool {
        self.cells.iter().all(|(c, _)| *c < 0)
    }
    /// Step the focused cell toward `focused_at` and every other held cell toward `rest`, freeing a
    /// cell's slot the frame it lands. A newly focused cell takes a free slot; in a full pool it takes
    /// the slot of a cell `visible` says is off screen (the one nearest rest), whose pop then
    /// rests where nobody sees it — as an item that leaves a lazy list's composition comes back at rest.
    /// Only if every held cell is visible, which the pool is sized never to allow, is the visible cell
    /// nearest rest set down.
    /// Answers whether it had to set a visible cell down (never, for a pool sized as `POP_CELLS`).
    fn step(&mut self, focused: Option<usize>, visible: impl Fn(usize) -> bool, focused_at: f32, k: f32, dt: f32) -> bool {
        let rest = self.rest;
        let mut set_down_visible = false;
        if let Some(f) = focused.map(|f| f as i32) {
            if !self.cells.iter().any(|(c, _)| *c == f) {
                let slot = self.cells.iter().position(|(c, _)| *c < 0).unwrap_or_else(|| {
                    let off_rest = |sp: &Spring| (sp.pos - rest).abs() + (sp.vel * dt).abs();
                    let nearest_rest = |slots: &mut dyn Iterator<Item = usize>| {
                        slots.min_by(|&a, &b| off_rest(&self.cells[a].1).total_cmp(&off_rest(&self.cells[b].1)))
                    };
                    nearest_rest(&mut (0..N).filter(|&a| !visible(self.cells[a].0 as usize))).unwrap_or_else(|| {
                        set_down_visible = true;
                        nearest_rest(&mut (0..N)).expect("the pool has slots")
                    })
                });
                self.cells[slot] = (f, Spring::at(rest));
            }
        }
        for (cell, sp) in &mut self.cells {
            if *cell < 0 {
                continue;
            }
            let is_focused = focused == Some(*cell as usize);
            sp.step(if is_focused { focused_at } else { rest }, k, dt);
            if !is_focused && sp.land(rest, dt) {
                *cell = -1;
            }
        }
        set_down_visible
    }
}

/// A card row's motion + geometry. [`RowStyle::HOME`] is the single value both the home grid and the
/// detail Related row pass, so the two rows are indistinguishable in look and animation.
#[derive(Clone, Copy)]
pub(crate) struct RowStyle {
    pub w: f32,
    pub h: f32,
    pub gap: f32,
    pub margin_x: f32,
    pub radius: f32,
    pub focus_scale: f32,
    pub k_scale: f32,
    pub k_scroll: f32,
    /// Circular tiles (cast headshots, who's-watching avatars) vs rounded-rect posters. A circle is
    /// just a tile drawn at `radius = width/2`; the shared springs/scroll/ring are identical.
    pub circular: bool,
    /// **How much of the panel's RIGHT edge is spoken for by something that is not this row** —
    /// zero everywhere but the Library grid, whose A–Z rail stands in that band.
    ///
    /// It exists because a focused tile's label is deliberately WIDER than its tile
    /// ([`under_budget`] reserves two tiles and two gaps so a long title has somewhere to go) and
    /// was clamped against the PANEL. On every screen but one those two edges are the same line, so
    /// the shared rule quietly assumed it — and on the Library the last column's caption ran
    /// straight through the rail's letters and out to the panel edge. Photographed on the
    /// television 2026-09-05.
    ///
    /// A reserve from the physical edge, intersected with the shared safe area;
    /// [`RowStyle::with_right_reserve`] is how a screen declares one.
    pub right_reserve: f32,
}
impl RowStyle {
    /// This style with `r` px of the panel's right edge reserved — see [`RowStyle::right_reserve`].
    /// A `const fn` so a screen can name the result once, beside the constant it derives it from,
    /// rather than rebuilding it per frame.
    pub(crate) const fn with_right_reserve(self, r: f32) -> RowStyle {
        RowStyle {
            right_reserve: r,
            ..self
        }
    }

    /// The home shelf's portrait-poster row: 1.09 focus pop (matches `Home Screen.dc.html`), the big
    /// glow ring, animated scroll. The `ui::press` click dips a focused card from here back toward
    /// `scale(1.0)`, so the pop needs to be large enough for that press-in to read.
    pub(crate) const HOME: RowStyle = RowStyle {
        w: CARD_W,
        h: CARD_H,
        gap: GAP,
        margin_x: MARGIN_X,
        radius: theme::CARD_RING_RAD,
        focus_scale: 1.09,
        k_scale: K_SCALE,
        k_scroll: K_SCROLL,
        circular: false,
        right_reserve: 0.0,
    };
    /// **A shelf of EPISODES: landscape stills.** Same motion as HOME — the spring magnification,
    /// the scroll, the glow ring and the heading lift are all one vocabulary — and a different
    /// aspect, because an episode is not a poster.
    ///
    /// The detail page's episode strip is this row too, with a smaller pop
    /// (`screens::detail::episodes::STYLE`): the two are the same object on two screens, and a second
    /// 16:9 size would be the kind of near-miss nobody notices until they are side by side.
    ///
    /// The pop is HOME's 1.09 rather than a landscape-specific number: `slot - w * focus_scale` is
    /// 448 - 457.8, which is NEGATIVE — a popped still overlaps its neighbour's slot by ~10px, and
    /// that is correct here and not a bug. A card row draws the focused tile LAST, so it magnifies
    /// OVER its neighbours; the headroom rule quoted on `CAST` is a CIRCLE's rule, where the tile
    /// is drawn in place and an overlap would read as two objects colliding.
    pub(crate) const EPISODE: RowStyle = RowStyle {
        w: 420.0,
        h: 236.0,
        gap: 28.0,
        margin_x: MARGIN_X,
        radius: theme::CARD_RING_RAD,
        focus_scale: 1.09,
        k_scale: K_SCALE,
        k_scroll: K_SCROLL,
        circular: false,
        right_reserve: 0.0,
    };
    /// Detail "Cast & Crew": circular headshots, the tight strip ring. Same motion as HOME (spring
    /// magnification + scroll), so cast animates like the poster shelves.
    ///
    /// **1.13, not the original 1.06** — reported as too weak to read as a focus change at all
    /// (owner punch list). At `w`/`gap` = 190/40 (slot 230) a popped circle's diameter is
    /// `190 × 1.13` = 214.7px, still 15.3px short of the neighbouring slot's centre-to-centre pitch
    /// with air on both sides — raise this further only after re-checking that headroom (`slot −
    /// w × focus_scale` must stay positive). `detail::cast_label` derives its focused-label drop
    /// from this same field, so the two can never drift apart.
    pub(crate) const CAST: RowStyle = RowStyle {
        w: 190.0, // = detail CAST_D
        h: 190.0,
        gap: 40.0, // w+gap = 230 = detail CAST_SLOT (per-member pitch)
        margin_x: MARGIN_X,
        radius: 95.0, // = w/2 (circle); draw_* recomputes per-rect anyway when `circular`
        focus_scale: 1.13,
        k_scale: K_SCALE,
        k_scroll: K_SCROLL,
        circular: true,
        right_reserve: 0.0,
    };
    /// "Who's watching" profile pictures: big circular avatars with a clear pop. Centered by the
    /// caller (a short roster), so the scroll spring stays put unless the row overflows.
    ///
    /// The pop is much larger than the shelves' 1.09 **on purpose**: a poster shelf marks its focus
    /// against close, hard-edged neighbours, but a lone row of widely-spaced circles has no such
    /// reference and the same 9% read as "nothing is selected". 1.18 still leaves 28px between
    /// adjacent tiles at full pop (slot 292 − 264), and `profiles::NAME_DY` derives the name band's
    /// drop from this number so the label can never collide with the popped circle.
    pub(crate) const PROFILES: RowStyle = RowStyle {
        w: 220.0,
        h: 220.0,
        gap: 72.0,
        margin_x: MARGIN_X,
        radius: 110.0,
        focus_scale: 1.18,
        k_scale: K_SCALE,
        k_scroll: K_SCROLL,
        circular: true,
        right_reserve: 0.0,
    };
    /// ring focus scalar denominator — `(s-1)/ring_denom` maps scale∈[1, focus_scale] to [0, 1].
    #[inline]
    fn ring_denom(&self) -> f32 {
        self.focus_scale - 1.0
    }
    /// Corner radius for a tile of size `rect` at radius-scale `s`: half-width for a circle, else the
    /// style's fixed radius scaled with the focus pop.
    #[inline]
    pub(crate) fn tile_radius(&self, rect: Rect, s: f32) -> f32 {
        if self.circular {
            rect.w * 0.5
        } else {
            self.radius * s
        }
    }
}

/// Per-row animation state: the moving cells' focus pops ([`CellSprings`]) + the horizontal
/// scroll spring. `Copy` so a grid can build `vec![CardRow::new(); n]` and carry a surviving row
/// over by value.
#[derive(Clone, Copy)]
pub(crate) struct CardRow {
    /// The focus pop of every cell that is moving; any row length (a cast row is routinely 60
    /// names long, the crew at its far end).
    pops: CellSprings,
    /// Which cell holds focus (`-1` none).
    focus: i32,
    scroll_x: Spring,
    /// The rate the scroll keeps from a hold until it comes to rest, 0 otherwise. The gentle rate of
    /// a single press could not stop a scroll at a hold's speed: it would run past the focused card
    /// after the release.
    hold_rate: f32,
    lift: Spring,
    /// 0 collapsed / 1 expanded — how much of the focused label block this shelf is currently
    /// reserving. See [`label_band`]; the screens turn it into a row pitch.
    band: Spring,
    pub base_y: f32,
    /// **The row is where the pointer's sideways glide put it** ([`glide`](Self::glide)): `update`
    /// stops steering the scroll to the focused cell until [`unfree`](Self::unfree). A hand-off
    /// from the pointer: what it decides, `scroll_x`, is in the canon.
    free: bool,
}
impl CardRow {
    /// Motion read by placement/reveal is behavioral state for an owned, replayable screen.
    /// Destructure exhaustively so adding a field requires revisiting the census.
    pub(crate) fn write_motion(&self, c: &mut nj_machine::machine::Canon) {
        let Self { pops, focus, scroll_x, hold_rate: _, lift, band, base_y, free: _ } = self;
        c.seq(pops.cells.len());
        for (cell, spring) in &pops.cells { c.u32(*cell as u32).f32(spring.pos).f32(spring.vel); }
        for spring in [scroll_x, lift, band] { c.f32(spring.pos).f32(spring.vel); }
        c.u32(*focus as u32).f32(*base_y);
    }

    pub(crate) const fn new() -> Self {
        CardRow {
            pops: CellSprings::new(1.0),
            focus: -1,
            scroll_x: Spring::at(0.0),
            hold_rate: 0.0,
            lift: Spring::at(0.0),
            band: Spring::at(0.0),
            base_y: 0.0,
            free: false,
        }
    }
    /// Whether every spring sits bit-exactly at its target with no velocity and nothing holds
    /// focus. An unfocused [`update`](Self::update) of such a row writes back the same bits and
    /// reports nothing to the idle gate, so a caller may skip the call (Home does, per row). The one
    /// exception is a row that lost cells and rests past its new end: only `update` brings it back.
    pub(crate) fn at_exact_rest(&self) -> bool {
        let at = |sp: &Spring, rest: f32| sp.pos == rest && sp.vel == 0.0;
        self.focus == -1
            && self.pops.at_rest()
            && at(&self.lift, 0.0)
            && at(&self.band, 0.0)
    }
    /// Step the moving cells' pops ([`CellSprings`]: the focused cell toward `focus_scale`, the
    /// others back to 1.0; Home skips the call for a row at [`at_exact_rest`](Self::at_exact_rest), a
    /// fixed point of this method); then, ONLY when this row is focused, glide the
    /// scroll spring *minimally*: scroll just far enough that the focused cell (plus one gap of
    /// breathing room) sits fully inside the viewport, and not at all when it already does — no
    /// slot pinning, so entering a row never shuffles tiles that were already visible.
    /// `focused == None` freezes the scroll (a non-focused row holds its position — exactly the
    /// home shelf's behavior), short of the end of a row that lost cells.
    ///
    /// While a held key walks the row the scroll keeps up with the hold's own rate
    /// ([`hold::shelf_pace`](crate::ui::hold::shelf_pace)), so the acceleration sets the speed and not
    /// the scroll. Only the speed differs: the resting place is the same as a single press's.
    pub(crate) fn update(&mut self, n: usize, focused: Option<usize>, sty: &RowStyle, dt: f32) {
        self.focus = focused.map(|f| f as i32).unwrap_or(-1);
        let scroll = self.scroll_x.pos;
        let set_down = self.pops.step(focused, |i| cell_on_screen(i, scroll, sty), sty.focus_scale, sty.k_scale, dt);
        debug_assert!(!set_down, "every held pop is on screen: POP_CELLS is too small for this row style");
        match focused {
            Some(fc) => self.follow(n, fc, sty, dt),
            // A row whose content got shorter shows its end, not the empty space past it. An empty
            // row may be waiting for its content, and keeps its place for it.
            None if n > 0 && self.scroll_x.pos > Self::max_scroll(n, sty) => {
                self.scroll_x.jump(Self::max_scroll(n, sty));
            }
            None => {}
        }
        self.lift.step(
            heading_clearance(focused, sty, self.scroll_x.pos),
            sty.k_scale,
            dt,
        );
        // The label band opens only for the shelf that is actually showing a label block, and it
        // travels at the SCROLL rate rather than the pop's: it moves the column, so it has to
        // arrive with the scroll that is revealing the row, not with the tile that is growing.
        self.band
            .step(focused.is_some() as i32 as f32, sty.k_scroll, dt);
    }
    /// The scroll half of [`update`](Self::update), for a focus on cell `at` that its card does not
    /// hold: the label under an episode's still is a stop of its own ([`RowLifts`]), and the row
    /// follows it without popping the still.
    pub(crate) fn follow(&mut self, n: usize, at: usize, sty: &RowStyle, dt: f32) {
        if n > 0 && !self.free {
            let target = self.scroll_target(at, n, sty);
            let pace = crate::ui::hold::shelf_pace();
            self.hold_rate = self.hold_rate.max(crate::ui::hold::shelf_scroll_rate(pace));
            self.scroll_x.step(target, sty.k_scroll.max(self.hold_rate * self.hold_rate), dt);
            let resting = (self.scroll_x.pos - target).abs() < 0.1 && (self.scroll_x.vel * dt).abs() < 0.1;
            if pace == 0 && resting {
                self.hold_rate = 0.0;
            }
        }
    }
    /// **How far the row still has to scroll for `focused` to be where it will rest** — live
    /// scroll minus [`scroll_into_view`]'s target, so a tile's settled screen x is its live x plus
    /// this. `0` once the glide has landed, and `0` for a focus that needs no scroll at all.
    /// Derived from the spring and the focus, never stored, so it is not part of the row's
    /// replayable motion. A focused label hands it to [`place_label`] through
    /// [`TileLabel::settling`], so its alignment is judged where the tile is GOING.
    pub(crate) fn settle_lag(&self, n: usize, focused: usize, sty: &RowStyle) -> f32 {
        if n == 0 {
            return 0.0;
        }
        self.scroll_x.pos - self.scroll_target(focused, n, sty)
    }
    /// The scroll offset [`scroll_into_view`] wants for `focused` — what `update` steers the
    /// spring to and `settle_lag` measures the live offset against.
    fn scroll_target(&self, focused: usize, n: usize, sty: &RowStyle) -> f32 {
        let vw = SCR_W - 2.0 * sty.margin_x;
        scroll_into_view(self.scroll_x.pos, focused, n, sty.w, sty.gap, vw)
    }
    /// Cell `i`'s live focus-pop scale: its spring while it is moving, 1 at rest. Every cell of a
    /// row of any length crossfades its pop as focus steps past it — the entire focus treatment
    /// (pop, lifted shadow, ring) is derived from this number.
    #[inline]
    pub(crate) fn scale(&self, i: usize) -> f32 {
        self.pops.at(i)
    }
    #[inline]
    pub(crate) fn scroll_x(&self) -> f32 {
        self.scroll_x.pos
    }
    /// Read-only witness for the finite hero/grid device scene. A retained offset
    /// must have a stationary shelf spring while snap transforms its placement.
    pub(crate) fn scroll_velocity(&self) -> f32 { self.scroll_x.vel }

    /// **The pointer's sideways glide** (`InputKind::Pan`): move the row by `dx` px now, held to
    /// its `n` cells, and leave it there: the scroll stops following the focused cell until
    /// [`unfree`](Self::unfree). Moved directly, frame by frame, so a steady glide is a steady
    /// motion (a spring stepped toward each frame's target would trail it).
    pub(crate) fn glide(&mut self, dx: f32, n: usize, sty: &RowStyle) {
        self.scroll_x.jump((self.scroll_x.pos + dx).clamp(0.0, Self::max_scroll(n, sty)));
        self.hold_rate = 0.0;
        self.free = true;
    }
    /// The row follows its focused cell again (a key's move along it, a click on one of its cards).
    pub(crate) fn unfree(&mut self) {
        self.free = false;
    }
    /// Restore a saved viewport without animating from the constructor's origin. Clamp against
    /// current content because the row may have shrunk while its screen was covered or evicted.
    pub(crate) fn restore_scroll(&mut self, scroll: f32, n: usize, sty: &RowStyle) {
        self.scroll_x.jump(scroll.clamp(0.0, Self::max_scroll(n, sty)));
        self.hold_rate = 0.0;
    }
    /// The scroll at which the last of `n` cells stands at the right margin.
    fn max_scroll(n: usize, sty: &RowStyle) -> f32 {
        let viewport = SCR_W - 2.0 * sty.margin_x;
        (n as f32 * (sty.w + sty.gap) - sty.gap - viewport).max(0.0)
    }
    /// Which cell holds focus (`-1` none), as `update` last recorded it.
    #[inline]
    pub(crate) fn focus(&self) -> i32 {
        self.focus
    }
    /// How far this row's heading must rise, live — see [`heading_clearance`] for the rule and
    /// [`CardRow::update`] for the spring that holds it there.
    #[inline]
    pub(crate) fn lift(&self) -> f32 {
        self.lift.pos
    }
    /// This shelf's live label-band expansion, 0 collapsed → 1 focused. Feed it to [`under_band`];
    /// a screen wanting the SETTLED layout (a scroll target must be computed from that, never from
    /// the value mid-flight) calls `under_band` with a bare `0.0`/`1.0` instead.
    #[inline]
    pub(crate) fn band_expand(&self) -> f32 {
        self.band.pos
    }
    /// The band this shelf is reserving right now — [`under_band`] of [`CardRow::band_expand`].
    #[inline]
    pub(crate) fn under_band(&self) -> f32 {
        under_band(self.band.pos)
    }
    /// How much of the focused label block this shelf may show right now — [`band_reveal`] of
    /// [`CardRow::band_expand`]. Chain it onto the `TileLabel` with [`TileLabel::revealed`].
    #[inline]
    pub(crate) fn band_reveal(&self) -> f32 {
        band_reveal(self.band.pos)
    }
}

/// The focus lifts of the labels under a row's cards, for a row whose labels are focus stops of
/// their own (the episode strip). The same pool as the cards' pops, over the same cells.
#[derive(Clone, Copy)]
pub(crate) struct RowLifts(CellSprings);
impl RowLifts {
    pub(crate) const fn new() -> Self {
        Self(CellSprings::new(0.0))
    }
    /// Step the labels of `row` for this frame; `focused` is the cell whose LABEL holds focus.
    pub(crate) fn update(&mut self, row: &CardRow, focused: Option<usize>, sty: &RowStyle, dt: f32) {
        let scroll = row.scroll_x();
        let set_down = self.0.step(focused, |i| cell_on_screen(i, scroll, sty), 1.0, sty.k_scale, dt);
        debug_assert!(!set_down, "every held lift is on screen: POP_CELLS is too small for this row style");
    }
    pub(crate) fn lift(&self, i: usize) -> crate::ui::text_lift::TextLift {
        crate::ui::text_lift::TextLift::at(self.0.at(i))
    }
}

/// **The tile in a row whose drawn centre is nearest a screen x** — the shared rule for VERTICAL
/// focus movement between two rows that scroll independently.
///
/// Directional navigation follows where the user SEES a tile, not where it lives in the row's
/// array. Two shelves hold different horizontal scrolls, so carrying the index across
/// (`dst = src`) lands focus on a tile that can be most of a screen away from the one that was
/// focused — and the destination row then scrolls hard to reveal it, which reads as the page
/// lurching sideways for no reason the user can see. Pressing DOWN with a tile at the right of the
/// screen should land on the tile that is also at the right of the screen.
///
/// `x` is the SOURCE tile's centre ([`tile_centre_x`]); the four row parameters are the
/// DESTINATION's. Rounding to nearest is what makes UP↔DOWN↔UP spatially stable: both rows sit on
/// a uniform lattice, so the return trip rounds by the same fraction the outward trip did and lands
/// back where it started — unless the clamp moved it, which is the one case where the destination
/// genuinely has no tile under the cursor.
///
/// It is also what keeps the destination row STILL: [`scroll_into_view`] scrolls only for a tile
/// that would clip the viewport, and the tile nearest the source's centre is on screen whenever the
/// source was. Scrolling is then a consequence of the geometry rather than a thing to suppress.
///
/// Lifted out of the home grid's private `Grid::vert`, which has done this since that grid was
/// written and was the only screen that did. Every shelf-based screen shares it now.
pub(crate) fn column_near_x(
    x: f32,
    origin: f32,
    adv: f32,
    w: f32,
    scroll: f32,
    n: usize,
    from: usize,
) -> usize {
    if n == 0 || adv <= 0.0 {
        return 0;
    }
    // where the source centre falls on the destination's lattice, in tiles
    let t = (x - origin - w * 0.5 + scroll) / adv;
    let lo = t.floor();
    let (dlo, dhi) = (t - lo, lo + 1.0 - t);
    // **`from` is the tie-break, and it is what makes the round trip stable.** Two rows offset by
    // exactly half a tile put the cursor equidistant between two destination tiles, and ANY rule
    // that decides a tie by direction alone — round half up, half down, half to even — ratchets:
    // going out picks the right-hand tile, coming back picks the right-hand tile again, and
    // bouncing UP/DOWN walks focus along the row one tile per press while the user presses nothing
    // horizontal. Measured by `bouncing_between_two_rows_is_stable`, which failed
    // `[7, 8, 8, 9, 9, 10, 10, 11]` on a plain round-to-nearest. Keeping the index you already had
    // is the only tie-break that is symmetric under swapping the two rows, and it is also the
    // answer a viewer expects: an exact tie is not a reason to move sideways.
    let k = if (dlo - dhi).abs() < 1.0e-3 {
        let (a, b) = (lo, lo + 1.0);
        let f = from as f32;
        if (a - f).abs() <= (b - f).abs() {
            a
        } else {
            b
        }
    } else if dlo < dhi {
        lo
    } else {
        lo + 1.0
    };
    // `floor`-based rather than a cast: a cast truncates TOWARD ZERO, so a source tile left of the
    // destination row's origin rounded the wrong way before the clamp hid it.
    (k.max(0.0) as usize).min(n - 1)
}

/// Where tile `i` of a row is drawn, centre x. The other half of [`column_near_x`], so a caller
/// never spells the same lattice out twice with the chance of disagreeing about the half-tile.
#[inline]
pub(crate) fn tile_centre_x(i: usize, origin: f32, adv: f32, w: f32, scroll: f32) -> f32 {
    origin + i as f32 * adv - scroll + w * 0.5
}

/// The SETTLED rect of tile `i` — the one formula [`strip`] draws by and `ui::geom::Shelf::place`
/// answers with (spec §7.1: draw calls place). The focus pop is applied on top by the caller
/// (`Rect::scaled` by the cell's spring), never here.
#[inline]
pub(crate) fn tile_rect(i: usize, origin: f32, pitch: f32, scroll: f32, row_y: f32, size: (f32, f32)) -> Rect {
    Rect::new(origin + i as f32 * pitch - scroll, row_y, size.0, size.1)
}

/// THE clamp-into-view core every scroller shares — uniform slots ([`scroll_into_view`]),
/// variable-width season tabs, and the home grid's vertical spring: the nearest scroll in
/// `[0, max]` at which the target band is fully revealed. `lo`/`hi` are the scrolls where the
/// item's trailing/leading edge (plus breathing room) just fits; `cur` already inside ⇒ returned
/// unchanged (no pinning).
pub(crate) fn reveal(cur: f32, lo: f32, hi: f32, max: f32) -> f32 {
    cur.clamp(lo.min(hi), hi).clamp(0.0, max)
}

/// The minimal scroll-into-view rule for uniform-slot strips (home shelves, detail
/// Related/Cast/episodes, the profiles roster): scroll only when the focused item — padded by one
/// `gap` of breathing room (which also covers the focus pop) — would clip the viewport `vw`,
/// clamped to the content range so short rows never over-scroll. (Season tabs and the vertical
/// grid have non-uniform geometry and feed their own edges straight into [`reveal`].)
pub(crate) fn scroll_into_view(cur: f32, fc: usize, n: usize, w: f32, gap: f32, vw: f32) -> f32 {
    let slot = w + gap;
    let max_sx = (n as f32 * slot - gap - vw).max(0.0);
    let lo = fc as f32 * slot + w + gap - vw; // right edge (+gap) on screen
    let hi = fc as f32 * slot - gap; // left edge (−gap) on screen
    reveal(cur, lo, hi, max_sx)
}

/// **The FULL height a `sty` heading ever rises by** — half the focus pop's growth, which is what a
/// tile magnified about its own centre lifts its top edge by.
///
/// [`heading_clearance`] is this number tapered by a proximity ramp, so it is the CEILING of that
/// function and never a value it merely happens to reach. It is named and public because a screen
/// has to RESERVE room for it: the home grid's vertical reveal bounds the scroll so a raised
/// heading cannot SETTLE inside the shared top band ([`crate::screens::home`]'s `row_reveal_band` — a
/// row travelling to that destination still crosses the band, under chrome drawn after it, exactly
/// as its cards do), and it can only do that arithmetic if the lift is a fact it can ask for rather
/// than one that lives inside a draw. Written out by hand at the call site it would be the same three terms in two
/// places, and a change to `focus_scale` would move the drawn heading while leaving the layout that
/// makes room for it behind.
#[inline]
pub(crate) fn heading_lift_max(sty: &RowStyle) -> f32 {
    sty.h * (sty.focus_scale - 1.0) * 0.5
}

/// How far a row's heading must rise to stay clear of the focused tile — the ONE rule home hub
/// titles and the detail strip headings ("Related", "Cast & Crew") share. A popped tile's focus
/// glow spills past its top edge and washes over the heading above it, but only while that tile is
/// near the row's left edge (under the heading), so this is the FULL pop height tapered by a
/// proximity ramp. The first TWO slots need the whole clearance — a heading plus the glow's spill
/// reaches past slot 1, and a partial lift there let the glow climb into the title's descender
/// line; the ramp tapers from slot 2 out.
///
/// It is a **destination, not a readout**: the height comes from the style's `focus_scale`, never
/// from a live scale spring. Multiplying by the pop's current magnitude tied the heading to the
/// magnification, so it rode every selection change down and back up — and worse, the frame focus
/// moved the incoming cell's spring was still at rest, so the heading dropped its whole lift in
/// one frame and sprang back. [`CardRow`] holds the result on its own spring, so the heading
/// simply STAYS up for as long as something is under it and settles once when nothing is.
pub(crate) fn heading_clearance(focused: Option<usize>, sty: &RowStyle, scroll: f32) -> f32 {
    let Some(c) = focused else {
        return 0.0;
    };
    let x = sty.margin_x + c as f32 * (sty.w + sty.gap) - scroll;
    let near = ((sty.margin_x + sty.w * 2.5 + sty.gap - x) / sty.w).clamp(0.0, 1.0);
    heading_lift_max(sty) * near
}
// ---- the shelf HEADING, shared by every screen that draws a shelf --------------------------
//
// It lived in `home.rs` as a private pair for as long as Home was the only screen with shelves.
// The Library grew its own on 2026-09-05 (the server owner's `Library Recommended` rows), and a
// second copy would have drifted on exactly the details that make a heading readable: which run is
// the title's rung, how far the annotation sits from it, and which ink names a source.
/// The gap either side of the heading's separator dot.
pub(crate) const HEADING_SOURCE_PAD: f32 = theme::space::XS;


/// The shelf heading, flowed left→right from the heading origin: the hub's title, and — only when
/// the row came from ANOTHER server — a quiet `· handle` naming that source ("Recently Added in
/// Film Club · friend").
///
/// **With an empty source the annotation is ABSENT, not empty**: no gap, no dot, no second run, no
/// draw call. That is the design's "with one source, none of this is drawn" implemented as absence
/// rather than as a branch that draws nothing visible — so the ANNOTATION costs a single-server
/// library nothing at all, in geometry, in draw calls and in ink.
///
/// The heading is NOT unchanged overall, and the difference is deliberate: its ink moved from
/// `TEXT_PRIMARY` (`#f7fafc`) to `TEXT_HEADING` (`#ebf0f7`) in the same pass. Every shelf heading on
/// Home is ~4% darker as a result, today, with no source string anywhere. That is a harmonization,
/// not a side effect — `TEXT_HEADING` is the shared section-heading ink that `detail.rs` and
/// `person.rs` already use, and Home was the one screen still inking its headings as body text.
///
/// Two runs and not one string because they are two SIZES, two weights and three inks, and
/// `Painter::text` can express exactly one of each per call (`theme::TEXT_SEPARATOR`'s doc: a dot
/// baked into a joined string is one run at one colour by construction). They are BASELINE-aligned
/// via `text::baseline_y` — a `BODY` run top-aligned against a `HEADLINE` one reads as a
/// superscript.
///
/// `run(text, dx, sz, bold, ink) -> advance` is the seam: the draw passes a closure that paints and
/// returns `Painter::text`'s advance, the host tests pass one that measures. The drawn flow and the
/// graded one are therefore ONE expression, not `dotted_run`/`dotted_run_w`'s two that have to be
/// kept agreeing. Returns the total advance.
///
/// The flow is PURE — it takes no font metric, which is also why the host suite can drive it: the
/// per-run baseline drop is resolved in [`draw_heading`], from the very `sz`/`bold` handed out here.
///
/// Not `ui::fit::two_runs`: the runs are a sequential server-text flow, each placed after the last,
/// not a primary/secondary pair competing for one span.
pub(crate) fn heading_flow(
    title: &str,
    source: &str,
    mut run: impl FnMut(&str, f32, std::os::raw::c_int, std::os::raw::c_int, [f32; 4]) -> f32,
) -> f32 {
    let mut dx = run(title, 0.0, theme::size::HEADLINE, 1, theme::TEXT_HEADING);
    if source.is_empty() {
        return dx; // one source: the heading is the title and nothing else
    }
    dx += HEADING_SOURCE_PAD;
    dx += run("\u{b7}", dx, theme::size::BODY, 0, theme::TEXT_SEPARATOR);
    dx += HEADING_SOURCE_PAD;
    dx += run(source, dx, theme::size::BODY, 0, theme::TEXT_TERTIARY);
    dx
}

/// Draw [`heading_flow`] with its title's cap top at `(x, y)`. Every run rides the painter handed
/// in, so the snap fade and the row's heading `lift` move the whole heading together — an
/// annotation that detached from its title mid-scroll would read as two objects.
///
/// Each run drops onto the TITLE's baseline (`text::baseline_y`, a no-op for the title itself,
/// which is measured against its own tokens): the annotation is a rung down, and top-aligning a
/// `BODY` run against a `HEADLINE` one would read as a superscript. That one line is the only part
/// of this heading the host suite cannot grade — it opens no SDL_ttf, so there are no cap bands to
/// measure (the same boundary `widgets`' anchor table works within); what the tests DO pin is the
/// tokens it resolves from.
pub(crate) fn draw_heading(
    p: Painter,
    title: &str,
    source: &str,
    x: f32,
    y: f32,
    max_w: f32,
    measure: &dyn nj_machine::machine::Measure,
) {
    bounded_heading_flow(title, source, max_w, measure, |s, dx, sz, bold, ink| {
        // the CString must outlive the draw call, not the closure (`ui/CLAUDE.md`'s first gotcha)
        match std::ffi::CString::new(s) {
            Ok(cs) => p.text(
                cs.as_ptr(),
                x + dx,
                nj_gfx::text::baseline_y(sz, bold, theme::size::HEADLINE, 1, y),
                sz,
                ink,
                0,
                bold,
            ),
            Err(_) => 0.0,
        }
    });
}

/// [`heading_flow`] against a right boundary: the one elision rule every shelf heading shares,
/// [`draw_heading`]'s. `run` receives each run already elided and
/// returns its advance, so the measured and the drawn flow stay one expression.
///
/// **`max_w` is a RIGHT BOUNDARY, and a run that would cross it is elided rather than clipped** —
/// through `text::elide`, the single truncation impl in the app, so a bounded heading reads like
/// every other bounded string here. It exists because the Library's A–Z rail occupies the right
/// of the content region: a heading drawn to the panel edge runs UNDER the letters, which looks
/// broken and is not something the rail can fix from its own side. Every other caller passes
/// `INFINITY` and pays nothing — the elide is skipped outright, so the memoised binary search is
/// never entered for a heading nobody bounded.
pub(crate) fn bounded_heading_flow(
    title: &str,
    source: &str,
    max_w: f32,
    measure: &dyn nj_machine::machine::Measure,
    mut run: impl FnMut(&str, f32, std::os::raw::c_int, std::os::raw::c_int, [f32; 4]) -> f32,
) -> f32 {
    heading_flow(title, source, |s, dx, sz, bold, ink| {
        let room = max_w - dx;
        if max_w.is_finite() && room < MIN_HEADING_RUN {
            return 0.0; // no room left for this run at all — drop it rather than draw a stub
        }
        if max_w.is_finite() {
            let owned =
                nj_gfx::text::elide_by(s, room, false, |t| measure.width_str(t, sz, bold != 0));
            run(&owned, dx, sz, bold, ink)
        } else {
            run(s, dx, sz, bold, ink)
        }
    })
}

/// The narrowest run [`draw_heading`] will draw against a bound. Below it an elide has nothing left
/// but its own ellipsis, and a heading ending in a bare `…` beside another bare `…` reads as
/// damage rather than as truncation.
const MIN_HEADING_RUN: f32 = 48.0;


/// Conservative paint bounds for a complete card, including its shadow and focused label.
/// The label anchors to the unscaled bottom even during a press, just as `draw_focused` does.
/// `pad` is inflated uniformly by both the shadow's blur AND its downward offset (rather than only
/// the bottom edge) — the same conservative, symmetric inflation `Painter::tex_carded`'s own quad
/// uses, so a shared bound can stay one `inset` call.
fn tile_paint_bounds(rect: Rect, scale: f32, labelled: bool) -> Rect {
    let pad = theme::CARD_SHADOW_BLUR + theme::CARD_SHADOW_DY + 1.0;
    let mut bounds = rect.inset(-pad);
    if labelled {
        let label_bottom = rect.y + rect.h * 0.5 + rect.h / scale * 0.5 + UNDER_LABEL_H;
        bounds.h = bounds.h.max(label_bottom - bounds.y);
    }
    bounds
}

/// Reject a whole card before preparing artwork or fitting overlay text. The blur source is a
/// crop of the page; its primitive-level rejection comes too late to avoid that CPU work.
pub(crate) fn paint_visible(p: Painter, rect: Rect, scale: f32, labelled: bool) -> bool {
    // Recording follows the buffered composition's text queries, including its offscreen rows.
    if p.is_recording() { return true; }
    let mut bounds = tile_paint_bounds(rect, scale, labelled || always_titles());
    bounds.x += p.dx();
    bounds.y += p.dy();
    let visible = bounds.intersect(Rect::FULL);
    visible.w > 0.0 && visible.h > 0.0
        && (crate::ui::frame::backdrop::discovering()
            || !nj_gfx::gfx::culled(bounds.x, bounds.y, bounds.w, bounds.h))
}

/// A non-focused cell body: the art tile + an optional resume bar. `rect` is the caller's
/// already-scaled rect; `s` scales the corner radius. (The home grid's non-focused cell, verbatim.)
pub(crate) fn draw_tile(
    p: Painter,
    art: Art,
    rect: Rect,
    s: f32,
    sty: &RowStyle,
    resume: Option<f32>,
) {
    let rad = sty.tile_radius(rect, s);
    // every tile carries a resting shadow + 1px perimeter stroke, both FOLDED into card()'s single
    // composite pass; a near-neighbour mid-pop (s slightly >1) lifts smoothly toward the focused
    // shadow via `f`.
    let f = ((s - 1.0) / sty.ring_denom()).clamp(0.0, 1.0);
    // `card` takes the RESTING rect and the scale, not the popped rect: whatever it sets from the
    // tile's size (a collection tile's name) must not re-layout on every frame of a pop.
    card(p, rect.scaled(1.0 / s), art, rad, true, s, f);
    if let Some(frac) = resume {
        resume_bar(p, rect, frac, rad);
    }
}

/// The metadata block under a FOCUSED tile: a centred title, optionally a second caption line
/// ("S1 • E8", a year, a character name), optionally led by the Continue-Watching play glyph. Only
/// the focused tile carries it, so a row builds exactly one of these per frame.
///
/// It is a type rather than three parameters because the block's height is a fact the SCREEN needs:
/// every shelf must reserve room for it in its own flow, and `reveal`/`scroll_into_view` only keep
/// air under the block a screen *declares*. Before this, five call sites hand-authored that number
/// from constants they could not see — [`TileLabel::height`] is the answer they were restating.
pub(crate) struct TileLabel {
    pub title: Option<std::ffi::CString>,
    pub caption: Option<std::ffi::CString>,
    /// lead the title with the amber play triangle (Continue Watching's tile has no play disc)
    pub glyph: bool,
    /// **How much of this block is on screen, 0..1** — [`band_reveal`] of the row's label band.
    /// 1 for every caller whose band does not animate (the Library grid, the profile picker, the
    /// detail Related shelf), which is why `Default` gives it that.
    pub reveal: f32,
    /// **How far the tile's row still has to scroll before this tile rests** (see
    /// [`CardRow::settle_lag`]); `0` for a tile that is not mid-glide. [`place_label`] judges the
    /// block's alignment and width at the tile's SETTLED screen position, so a glide does not
    /// re-decide them on every frame.
    pub settle_lag: f32,
}

/// **Hand-written, not derived, for one field**: `reveal` defaults to 1 (fully on screen), where a
/// derive would give 0 and every tile in the app whose band does not animate would draw no label at
/// all. The three text fields keep the derive's answer.
impl Default for TileLabel {
    fn default() -> Self {
        TileLabel {
            title: None,
            caption: None,
            glyph: false,
            reveal: 1.0,
            settle_lag: 0.0,
        }
    }
}

impl TileLabel {
    /// **The block is the label BAND's content, so it may not be on screen before the room for it
    /// is.** Chain this off a shelf's [`CardRow::band_reveal`]; see that function for the geometry
    /// the curve is solved from.
    pub(crate) fn revealed(mut self, a: f32) -> Self {
        self.reveal = a;
        self
    }
    /// Chain this off a shelf's [`CardRow::settle_lag`]: the label is placed for where the tile
    /// will REST, and only translates with it on the way there.
    pub(crate) fn settling(mut self, lag: f32) -> Self {
        self.settle_lag = lag;
        self
    }
    /// Title only — the plain poster shelf.
    pub(crate) fn title(t: &str) -> Self {
        TileLabel {
            title: std::ffi::CString::new(t).ok(),
            ..Default::default()
        }
    }
    /// Title + a caption line; an empty caption is simply absent (never a blank row).
    pub(crate) fn titled(t: &str, caption: &str) -> Self {
        TileLabel {
            caption: std::ffi::CString::new(caption)
                .ok()
                .filter(|_| !caption.is_empty()),
            ..Self::title(t)
        }
    }
    /// Title led by the amber play triangle — Continue Watching's focused primary line.
    pub(crate) fn played(t: &str) -> Self {
        TileLabel {
            glyph: true,
            ..Self::title(t)
        }
    }
    /// THE height a screen must reserve under the poster row for this block. Derived from the same
    /// constants [`draw_focused`] lays it out with, so a screen's declared band and the block on
    /// screen cannot drift. The title is always exactly one line now — a title too wide for its
    /// budget marquees in place rather than growing the block, so this no longer varies with the
    /// row style at all.
    pub(crate) fn height(caption: bool) -> f32 {
        UNDER_DROP
            + UNDER_LINE_H
            + if caption {
                UNDER_LINE_GAP + UNDER_CAPTION_H
            } else {
                0.0
            }
    }
    /// [`TileLabel::height`] for a block that has whatever THIS one has.
    fn own_height(&self) -> f32 {
        Self::height(self.caption.is_some())
    }
}

/// The focused cell body — the caller draws this LAST for its z-order: the art tile, the big glow
/// ring, an optional resume bar, then its [`TileLabel`]. (The home grid's focused-last cell.)
///
/// **`s` IS THE SCALE `rect` WAS BUILT FROM — pop AND press, not the pop alone.** It is not a
/// second, decorative knob: this function divides by it twice, and both readings are wrong the
/// moment the two disagree. `f = (s - 1) / ring_denom` is the drop-shadow and perimeter sheen, so
/// a press that reaches the rect but not `s` leaves the tile wearing a full focus shadow while it
/// shrinks — the click reads as a jitter instead of the tile pressing INTO the page. And `ty`
/// anchors the label block to the UNSCALED card bottom as `rect.h / s`, which is the resting
/// height only while `s` is the whole scale, so the same mismatch slides the caption up and back
/// on every click, against the design's "a pop/press never moves it". Every caller in the app
/// passes the press-inclusive scale (Home, the Library's shelves AND its grid, Search, Detail's
/// Related, Person, the profile picker); the grid was the one exception, for the length of
/// phase 8, and the grids' `poster_grid::CardPops::scale` is one scale for both since.
pub(crate) fn draw_focused(
    p: Painter,
    art: Art,
    rect: Rect,
    s: f32,
    sty: &RowStyle,
    resume: Option<f32>,
    label: &TileLabel,
    measure: &dyn nj_machine::machine::Measure,
) {
    let rad = sty.tile_radius(rect, s);
    // Home Screen focus treatment: soft drop-shadow + 1px perimeter sheen, both FOLDED into card()'s
    // single composite pass and ramped in with the pop `f` (the same 0→1 pop scalar the ring used).
    let f = ((s - 1.0) / sty.ring_denom()).clamp(0.0, 1.0);
    // `card` takes the RESTING rect and the scale, not the popped rect: whatever it sets from the
    // tile's size (a collection tile's name) must not re-layout on every frame of a pop.
    card(p, rect.scaled(1.0 / s), art, rad, true, s, f);
    if let Some(frac) = resume {
        resume_bar(p, rect, frac, rad);
    }
    // The label block anchors to the UNSCALED card bottom (rect is scaled about its center, so
    // base bottom = cy + (h/s)/2). In the mock the label is normal-flow BELOW the transformed
    // poster — a pop/press never moves it; the pop eats the poster→label gap instead of shoving
    // the label into the next shelf's title.
    let ty = rect.y + rect.h * 0.5 + (rect.h / s) * 0.5 + UNDER_DROP;
    // …and the block itself rides the band's reveal. The card, its ring and its resume bar do NOT:
    // they are the tile, which is on screen either way; this alpha is only about whether the room
    // under it has opened yet ([`CardRow::band_reveal`]).
    if label.reveal <= 0.0 {
        return;
    }
    let p = p.alpha(label.reveal);
    draw_label_block(p, rect, sty, label, ty, measure);
}

/// THE one-row strip loop: draw a whole horizontal shelf, non-focused tiles first (off-axis
/// culled) and the focused tile LAST for its z-order — the in-row focused-last rule, which is all
/// a lone strip needs (home's `Grid` keeps its own CROSS-row pass, which this deliberately does
/// not try to own).
///
/// This is the loop the detail page's Related and Cast rows and the person page's Movies/Shows
/// shelves all run; it lives here rather than in a screen so the culling discipline travels with
/// it. **Only tiles that pass `on_axis` are drawn, and therefore only they call `resolve_tex_wh_on`** —
/// the 64-slot poster LRU must never see an off-screen request, which is exactly what a
/// hand-rolled per-screen copy of this loop keeps getting wrong.
///
/// The caller supplies the per-index content as closures: `art` the tile's [`Art`], `resume` its
/// amber progress fraction (`None` = not in progress), `label` the FOCUSED tile's [`TileLabel`]
/// (`TileLabel::default()` for a row that captions every tile through `extra` instead), and `extra`
/// any per-tile caption drawn for EVERY tile (cast names/roles). `label` is invoked for the focused
/// index, and for every drawn index while every poster is captioned ([`always_titles`]): an
/// unfocused tile's [`resting_title`] is its title. `axis_span` widens the cull band where captions should survive slightly off-screen.
#[allow(clippy::too_many_arguments)]
pub(crate) fn strip<'a>(
    p: Painter,
    row: &CardRow,
    n: usize,
    focus_col: std::os::raw::c_int,
    row_y: f32,
    size: (f32, f32),
    pitch: f32,
    sty: &RowStyle,
    axis_span: f32,
    art: impl Fn(usize) -> Art<'a>,
    resume: impl Fn(usize) -> Option<f32>,
    label: impl Fn(usize) -> TileLabel,
    extra: impl Fn(Painter, usize, f32, bool),
    measure: &dyn nj_machine::machine::Measure,
) {
    let sx = row.scroll_x();
    let pr = p.translate(-sx, 0.0);
    for i in 0..n {
        if i as std::os::raw::c_int == focus_col {
            continue; // focused tile drawn last
        }
        // `tile_rect` in the row's own (unscrolled) space: `pr` carries the scroll
        let x = tile_rect(i, sty.margin_x, pitch, 0.0, row_y, size).x;
        if !crate::ui::on_axis(x - sx, size.0, axis_span, 0.0) {
            continue;
        }
        let s = row.scale(i);
        let rect = tile_rect(i, sty.margin_x, pitch, 0.0, row_y, size).scaled(s);
        draw_tile(pr, art(i), rect, s, sty, resume(i));
        if always_titles() {
            if let Some(t) = label(i).title {
                resting_title(pr, rect, s, sty, &t.to_string_lossy(), measure);
            }
        }
        extra(pr, i, x, false);
    }
    if focus_col >= 0 && (focus_col as usize) < n {
        let i = focus_col as usize;
        let x = tile_rect(i, sty.margin_x, pitch, 0.0, row_y, size).x;
        // fold the ui::press click dip into the focused tile's scale (1.0 when idle) — same as home
        let s = row.scale(i) * crate::ui::press::scale();
        let rect = tile_rect(i, sty.margin_x, pitch, 0.0, row_y, size).scaled(s);
        draw_focused(
            pr,
            art(i),
            rect,
            s,
            sty,
            resume(i),
            &label(i).revealed(row.band_reveal()).settling(row.settle_lag(n, i, sty)),
            measure,
        );
        extra(pr, i, x, true);
    }
}

/// **The one trailing FACT under a focused tile** — the caption rung, for every poster shelf in the
/// app and for the Library grid.
///
/// It was `home.rs`'s, private, in two halves (`focused_caption` and `cw_caption`), and the Library
/// simply had neither: its shelves passed a bare title, so every focused poster there reserved a
/// two-rung block and drew one rung into it. The owner reported that as ragged rows
/// (2026-09-05, "some rows have only one text label without detail label"), and the fix is the one
/// this system asks for — share the rule, not shrink the box: `ROW_PITCH` reserves
/// [`UNDER_LABEL_H`] for every shelf on both screens, so shrinking per shelf would make two rows of
/// the same object different heights and leave the Library's grid disagreeing with the shelves
/// above it.
///
/// **`is_continue` is the SHELF's fact, not the item's.** A deck says how much is left because that
/// is what you came for; everywhere else the item identifies itself.
///
/// **The year is the fallback for ANY kind, which is the one behaviour change in the promotion.**
/// Home's version restricted it to `kind == 0`, so a SHOW poster — the whole of a TV library's
/// "Recently Added" — captioned nothing on either screen. The Library's own grid has always
/// captioned a show with its year, so this makes the two agree rather than inventing a rule: on
/// one screen, one object, one answer.
///
/// `None` is still possible and still means one rung: an item the server dated to nothing at all.
/// A grid poster card's label, for every kind but the episode each grid words its own way: a
/// season names its show, and anything else is its title over its [`focused_caption`]. The
/// Library grid and the Collection page share it, so one item reads the same on both.
pub(crate) fn poster_label(item: &TileFacts<'_>) -> TileLabel {
    if item.kind == TileKind::Season && !item.show_title.is_empty() {
        return TileLabel::titled(item.title, item.show_title);
    }
    let mut label = TileLabel::title(item.title);
    label.caption = focused_caption(item, false);
    label
}

pub(crate) fn focused_caption(m: &TileFacts<'_>, is_continue: bool) -> Option<std::ffi::CString> {
    if is_continue {
        return cw_caption(m);
    }
    let s = if m.kind == TileKind::Collection {
        // A collection is its size, never a year: the members span several, and PMS sends none.
        crate::ui::fmt::item_count(m.child_count)
    } else if m.kind == TileKind::Episode && m.ep_index > 0 {
        if m.season_index > 0 {
            nj_platform::i18n::msg::widgets_card_season_episode(m.ep_index as i64, m.season_index as i64)
        } else {
            nj_platform::i18n::msg::widgets_card_episode(m.ep_index as i64)
        }
    } else if m.year > 0 {
        m.year.to_string()
    } else {
        return None;
    };
    std::ffi::CString::new(s).ok()
}

/// Continue Watching's focused state line: a numbered episode reads "S2 · E5 · 8 min left"
/// (or "S2 · E5 · New episode" without a resume point). The poster identifies the show, and
/// the title above names the episode. Unnumbered episodes retain the show-name fallback;
/// a resumed movie shows its remaining time alone. The existing label band stays two lines.
///
/// "In progress" is `PmsMovie::resume_frac` — THE resume rule, which the caller applies when it
/// fills [`TileFacts::resume`], and the same call `Grid::draw` makes for the BAR in the pass that
/// asks for this caption. A hand-written
/// `resume_ms > 0 && dur_ns > 0` here dropped that rule's end-guard, so a finished item whose
/// server never cleared `viewOffset` drew NO bar (`resume_frac`'s answer) under a caption still
/// promising "1 min left" — `fmt::time_left` floors at a minute, so it could not even read zero.
/// One item, described two ways in one draw. Whether that tile also wore the watched TICK is a
/// separate question with a separate answer: `widgets::poster_mark` reads `PmsMovie::watched`, so
/// a stale past-end `viewOffset` on an item the server has not marked watched drew no mark at all.
fn cw_caption(m: &TileFacts<'_>) -> Option<std::ffi::CString> {
    let is_episode = m.kind == TileKind::Episode;
    let address = (is_episode && m.ep_index > 0)
        .then(|| crate::ui::fmt::episode_address(i64::from(m.season_index), i64::from(m.ep_index)));
    let s = if let Some(resume) = m.resume {
        let left = crate::ui::fmt::time_left(resume.left_ms);
        match address {
            Some(a) => format!("{a} · {left}"),
            None if is_episode && !m.show_title.is_empty() => format!("{} · {left}", m.show_title),
            None => left,
        }
    } else if is_episode {
        let new = nj_platform::i18n::msg::widgets_card_new_episode();
        match address {
            Some(a) => format!("{a} · {new}"),
            None if m.show_title.is_empty() => new.to_string(),
            None => nj_platform::i18n::msg::widgets_card_show_new_episode(m.show_title),
        }
    } else {
        return None;
    };
    std::ffi::CString::new(s).ok()
}

// The under-tile metadata block's four metrics — the ONLY authority on its geometry, which
// [`TileLabel::height`] hands back to the screens that must reserve room for it.
/// poster bottom → the title block's first line.
const UNDER_DROP: f32 = 30.0;
/// one title line's pitch (`Person Screen.dc.html`'s `line-height: 30px`).
const UNDER_LINE_H: f32 = 30.0;
/// title block → caption (the mock's `margin-top: 4px`).
const UNDER_LINE_GAP: f32 = 4.0;
/// the caption's own line box. `UNDER_DROP + UNDER_LINE_H + UNDER_LINE_GAP + this` = 92, which is
/// exactly the band `detail.rs` hand-authored for its one-line-title-plus-role cast tiles — the
/// coincidence that confirms the decomposition.
const UNDER_CAPTION_H: f32 = 28.0;
/// The focused label block's total height with a caption line (item 11) — the same 92 the doc
/// comment above derives, exposed so a SCREEN's row pitch can be built from the one number that
/// also drives [`TileLabel::height`], instead of a screen re-deriving or (worse) hand-copying it.
/// `consts::UNDER_LABEL_AIR` is this constant's other half: the two together are what unifies
/// Home's and Library's row spacing.
pub(crate) const UNDER_LABEL_H: f32 = UNDER_DROP + UNDER_LINE_H + UNDER_LINE_GAP + UNDER_CAPTION_H;

/// **What an UNFOCUSED shelf reserves where the focused one reserves [`UNDER_LABEL_H`]** — the
/// collapsed half of the band, and the reason it is a subtraction rather than a taste number.
/// This is the value with Settings → Show titles OFF; live geometry reads [`band_collapsed`].
///
/// A shelf's label block only exists while that shelf holds focus. Reserving all 92px of it on
/// every shelf all the time — which is what `consts::ROW_PITCH` did until 2026-09-05 — spends most
/// of a 1080 panel's vertical budget on emptiness: on a three-shelf screen it is 184px of nothing,
/// two thirds of a poster. The owner reported it as "the gap from the previous shelf feels a bit
/// too large".
///
/// So the band OPENS on focus and closes again behind it ([`CardRow::under_band`]), and what stays
/// behind is the only thing an unfocused shelf actually owes its neighbour: the air between a
/// poster's bottom edge and the next section's heading. That distance is a REGION gap in the design
/// system's own vocabulary — one titled block of content to the next — so it is `space::LG`, and
/// this constant is whatever is left of it once `consts::UNDER_LABEL_AIR` (already inside the pitch,
/// below the block) is taken out. Authoring the 18 directly would be a number nobody could check;
/// authoring the rung makes the claim falsifiable, and the test beside it does.
pub(crate) const LABEL_BAND_COLLAPSED: f32 =
    crate::ui::theme::space::LG - crate::ui::consts::UNDER_LABEL_AIR;

// ---- Titles under every poster (Settings → Show titles) ----------------------------------------
//
// Off, only the focused tile is captioned and only its shelf opens the label band (above). On,
// every tile carries its title, so every shelf holds the band open all the time — nothing below a
// shelf moves when focus walks onto it — and each title keeps to its own card: the budget is the
// card less [`RESTING_TITLE_PAD`] a side, and a focused title that still overflows it marquees
// inside that width rather than reaching into its neighbours (see [`under_budget`]).

static ALWAYS_TITLES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(test)]
thread_local! {
    /// Tests run on parallel threads; the switch is per test thread there, so one test turning it
    /// on cannot move another test's geometry.
    static ALWAYS_TITLES_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Is every poster captioned (Settings → Show titles)? The app sets it from the session once per
/// frame ([`set_always_titles`]); this layer cannot read the session itself.
#[inline]
pub(crate) fn always_titles() -> bool {
    #[cfg(test)]
    {
        ALWAYS_TITLES_TEST.with(|c| c.get())
    }
    #[cfg(not(test))]
    {
        ALWAYS_TITLES.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Apply the Show titles preference. Returns whether it changed, so the caller can ask for a frame.
pub(crate) fn set_always_titles(on: bool) -> bool {
    #[cfg(test)]
    {
        ALWAYS_TITLES_TEST.with(|c| c.replace(on)) != on
    }
    #[cfg(not(test))]
    {
        ALWAYS_TITLES.swap(on, std::sync::atomic::Ordering::Relaxed) != on
    }
}

/// Air kept clear on each side of a title inside its own card's width when every poster is
/// captioned, so two neighbouring titles never run into each other: with the 30px gap between
/// cards, two titles are at least `gap + 2 × this` apart.
pub(crate) const RESTING_TITLE_PAD: f32 = theme::space::XS;

/// The band an UNFOCUSED shelf reserves: [`LABEL_BAND_COLLAPSED`], or the whole [`UNDER_LABEL_H`]
/// while every poster is captioned. Every pitch is built from this, never from the constant.
#[inline]
pub(crate) fn band_collapsed() -> f32 {
    if always_titles() { UNDER_LABEL_H } else { LABEL_BAND_COLLAPSED }
}

/// How much a shelf grows when it takes focus — [`BAND_OPEN`], or nothing while every poster is
/// captioned (the band is already open).
#[inline]
pub(crate) fn band_open() -> f32 {
    UNDER_LABEL_H - band_collapsed()
}

/// The label band a shelf reserves at expansion `e` (0 collapsed → 1 focused) — **the ONE
/// expression every screen's row pitch is built from**, so Home, the Library, Search and the person
/// page cannot collapse by three different amounts.
///
/// A screen's pitch is its own fixed part plus this: for a poster shelf that fixed part is
/// `consts::ROW_PITCH - UNDER_LABEL_H`, and `under_band(1.0)` is `UNDER_LABEL_H` exactly, so a
/// focused shelf is byte-identical to the geometry that existed before the band could close.
pub(crate) fn under_band(e: f32) -> f32 {
    band_collapsed() + band_open() * e.clamp(0.0, 1.0)
}

/// **How much of the focused label block may be on screen at expansion `e`** — and this is solved
/// from the collision it exists to prevent rather than picked by eye.
///
/// The block is drawn at a FIXED offset under its card the instant its shelf takes focus, while the
/// room for it opens over the band's whole travel. So for the first part of every focus move the
/// caption sits on top of the NEXT shelf's heading — which is exactly what the first simulator pass
/// showed, "Recently Added Movies" printed through "WeCrashed · 35 min left".
///
/// The two distances, both measured down from this shelf's card bottom: the next heading's cap top
/// is at `UNDER_LABEL_AIR + under_band(e)`, and the block's own caption ends at [`UNDER_LABEL_H`].
/// So the room HOLDS the block from `under_band(e) >= UNDER_LABEL_H - UNDER_LABEL_AIR` onward, and
/// the reveal is 0 until then and smoothsteps over what is left of the travel. There is therefore
/// no expansion at which any part of the block is drawn over the heading below it — which a bare
/// "fade it in" would not have given, only made fainter.
///
/// The shape it produces is the reference product's own: a beat while the room opens, then the
/// title fading up. On the way out it is the reverse and it is FAST — the block is gone inside the
/// first third of the collapse, well before the shelf below arrives where it was.
pub(crate) fn band_reveal(e: f32) -> f32 {
    let room = crate::ui::consts::UNDER_LABEL_AIR + under_band(e);
    let holds = UNDER_LABEL_H; // the room at which the block is fully clear of the next heading
    let settled = crate::ui::consts::UNDER_LABEL_AIR + UNDER_LABEL_H;
    let t = ((room - holds) / (settled - holds)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The fixed half of a poster shelf's pitch — everything `consts::ROW_PITCH` is made of EXCEPT the
/// label band. Add [`under_band`] to it.
pub(crate) const ROW_PITCH_FIXED: f32 = crate::ui::consts::ROW_PITCH - UNDER_LABEL_H;

/// How much a shelf GROWS when it takes focus — the travel of [`under_band`], and what one focus
/// move costs (or reclaims) in document height — with Settings → Show titles OFF; live geometry
/// reads [`band_open`], which is 0 while every poster is captioned.
pub(crate) const BAND_OPEN: f32 = UNDER_LABEL_H - LABEL_BAND_COLLAPSED;

/// **The SETTLED top of shelf `r`** in a column of uniform shelves whose fixed pitch is
/// `pitch_fixed`, with `focus` (if any) holding the open band and every other shelf collapsed.
///
/// Scroll targets, content height and every clearance test must be computed from THIS and never
/// from the live [`CardRow::under_band`], and that is the whole correctness argument of the
/// collapsing band: the reveal target and the band are two springs travelling at one rate to two
/// destinations. Derive the reveal target from the band's CURRENT value and the target moves every
/// frame while the band chases it — the row arrives, then drifts. Derive it from where the band is
/// GOING and both springs run one fixed distance, so their difference (which is what the eye sees:
/// the row's screen y) is itself a single critically-damped move.
pub(crate) fn settled_top(r: usize, focus: Option<usize>, pitch_fixed: f32) -> f32 {
    r as f32 * (pitch_fixed + band_collapsed())
        + if focus.is_some_and(|f| f < r) {
            band_open()
        } else {
            0.0
        }
}

// ---- The focused single-line title's marquee (item 10) ---------------------------------------
//
// Widening the budget ([`under_budget`]) is enough for most real titles; a handful still overflow
// it ("Everything Everywhere All at Once" under a 250px card at LABEL-bold), and eliding those to
// "Everything Ev…" is exactly the defect item 10 reports. So the single-line title falls through
// to a looping marquee whenever it still does not fit: a beat of rest so the couch can start
// reading, a slow glide left, a gap, then the same run re-entering from the right, forever while
// this tile holds focus.

/// How long the run rests before it starts gliding — long enough to read the opening words of an
/// ordinary title before it moves.
const MARQUEE_HOLD_MS: f32 = crate::ui::marquee::HOLD_MS;
/// Glide speed, in px/s. Chosen to be readable from a couch rather than merely legible paused — a
/// scrolling news-ticker speed blurs on a TV's own motion smoothing.
const MARQUEE_SPEED: f32 = crate::ui::marquee::SPEED;
/// Air between the outgoing run's tail and its follower's head — enough that the two never read as
/// one run with a repeated word running into itself.
const MARQUEE_GAP: f32 = 60.0;

/// The marquee's horizontal offset at `t_ms` since this run became (or stayed) the focused title,
/// for a run `text_w` px wide inside a `budget` px window.
///
/// A pure function of elapsed time, which is what makes it trivially unit-testable and trivially
/// resettable — the caller just starts `t_ms` back at zero. `0` for the first [`MARQUEE_HOLD_MS`]
/// (the run sits at rest, left edge in the window), then glides at [`MARQUEE_SPEED`] until the run
/// plus [`MARQUEE_GAP`] of air has fully passed, then loops. A run that already fits (`text_w <=
/// budget`) is inert at every `t_ms` — the caller should not even reach here for one, but this
/// stays harmless if it does.
///
/// Draw TWO copies at `x - offset` and `x - offset + text_w + MARQUEE_GAP` (the follower), both
/// clipped to `budget` — the follower is what makes the wrap seamless instead of a visible pop back
/// to the start: by the time `offset` reaches the full travel distance the follower has arrived
/// exactly where the primary run started, so the loop boundary is invisible.
fn marquee_x(t_ms: f32, text_w: f32, budget: f32) -> f32 {
    if text_w <= budget {
        return 0.0;
    }
    let period = marquee_period(text_w, budget);
    let t = t_ms.max(0.0) % period;
    if t < MARQUEE_HOLD_MS {
        0.0
    } else {
        (t - MARQUEE_HOLD_MS) / 1000.0 * MARQUEE_SPEED
    }
}

/// Is the marquee actually GLIDING at `t_ms` — i.e. is this the frame that must keep
/// [`nj_machine::idle`] awake? `false` during the rest beat and whenever the run fits, so a settled
/// screen full of short (or currently-resting) titles still meets the idle present gate's fps
/// ceiling — see [`title_marquee`]'s doc for why this has to be a separate question from
/// [`marquee_x`] rather than "moved since last frame": the rest beat's `offset == 0` is not motion,
/// but it is also not the screen being settled in the sense the gate cares about — nothing is
/// drawn differently between two resting frames, which is exactly what should NOT report.
fn marquee_moving(t_ms: f32, text_w: f32, budget: f32) -> bool {
    if text_w <= budget {
        return false;
    }
    t_ms.max(0.0) % marquee_period(text_w, budget) >= MARQUEE_HOLD_MS
}

/// One full marquee cycle in ms — the rest beat plus the glide that carries the run and its
/// [`MARQUEE_GAP`] of air fully past. The ONE place the period is spelled; [`marquee_x`],
/// [`marquee_moving`] and [`marquee_phase`] all fold on it.
fn marquee_period(text_w: f32, budget: f32) -> f32 {
    let _ = budget; // a fitting run never reaches here; the period is a property of the run alone
    let travel = text_w + MARQUEE_GAP; // one full cycle's glide distance
    MARQUEE_HOLD_MS + travel / MARQUEE_SPEED * 1000.0
}

/// Fold the `f64` clock onto one period BEFORE it becomes an `f32`. The accumulator is `f64` so
/// it never stops advancing, but an `f32` of a six-day-old clock (~2^29 ms) still only moves in
/// 64 ms steps — which at [`MARQUEE_SPEED`] is a 2.5 px judder at 15 Hz rather than a glide
/// (Codex review, 2026-09-02). A phase is never larger than one period, so it is exact in `f32`.
fn marquee_phase(t_ms: f64, text_w: f32, budget: f32) -> f32 {
    if text_w <= budget {
        return 0.0;
    }
    (t_ms.max(0.0) % marquee_period(text_w, budget) as f64) as f32
}

thread_local! {
    /// Which title currently owns the marquee clock below, and since when. Only one tile can hold
    /// focus app-wide, so ONE clock is enough — keyed by the drawn TEXT rather than a catalog id,
    /// because `draw_focused` is called from five sites across three lanes' files (home, library,
    /// detail, person, profiles) with no uniform notion of "item identity" to key on. A coincidental
    /// identical title on a genuinely different item simply keeps the marquee running rather than
    /// resetting it, which is invisible — the two runs read the same either way.
    static MARQUEE_KEY: std::cell::RefCell<String> = std::cell::RefCell::new(String::new());
    /// The [`nj_machine::idle::now_ms`] reading when `MARQUEE_KEY` last changed. `marquee_clock`
    /// reads its elapsed time as `now_ms().wrapping_sub(this)` rather than summing a per-frame
    /// delta — this runs inside `draw`, which — unlike [`CardRow::update`] — gets no `Tick` of its
    /// own, so it cannot advance a `motion::Phase` directly, but a `wrapping_sub` of two absolute
    /// readings is the same drift-free idiom `Phase::advance` uses, and needs no `f64` accumulator
    /// to survive a six-day-old title the way the retired summed clock did.
    static MARQUEE_START_MS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Advance (or restart) the marquee clock for `text`, returning its value in ms. Called once per
/// frame from [`title_marquee`], which is called at most once per frame (the focused tile is drawn
/// exactly once) — so this cannot double-advance within a frame the way a naively-shared clock read
/// from two draws in the same pass would.
fn marquee_clock(text: &str) -> f64 {
    let now = nj_machine::idle::now_ms();
    let changed = MARQUEE_KEY.with(|k| {
        let mut k = k.borrow_mut();
        if k.as_str() == text {
            false
        } else {
            *k = text.to_string();
            true
        }
    });
    if changed {
        MARQUEE_START_MS.with(|m| m.set(now));
        0.0
    } else {
        MARQUEE_START_MS.with(|m| now.wrapping_sub(m.get()) as f64)
    }
}

/// Air between Continue-Watching's play glyph and the name that follows it.
const PLAY_ICON_GAP: f32 = 10.0;

/// The Continue-Watching glyph's pixel size at `sz` — 72% of the title's own size, rounded (Home
/// Screen.dc's play-triangle proportion). Pure so both branches of [`title_marquee`] read the
/// same number rather than each rounding it themselves.
#[inline]
fn play_icon_size(sz: std::os::raw::c_int) -> f32 {
    (sz as f32 * 0.72).round()
}

/// How much of the marquee's window a glyph-led title gives up to the icon + its gap — `0.0` for a
/// plain title. Pulled out to its own pure function so a host test can pin the arithmetic
/// [`title_marquee`]'s overflow and fitting branches both depend on,
/// without a `Painter` to draw through.
#[inline]
fn glyph_lead(sz: std::os::raw::c_int, glyph: bool) -> f32 {
    if glyph {
        play_icon_size(sz) + PLAY_ICON_GAP
    } else {
        0.0
    }
}

/// Where a focused tile's label block lands and how it aligns — the ONE placement every line
/// under the tile (title, Continue-Watching glyph + name, caption) is drawn through, so the lines
/// always read as one unit: all centred on the card, or all sharing the card's leading edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LabelPlace {
    /// The block's left edge, in the painter's own space.
    pub x: f32,
    /// The width the block may use; runs are elided or marqueed to it.
    pub w: f32,
    /// `true`: every line is centred on the card (`x + w / 2`). `false`: every line starts at `x`,
    /// which is the card's own leading edge.
    pub centred: bool,
}

impl LabelPlace {
    /// The left edge of a `run`-wide line inside the block.
    fn run_x(&self, run: f32) -> f32 {
        if self.centred {
            self.x + (self.w - run) * 0.5
        } else {
            self.x
        }
    }
}

/// Air kept between a label block and the PANEL's edge (or a band the screen reserves there).
/// A label belongs to its card, not to the safe area: it is never moved toward the safe frame.
const EDGE_PAD: f32 = 16.0;

/// **Place a `w`-wide label block under the tile `rect`.** Centred on the card whenever the
/// centred block sits on the panel (the design's normal case); otherwise the block starts at the
/// card's own leading edge — the same edge for every line — and keeps whatever room the panel
/// allows beyond the card, up to `w`. It is never shifted toward a screen edge: that pulled the
/// label of a right-hand card under its neighbour, away from the card it names.
///
/// **The panel test is a screen fact and `rect` usually is not.** [`strip`] draws a shelf through
/// `translate(-scroll_x, 0)`, so every rect below it is a CONTENT coordinate; `p.dx()` converts,
/// so the comparison happens in screen space and the answer comes back in the painter's. An
/// untranslated caller (`home`, `library`, `profiles`) has `dx == 0`.
///
/// **Where the tile is going, not where it is.** `lag` is [`CardRow::settle_lag`]: the centred /
/// leading-edge choice and the block's width are decided at the tile's SETTLED screen position,
/// while `x` still follows the live card. A tile that glides in from the right used to cross the
/// panel-edge threshold part-way through, so the block flipped alignment and re-sized (re-eliding
/// the caption, flipping the title into its marquee) on the way — the label visibly jumped.
///
/// The right bound is the panel's edge less whatever the SCREEN has reserved there
/// (`RowStyle::right_reserve` — the Library's A–Z rail). The leading edge is the UNSCALED card's,
/// so a focus pop never moves the block or re-keys the width-keyed wrap/elide caches.
pub(crate) fn place_label(p: Painter, rect: Rect, sty: &RowStyle, w: f32, lag: f32) -> LabelPlace {
    let settled_dx = p.dx() + lag;
    let lo = EDGE_PAD - settled_dx;
    let hi = SCR_W - sty.right_reserve - EDGE_PAD - settled_dx;
    let x = rect.cx() - w * 0.5;
    if x >= lo && x + w <= hi {
        return LabelPlace { x, w, centred: true };
    }
    let lead = rect.cx() - sty.w * 0.5;
    // Whole pixels: the room left before the panel edge is what the runs are elided to, and a
    // gliding shelf must not re-key the elide cache with every sub-pixel of travel.
    LabelPlace { x: lead, w: (hi - lead).min(w).max(0.0).floor(), centred: false }
}

/// The focused tile's single-line title, drawn in the block `at`: plain whenever the run fits the
/// block, else a looping [`marquee_x`] inside it — see the section doc above for why. Reports to
/// [`nj_machine::idle`] only on a frame the marquee is actually gliding, so a screen full of short
/// (or resting) titles costs the present gate nothing.
///
/// `glyph` leads the line with Continue-Watching's amber play triangle — the SAME clock and the
/// SAME budget arithmetic as the plain title, just with the icon's width plus its gap subtracted
/// from the window before anything is measured against it, so a played title that overflows
/// marquees exactly like any other. This is ONE implementation with a glyph parameter rather than a
/// fourth title path: before it, the glyph line was a dead end that never fell through to a
/// marquee at all, so a long Continue-Watching title elided instead of animating like every other
/// shelf's focused label.
fn title_marquee(
    p: Painter,
    at: LabelPlace,
    text: *const c_char,
    y: f32,
    glyph: bool,
    w: f32,
) {
    let (sz, bold) = (theme::size::LABEL, 1);
    let isz = play_icon_size(sz);
    let lead = glyph_lead(sz, glyph);
    let budget = (at.w - lead).max(0.0);
    let draw_glyph = |gx: f32| {
        let (ct, cb) = nj_gfx::text::text_cap_band(sz, bold);
        let icy = y + (ct + cb) * 0.5; // centre the glyph on the name's cap band
        crate::ui::icons::draw(
            p,
            crate::ui::icons::Icon::Play,
            Rect::new(gx, icy - isz * 0.5, isz, isz),
            theme::RESUME_FILL,
        );
    };
    if w <= budget {
        // a fitting title RELEASES the clock, so an overflowing one focused again later starts
        // from its rest beat rather than resuming mid-glide
        MARQUEE_KEY.with(|k| k.borrow_mut().clear());
        // The [glyph? + gap + name] group is ONE run, placed like every other line of the block.
        let gx = at.run_x(lead + w);
        if glyph {
            draw_glyph(gx);
        }
        p.text(text, gx + lead, y, sz, theme::TEXT_PRIMARY, 0, bold);
        return;
    }
    let s = unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy();
    let t_ms = marquee_phase(marquee_clock(&s), w, budget);
    // The clock above advances by `idle::now_ms` ON DRAWN FRAMES ONLY, and a drawn frame is one the
    // present gate let through. So the rest beat has to buy its own frames, or it never ends: a
    // focused overflowing title was reproduced sitting clipped and motionless at 4 s and again at
    // 7 s of focus (sim, 2026-09-02) — the screen settled inside the hold, presents stopped, the
    // clock froze at a few hundred ms and only the 2 s keepalive ever nudged it, one 1/60 s tick
    // at a time. `wake` is the right half of the pair for the hold (a frame, with no claim that
    // pixels changed); `invalidate` is for the glide, where they do. An overflowing focused title
    // therefore never lets the screen rest — which is what "marquee while focused" means, and why
    // a fitting title must never reach this branch.
    if marquee_moving(t_ms, w, budget) {
        nj_machine::idle::invalidate();
    } else {
        nj_machine::idle::wake();
    }
    let off = marquee_x(t_ms, w, budget);
    let travel = w + MARQUEE_GAP;
    // An overflowing run fills the whole block, so the window IS the block; the glyph, when
    // present, sits fixed at its left edge and only the text window after it scrolls.
    if glyph {
        draw_glyph(at.x);
    }
    let text_x0 = at.x + lead;
    p.clip(Rect::new(text_x0, y - 6.0, budget, UNDER_LINE_H + 12.0));
    p.text(text, text_x0 - off, y, sz, theme::TEXT_PRIMARY, 0, bold);
    p.text(text, text_x0 - off + travel, y, sz, theme::TEXT_PRIMARY, 0, bold);
    p.clip_clear();
}

/// The drawn width of a focused title run (LABEL, bold); `0` for a null pointer.
fn title_w(text: *const c_char, measure: &dyn nj_machine::machine::Measure) -> f32 {
    if text.is_null() {
        0.0
    } else {
        measure.width(unsafe { std::ffi::CStr::from_ptr(text) }, theme::size::LABEL, true)
    }
}

/// The under-tile text budget: the tile, a gap either side, PLUS half of each neighbouring tile's
/// width (item 10) — a focused label may bleed into the gap and up to the midpoint of the next
/// tile without visually colliding with it, which is what makes a real Plex title ("Wallace &
/// Gromit: The Curse of the Were-Rabbit") legible instead of "Wallace & Gr…". Two neighbours
/// contributing half their width each is one extra tile-width overall, hence `+ sty.w` once more
/// on top of the plain tile-plus-gaps budget. [`place_label`] only ever narrows it where the panel
/// ends — widening the budget never lets a block run off the panel, it only lets it reach further
/// into open space before [`title_marquee`] takes over for whatever still does not fit.
///
/// **Unscaled is load-bearing, not tidiness.** `rect` is the focus-popped tile, so a budget taken
/// from it sweeps ~310→332px across a pop — which re-keys `TextView`'s and `elide`'s width-keyed
/// caches on *every frame of the animation*, and both clear wholesale at 512 entries, so one walk
/// of a 24-tile shelf evicts every other screen's wrapped text. It also reflowed the title's line
/// breaks mid-pop. The block's y anchor is already unscaled two lines up, for the same reason.
///
/// **While every poster is captioned the budget is the card's own width** less
/// [`RESTING_TITLE_PAD`] a side: a focused title reaching into its neighbours would print over
/// their titles, so it marquees inside its own card instead.
#[inline]
fn under_budget(sty: &RowStyle) -> f32 {
    if always_titles() {
        resting_budget(sty)
    } else {
        2.0 * sty.w + 2.0 * sty.gap
    }
}

/// The width an unfocused tile's title may use: its card, less [`RESTING_TITLE_PAD`] a side.
#[inline]
fn resting_budget(sty: &RowStyle) -> f32 {
    (sty.w - 2.0 * RESTING_TITLE_PAD).max(0.0)
}

/// **An unfocused tile's title, when every poster is captioned** — one line under the card, centred
/// on it and elided to [`resting_budget`], in the secondary ink so the focused tile's title (primary,
/// bold, the only one that marquees) still reads as the selection. A no-op while the preference is
/// off, so a caller can draw it unconditionally after [`draw_tile`].
///
/// `rect` and `s` are what `draw_tile` took: the line anchors to the UNSCALED card bottom, so a
/// neighbour's pop never moves it, exactly like the focused block.
pub(crate) fn resting_title(
    p: Painter,
    rect: Rect,
    s: f32,
    sty: &RowStyle,
    title: &str,
    measure: &dyn nj_machine::machine::Measure,
) {
    if !always_titles() || title.is_empty() {
        return;
    }
    let (sz, bold) = (theme::size::LABEL, false);
    let budget = resting_budget(sty);
    let text = nj_gfx::text::elide_by(title, budget, false, |t| measure.width_str(t, sz, bold));
    let Ok(text) = std::ffi::CString::new(text) else { return };
    let w = measure.width(&text, sz, bold);
    let y = rect.y + rect.h * 0.5 + (rect.h / s) * 0.5 + UNDER_DROP;
    p.text(text.as_ptr(), rect.cx() - w * 0.5, y, sz, theme::TEXT_SECONDARY, 0, 0);
}

/// **Where a focused tile's label block actually lands on the panel** — its left edge and its
/// width, in `p`'s own space. The WIDEST case on purpose — the block an overflowing title fills —
/// so a screen with a constraint on it can grade the block that is DRAWN; every line under the
/// tile occupies a sub-rect of this.
pub(crate) fn label_band(p: Painter, rect: Rect, sty: &RowStyle) -> (f32, f32) {
    let at = place_label(p, rect, sty, under_budget(sty), 0.0);
    (at.x, at.w)
}

/// The focused tile's whole label block — title (with its optional Continue-Watching glyph) and
/// caption — placed ONCE by [`place_label`] from the wider of its two runs, so both lines share one
/// alignment: centred on the card together, or starting together at the card's leading edge.
fn draw_label_block(
    p: Painter,
    rect: Rect,
    sty: &RowStyle,
    label: &TileLabel,
    mut y: f32,
    measure: &dyn nj_machine::machine::Measure,
) {
    let full = under_budget(sty);
    let csz = theme::size::CAPTION;
    let elide_caption = |s: &str, w: f32| nj_gfx::text::elide_by(s, w, false, |t| measure.width_str(t, csz, false));
    // Measured once and threaded through: the title's drawn width feeds both how wide the block
    // is asked to be and (unchanged) how title_marquee decides plain vs. looping.
    let title_w_val = label.title.as_ref().map(|t| title_w(t.as_ptr(), measure));
    let title_run = title_w_val.map_or(0.0, |w| (glyph_lead(theme::size::LABEL, label.glyph) + w).min(full));
    // The caption string is converted from the raw `CStr` once and reused for both elide passes
    // below, even though the two passes elide to different budgets (`full` to size the block,
    // `at.w` — never wider, per `place_label` — to fit the block that was actually placed).
    let caption_str = label.caption.as_ref().map(|c| c.to_string_lossy());
    let caption_run = caption_str.as_ref().map_or(0.0, |s| {
        measure.width_str(&elide_caption(s, full), csz, false)
    });
    let at = place_label(p, rect, sty, title_run.max(caption_run), label.settle_lag);
    if let Some(t) = &label.title {
        title_marquee(p, at, t.as_ptr(), y, label.glyph, title_w_val.unwrap_or(0.0));
        y += UNDER_LINE_H + UNDER_LINE_GAP;
    }
    if let Some(s) = &caption_str {
        if let Ok(tc) = std::ffi::CString::new(elide_caption(s, at.w)) {
            let w = measure.width(&tc, csz, false);
            p.text(tc.as_ptr(), at.run_x(w), y, csz, theme::TEXT_SECONDARY, 0, 0);
        }
    }
}

/// Full-bleed resume bar: the bottom band of the card itself (Continue Watching). Delegates to
/// [`crate::ui::widgets::progress_bar`], which is the ONE bar the whole app draws — a poster shelf and
/// the detail page's episode filmstrip now make the identical call, and its doc carries the two
/// pixel-level rules (snapped band, disjoint track/fill) that a hand-rolled copy here kept getting
/// subtly wrong. Only the HEIGHT is local, because it is poster-relative.
pub(crate) fn resume_bar(p: Painter, r: Rect, frac: f32, rad: f32) {
    // 5px on a resting poster (and it rides the focus pop): the band's bottom ~1.5px are the card
    // edge's own SDF AA ramp, so a 4px band reads ~2.5px — 5px leaves the mock's ~4px of solid color.
    let bh = (r.h * 5.0 / 375.0).max(4.0);
    crate::ui::widgets::progress_bar(p, r, rad, bh, frac);
}

// ---------------------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    #[test]
    fn continue_watching_episode_captions_keep_the_address_and_time_visible_in_every_language() {
        use nj_machine::machine::Measure;
        let _serial = nj_base::testlock::serial();
        let measure = &nj_base::fontcov::advances::ShippedMeasure;
        for lang in nj_platform::i18n::SHIPPED {
            let _lang = nj_platform::i18n::language_on_this_thread_for_test(lang);
            for resume in [None, Some(crate::ui::tile::Resume { frac: 0.5, left_ms: 25 * 60_000 })] {
                let facts = TileFacts { kind: TileKind::Episode, title: "Pilot", show_title: "A long show name",
                    season_index: 2, ep_index: 5, resume, ..Default::default() };
                let label = TileLabel { caption: focused_caption(&facts, true), ..TileLabel::played("Pilot") };
                let caption = label.caption.as_ref().unwrap().to_str().unwrap();
                assert!(caption.starts_with(&crate::ui::fmt::episode_address(2, 5)));
                // Walk both edge columns and a middle card with the production placement/elision path.
                for x in [MARGIN_X, 700.0, SCR_W - MARGIN_X - CARD_W] {
                    let drawn = crate::ui::draw_census::capture_runs(|| draw_label_block(Painter::recording(),
                        Rect::new(x, 400.0, CARD_W, CARD_H), &RowStyle::HOME, &label, 820.0, measure));
                    let run = drawn.last().unwrap();
                    assert_eq!(run.text, caption, "{}: full episode state must fit at x={x}", lang.tag());
                    assert!(run.at.x >= EDGE_PAD - 0.01);
                    assert!(run.at.x + measure.width_str(&run.text, run.size, run.bold) <= SCR_W - EDGE_PAD + 0.01);
                }
            }
        }
    }

    /// A collection's caption is its size — "1 item", "3 items" — never a year it does not have.
    #[test]
    fn a_collection_caption_counts_its_items() {
        use crate::ui::tile::{TileFacts, TileKind};
        let caption = |child_count, year| super::focused_caption(&TileFacts {
            kind: TileKind::Collection, child_count, year, ..Default::default()
        }, false).map(|c| c.into_string().unwrap());
        assert_eq!(caption(3, 0).as_deref(), Some("3 items"));
        assert_eq!(caption(1, 1999).as_deref(), Some("1 item"));
        assert_eq!(caption(0, 0).as_deref(), Some("0 items"));
        let film = TileFacts { year: 1999, child_count: 3, ..Default::default() };
        assert_eq!(super::focused_caption(&film, false).unwrap().to_str().unwrap(), "1999");
    }

    #[test]
    fn discovery_and_text_recording_keep_visible_cards_when_gl_is_suppressed() {
        use crate::ui::frame::backdrop::{self, Sources};
        use std::{cell::RefCell, rc::Rc};
        let _guard = nj_base::testlock::serial();
        let sources = Rc::new(RefCell::new(Sources::default()));
        sources.borrow_mut().begin(vec![]);
        let _walk = backdrop::discover(sources);
        let card = super::Rect::new(100.0, 200.0, 400.0, 220.0);
        assert!(nj_gfx::gfx::culled(card.x, card.y, card.w, card.h));
        assert!(super::paint_visible(super::Painter::root(), card, 1.0, true));
        assert!(super::paint_visible(super::Painter::recording(), card, 1.0, true));
        let offscreen = super::Rect::new(100.0, -500.0, 400.0, 220.0);
        assert!(!super::paint_visible(super::Painter::root(), offscreen, 1.0, true));
        assert!(super::paint_visible(super::Painter::recording(), offscreen, 1.0, true));
    }

    #[test]
    fn card_paint_culling_keeps_shadow_and_pressed_caption_at_viewport_edges() {
        let _guard = nj_base::testlock::serial();
        let p = super::Painter::root();
        let just_above = super::Rect::new(100.0, -250.0, 400.0, 220.0);
        assert!(super::paint_visible(p, just_above, 1.0, false), "the shadow reaches the panel");
        let label_only = super::Rect::new(100.0, -300.0, 400.0, 220.0);
        assert!(!super::paint_visible(p, label_only, 1.0, false));
        assert!(super::paint_visible(p, label_only, 0.94, true), "a pressed card's label remains visible");
        let far_above = super::Rect::new(100.0, -500.0, 400.0, 220.0);
        assert!(!super::paint_visible(p, far_above, 0.94, true));
        assert!(super::paint_visible(p.translate(0.0, 400.0), far_above, 0.94, true));
        // Past `theme::CARD_SHADOW_BLUR + theme::CARD_SHADOW_DY + 1.0`'s pad (the risen shadow's own
        // worst case), so this stays a genuine off-screen rect rather than one the bigger pad pulls
        // back into view.
        let below = super::Rect::new(100.0, super::SCR_H + 200.0, 400.0, 220.0);
        assert!(!super::paint_visible(p, below, 1.0, true));
    }

    use super::*;

    fn motion_hash(row: &CardRow) -> u64 {
        let mut canon = nj_machine::machine::Canon::new();
        row.write_motion(&mut canon);
        canon.finish()
    }

    #[test]
    fn a_fresh_row_is_at_exact_rest_and_update_is_a_fixed_point() {
        let mut row = CardRow::new();
        assert!(row.at_exact_rest());
        let before = motion_hash(&row);
        row.update(24, None, &RowStyle::HOME, 1.0 / 60.0);
        assert_eq!(motion_hash(&row), before);
        row.update(0, None, &RowStyle::HOME, 1.0 / 60.0);
        assert_eq!(motion_hash(&row), before);
    }

    /// FINDING: this FAILS, so a row that has held focus never parks and Home's skip only helps
    /// rows never visited. After 30 focused frames and 1,200 released ones at dt = 1/60 (still
    /// stuck after 20,000): the focused cell's `scale` sits at pos 1.0000001, vel -9.8e-7 (one ulp
    /// above rest with a velocity too small to move it, a fixed point of `step` that is not rest),
    /// and `band` sits at the denormals, pos 3e-45, vel -2e-44. `lift` and `overflow` do land
    /// exactly. Parking a visited row needs a snap at rest; kept ignored until that lands.
    #[test]
    #[ignore = "a released row stalls one ulp from rest (scale) and at denormals (band)"]
    fn a_released_row_reaches_exact_rest() {
        let dt = 1.0 / 60.0;
        let mut row = CardRow::new();
        for _ in 0..30 {
            row.update(24, Some(3), &RowStyle::HOME, dt);
        }
        assert!(!row.at_exact_rest());
        for _ in 0..1200 {
            row.update(24, None, &RowStyle::HOME, dt);
        }
        assert!(row.at_exact_rest());
    }

    /// **The pointer's sideways glide moves the row and leaves it there.** A glided row does not
    /// steer back to its focused cell until `unfree`, and the glide never leaves the row's range.
    #[test]
    fn a_glided_row_stays_where_the_glide_put_it_until_it_is_released() {
        let dt = 1.0 / 60.0;
        let sty = &RowStyle::HOME;
        let mut row = CardRow::new();
        for _ in 0..60 { row.update(24, Some(0), sty, dt); }
        assert_eq!(row.scroll_x(), 0.0, "premise: the first cell needs no scroll");
        for _ in 0..30 { row.glide(20.0, 24, sty); }
        assert_eq!(row.scroll_x(), 600.0, "the glide moves the row by what it is handed");
        for _ in 0..120 { row.update(24, Some(0), sty, dt); }
        assert_eq!(row.scroll_x(), 600.0, "a glided row does not steer back to its focused cell");
        row.unfree();
        for _ in 0..240 { row.update(24, Some(0), sty, dt); }
        assert!(row.scroll_x() < 1.0, "released, it brings its focused cell back: {}", row.scroll_x());
        row.glide(1.0e6, 24, sty);
        let end = row.scroll_x();
        assert!(end > 600.0 && end < 1.0e6, "never past the row's end: {end}");
        row.glide(-1.0e6, 24, sty);
        assert_eq!(row.scroll_x(), 0.0, "nor before its start");
    }

    #[test]
    fn restored_scroll_is_retained_and_clamped_to_current_content() {
        let mut row = CardRow::new();
        row.restore_scroll(900.0, 24, &RowStyle::HOME);
        assert_eq!(row.scroll_x(), 900.0);
        assert_eq!(row.scroll_x.vel, 0.0);
        row.restore_scroll(900.0, 2, &RowStyle::HOME);
        assert_eq!(row.scroll_x(), 0.0);
        row.restore_scroll(-50.0, 24, &RowStyle::HOME);
        assert_eq!(row.scroll_x(), 0.0);
    }

    /// Every placement is card-anchored: a block is either centred on its card or starts at the
    /// card's own leading edge, whatever the scroll, the rail reserve or the block's width — and
    /// a leading-edge block never runs past the panel (or the rail) on the right.
    #[test]
    fn focused_label_blocks_are_centred_on_or_lead_from_their_card() {
        for dx in [0.0, -290.0, -2900.0, 240.0] {
            let p = Painter::root().translate(dx, 0.0);
            for reserve in [0.0, 112.0] {
                let sty = RowStyle::HOME.with_right_reserve(reserve);
                for screen_x in [-120.0, MARGIN_X, 700.0, SCR_W - MARGIN_X - CARD_W, SCR_W - CARD_W] {
                    let rect = Rect::new(screen_x - dx, 300.0, sty.w, sty.h);
                    for w in [120.0, 280.0, under_budget(&sty)] {
                        let at = place_label(p, rect, &sty, w, 0.0);
                        if at.centred {
                            assert_eq!(at.x + at.w * 0.5, rect.cx(), "a centred block shares the card's centre");
                            assert_eq!(at.w, w);
                        } else {
                            assert_eq!(at.x, rect.x, "a constrained block starts at the card's leading edge");
                            assert!(at.w <= w);
                            assert!(at.x + dx + at.w <= SCR_W - reserve - EDGE_PAD);
                        }
                        // Both lines of a block share its edge (left) or its centre.
                        assert_eq!(at.run_x(at.w), at.x);
                    }
                }
            }
        }
    }

    /// Title and caption are one unit: at the right edge, a short caption under a long title
    /// starts where the title does instead of being pushed against the panel edge on its own.
    #[test]
    fn title_and_caption_share_the_leading_edge_when_constrained() {
        let sty = RowStyle::HOME;
        let rect = Rect::new(SCR_W - MARGIN_X - sty.w, 300.0, sty.w, sty.h);
        let at = place_label(Painter::root(), rect, &sty, under_budget(&sty), 0.0);
        assert!(!at.centred);
        assert_eq!(at.run_x(60.0), rect.x);
        assert_eq!(at.run_x(at.w), rect.x);
        let mid = Rect::new(700.0, 300.0, sty.w, sty.h);
        let centred = place_label(Painter::root(), mid, &sty, 200.0, 0.0);
        assert!(centred.centred, "a block with room stays centred on its card");
        assert_eq!(centred.run_x(60.0) + 30.0, mid.cx());
    }

    /// Issue 6: a focused label that would overflow near the right edge stays with its card — it
    /// starts at the card's own leading edge and keeps the room beyond the card — instead of being
    /// pulled left toward the safe-area boundary, under the neighbouring tile.
    #[test]
    fn a_right_edge_card_label_starts_at_the_card_instead_of_the_safe_area() {
        let sty = RowStyle::HOME;
        for dx in [0.0, -2900.0] {
            let p = Painter::root().translate(dx, 0.0);
            let screen_x = SCR_W - MARGIN_X - sty.w;
            let rect = Rect::new(screen_x - dx, 300.0, sty.w, sty.h);
            let (x, width) = label_band(p, rect, &sty);
            assert_eq!(x, rect.x, "the label leads from its card, not from the safe area");
            assert!(width > sty.w, "the label keeps the usable room beyond the card");
            assert!(x + dx + width <= SCR_W, "the label still ends on the panel");
        }
    }

    #[test]
    fn an_oversized_label_block_leads_from_its_card_and_stops_at_the_rail() {
        let sty = RowStyle { w: SCR_W, ..RowStyle::HOME.with_right_reserve(112.0) };
        let (x, width) = label_band(Painter::root(), Rect::new(0.0, 0.0, sty.w, sty.h), &sty);
        assert_eq!(x, 0.0);
        assert_eq!(width, SCR_W - sty.right_reserve - EDGE_PAD);
    }

    const DT: f32 = 1.0 / 60.0;

    #[test]
    fn a_label_band_reveal_defers_art_and_then_settles() {
        use crate::ui::card_motion::{History, Identity, Verdict};
        let mut row = CardRow::new();
        let mut history = History::default();
        let mut saw_fast = false;
        let mut last = Verdict::Unknown;
        for frame in 0..600 {
            let before = row.under_band();
            row.update(3, Some(0), &RowStyle::HOME, DT);
            assert_eq!(row.scroll_x(), 0.0);
            history.begin();
            last = history.observe(Identity { owner: 1, asset: 1 },
                Rect::new(0.0, ROW_PITCH_FIXED + row.under_band(), 250.0, 375.0), frame * 16);
            if frame > 0 && (row.under_band() - before).abs() / DT > 120.0 {
                assert_eq!(last, Verdict::Moving, "band-only displacement classifies as Moving");
                saw_fast = true;
            }
        }
        assert!(saw_fast, "the fixture must exercise a fast band reveal");
        assert_eq!(last, Verdict::Settled);
    }

    /// The full clearance a HOME shelf's heading needs over a popped tile — asked of
    /// [`heading_lift_max`] rather than restating its three terms, because a screen now RESERVES
    /// this same number in its layout (the home grid's `row_reveal_band`) and a test that re-derived it
    /// would keep passing while the two drifted.
    fn full() -> f32 {
        heading_lift_max(&RowStyle::HOME)
    }

    // The lattice every shelf in the app is drawn on: 250-wide tiles, 96px left margin.
    const ADV: f32 = CARD_W + 40.0;

    /// **Vertical focus follows the SCREEN, not the array index.** Two shelves hold independent
    /// horizontal scrolls, so carrying the index across lands focus on a tile that can be most of a
    /// screen away — and the destination row then scrolls hard to reveal it.
    #[test]
    fn a_vertical_step_lands_under_the_tile_you_were_looking_at() {
        // the source row is scrolled four tiles along and focus is on its tile 6, which is
        // therefore drawn at column 2 on screen
        let src_x = tile_centre_x(6, MARGIN_X, ADV, CARD_W, 4.0 * ADV);
        assert_eq!(src_x, tile_centre_x(2, MARGIN_X, ADV, CARD_W, 0.0));

        // an UNSCROLLED destination row: the tile under the cursor is its tile 2, not its tile 6
        assert_eq!(column_near_x(src_x, MARGIN_X, ADV, CARD_W, 0.0, 20, 6), 2);
        // …and a destination scrolled the SAME amount keeps the index, which is the case the old
        // index-carrying rule got right and is why it survived so long
        assert_eq!(column_near_x(src_x, MARGIN_X, ADV, CARD_W, 4.0 * ADV, 20, 6), 6);

        // a destination scrolled FURTHER than the source: the visual column is preserved again
        assert_eq!(column_near_x(src_x, MARGIN_X, ADV, CARD_W, 9.0 * ADV, 20, 6), 11);
    }

    /// UP → DOWN → UP must land back where it started, or the page walks sideways under a user
    /// doing nothing but bouncing between two rows.
    #[test]
    fn bouncing_between_two_rows_is_stable() {
        // a half-tile offset between the rows, the worst case for a rounding rule
        let (a, b) = (3.0 * ADV, 3.0 * ADV + ADV * 0.5);
        let mut i = 7usize;
        let first =
            column_near_x(tile_centre_x(i, MARGIN_X, ADV, CARD_W, a), MARGIN_X, ADV, CARD_W, b, 20, i);
        let mut seen = vec![i, first];
        for step in 0..6 {
            let (from_s, to_s) = if step % 2 == 0 { (b, a) } else { (a, b) };
            let cur = *seen.last().unwrap();
            let x = tile_centre_x(cur, MARGIN_X, ADV, CARD_W, from_s);
            i = column_near_x(x, MARGIN_X, ADV, CARD_W, to_s, 20, cur);
            seen.push(i);
        }
        // it settles into a two-cycle rather than drifting: every even entry is the same index and
        // so is every odd one
        assert!(seen.iter().step_by(2).all(|v| *v == seen[0]), "drifted: {seen:?}");
        assert!(seen[1..].iter().step_by(2).all(|v| *v == seen[1]), "drifted: {seen:?}");
    }

    /// A SHORTER destination row clamps to its last tile — the one case where the destination
    /// genuinely has nothing under the cursor and must scroll.
    #[test]
    fn a_shorter_row_clamps_to_its_last_tile() {
        let x = tile_centre_x(9, MARGIN_X, ADV, CARD_W, 0.0);
        assert_eq!(column_near_x(x, MARGIN_X, ADV, CARD_W, 0.0, 4, 9), 3);
        assert_eq!(column_near_x(x, MARGIN_X, ADV, CARD_W, 0.0, 1, 9), 0);
        // an EMPTY row answers 0 rather than panicking on `n - 1`
        assert_eq!(column_near_x(x, MARGIN_X, ADV, CARD_W, 0.0, 0, 9), 0);
    }

    /// A source tile drawn LEFT of the destination row's origin rounds to 0 rather than wrapping.
    /// `floor` after the +0.5 is what makes that true: a cast truncates toward zero, so -0.8 + 0.5
    /// became 0 by accident on one side of the axis and would have become -1 on the other.
    #[test]
    fn a_tile_left_of_the_origin_lands_on_the_first() {
        let x = tile_centre_x(0, MARGIN_X, ADV, CARD_W, 2.0 * ADV); // off the left edge
        assert_eq!(column_near_x(x, MARGIN_X, ADV, CARD_W, 0.0, 20, 0), 0);
    }

    fn run(row: &mut CardRow, frames: usize, focused: Option<usize>, sty: &RowStyle) {
        for _ in 0..frames {
            row.update(8, focused, sty, DT);
        }
    }

    /// Regression, two defects in one: the heading clearance used to be `live_scale - 1`, i.e. a
    /// readout of the focus-pop spring. So (a) the frame focus moved, the incoming cell's spring
    /// was still at rest and the heading dropped its ENTIRE lift in one frame before springing
    /// back, and (b) between those it rode the pop up and down. It is a held destination now:
    /// walking slots 0 → 1 must leave the heading exactly where it is, all the way through.
    #[test]
    fn the_heading_holds_still_while_focus_walks_the_slots_beneath_it() {
        let sty = RowStyle::HOME;
        let mut row = CardRow::new();
        run(&mut row, 180, Some(0), &sty);
        let held = row.lift();
        assert!(
            (held - full()).abs() < 0.1,
            "slot 0 must hold the full clearance ({held} vs {})",
            full()
        );

        // slot 1 is also under the heading, so nothing should move — not by a pixel, not for a frame
        for f in 0..180 {
            row.update(8, Some(1), &sty, DT);
            assert!(
                (row.lift() - held).abs() < 0.1,
                "heading moved {:.2}px at frame {f} while focus stayed under it",
                row.lift() - held
            );
        }
    }

    /// And when the popped tile really does leave, the heading settles back — once, smoothly, with
    /// no frame moving it more than a spring step (the defect moved ~16px in a single frame).
    #[test]
    fn the_heading_settles_back_smoothly_once_nothing_is_under_it() {
        let sty = RowStyle::HOME;
        let mut row = CardRow::new();
        run(&mut row, 180, Some(0), &sty);
        let mut prev = row.lift();
        for _ in 0..240 {
            row.update(8, Some(5), &sty, DT); // far down the row — no clearance needed
            let l = row.lift();
            assert!(
                (l - prev).abs() < 3.0,
                "heading jumped {:.1}px in one frame",
                l - prev
            );
            prev = l;
        }
        assert!(
            prev < 0.5,
            "the heading must come all the way back down (got {prev})"
        );
    }

    /// A row that owns no focus rests flat — including a row that just LOST focus, which used to
    /// snap its heading back the same way.
    #[test]
    fn an_unfocused_row_lifts_its_heading_by_nothing() {
        let sty = RowStyle::HOME;
        let mut row = CardRow::new();
        run(&mut row, 180, Some(0), &sty);
        run(&mut row, 240, None, &sty);
        assert!(row.lift() < 0.5);
    }

    /// The clearance tapers with distance from the heading: slots 0 and 1 sit under it and get the
    /// whole thing, slot 2 is on the ramp, and a tile far down the row leaves it alone.
    #[test]
    fn the_clearance_tapers_as_the_popped_tile_moves_away_from_the_heading() {
        let sty = RowStyle::HOME;
        let at = |c: usize| heading_clearance(Some(c), &sty, 0.0);
        assert_eq!(at(0), at(1), "the first two slots share the full clearance");
        assert!((at(0) - full()).abs() < 0.001);
        assert!(
            at(2) > 0.5 && at(2) < at(1),
            "slot 2 is on the taper ({} vs {})",
            at(2),
            at(1)
        );
        assert_eq!(at(4), 0.0, "a tile far from the heading must not move it");
        assert_eq!(heading_clearance(None, &sty, 0.0), 0.0);
    }

    /// **A row of any length crossfades every pop.** Each focus treatment (the pop, the lifted
    /// shadow, the ring) is derived from `scale(i)`; a long cast row used to share one spring past
    /// its 24th cell, so stepping from the 26th to the 27th swapped the pop in one frame. Now the
    /// cell left lands over several frames while the new one grows, as cells at the front always did.
    #[test]
    fn a_step_past_the_24th_tile_crossfades_its_pop() {
        let sty = RowStyle::CAST;
        let mut row = CardRow::new();
        for _ in 0..180 {
            row.update(60, Some(25), &sty, DT);
        }
        assert!((row.scale(25) - sty.focus_scale).abs() < 0.01, "tile 26 popped (got {})", row.scale(25));
        row.update(60, Some(26), &sty, DT);
        assert!(row.scale(25) > 1.0 + 0.5 * (sty.focus_scale - 1.0), "tile 26 lands over frames, not in one (got {})", row.scale(25));
        assert!(row.scale(26) < 1.0 + 0.5 * (sty.focus_scale - 1.0), "tile 27 grows over frames (got {})", row.scale(26));
        for _ in 0..180 {
            row.update(60, Some(26), &sty, DT);
        }
        assert!((row.scale(26) - sty.focus_scale).abs() < 0.01);
        assert_eq!(row.scale(25), 1.0, "tile 26 came to rest");
        assert_eq!(row.scale(27), 1.0, "and a neighbour never moved");
        for _ in 0..180 {
            row.update(60, None, &sty, DT);
        }
        assert!(row.pops.at_rest(), "an unfocused row's pops return to rest and leave the pool empty");
    }

    /// The pop every cell had when the row held a spring per cell, stepped the same way: the
    /// reference the pool is held to.
    fn per_cell(springs: &mut [Spring], focused: Option<usize>, sty: &RowStyle) {
        for (i, sp) in springs.iter_mut().enumerate() {
            sp.step(if focused == Some(i) { sty.focus_scale } else { 1.0 }, sty.k_scale, DT);
            if focused != Some(i) {
                sp.land(1.0, DT);
            }
        }
    }

    /// **At ordinary pace the pool is the spring-per-cell row, bit for bit**: a walk across a row
    /// that never has more cells landing than the pool holds draws exactly what it drew before.
    #[test]
    fn at_ordinary_pace_the_pops_are_the_per_cell_springs_bit_for_bit() {
        let sty = RowStyle::HOME;
        let mut row = CardRow::new();
        let mut reference = [Spring::at(1.0); 24];
        let mut focus = 0usize;
        for frame in 0..1200 {
            // a press every 15 frames (4 a second), back and forth across the row
            if frame % 15 == 0 {
                focus = if (frame / 15) % 40 < 20 { (focus + 1).min(23) } else { focus.saturating_sub(1) };
            }
            row.update(24, Some(focus), &sty, DT);
            per_cell(&mut reference, Some(focus), &sty);
            for (i, sp) in reference.iter().enumerate() {
                assert_eq!(row.scale(i).to_bits(), sp.pos.to_bits(), "frame {frame}: cell {i}");
            }
        }
    }

    /// A held-key walk across `cells` cells at `steps_per_s`, a pool of `N` against a spring per
    /// cell: the largest difference on any cell while it is on screen, and how often the pool had to
    /// set a visible cell down.
    fn held_walk<const N: usize>(steps_per_s: f32, cells: usize, sty: &RowStyle) -> (f32, usize) {
        let mut row = CardRow::new(); // drives the scroll the pool reads its visibility from
        let mut pool = Pops::<N>::new(1.0);
        let mut reference = vec![Spring::at(1.0); cells + 1];
        let (mut focus, mut owed, mut worst, mut set_down) = (0usize, 0.0f32, 0.0f32, 0usize);
        for _ in 0..(cells as f32 / steps_per_s / DT) as usize + 120 {
            owed += steps_per_s * DT;
            while owed >= 1.0 && focus < cells {
                focus += 1;
                owed -= 1.0;
            }
            let scroll = row.scroll_x();
            set_down += usize::from(pool.step(Some(focus), |i| cell_on_screen(i, scroll, sty), sty.focus_scale, sty.k_scale, DT));
            per_cell(&mut reference, Some(focus), sty);
            for (i, sp) in reference.iter().enumerate().filter(|(i, _)| cell_on_screen(*i, scroll, sty)) {
                worst = worst.max((pool.at(i) - sp.pos).abs());
            }
            row.update(cells + 1, Some(focus), sty, DT);
        }
        (worst, set_down)
    }

    /// **A held key's fastest walk sets no visible cell down.** At 80 cells a second across 30
    /// cells many cells are landing at once. Held against a spring per cell (Leanback's per-view
    /// focus animator, tv-material's per-item `animateFloatAsState`), the pool must match on every
    /// cell while it is on screen to a quarter of a pixel on the widest card (`VISIBLE`), and never
    /// set a visible cell down: a full pool lets go of an off-screen cell first. That is the bound
    /// the pool size is chosen by.
    #[test]
    fn a_held_key_walk_sets_no_visible_cell_down() {
        const VISIBLE: f32 = 0.25 / 420.0;
        for (name, sty) in [("home", RowStyle::HOME), ("cast", RowStyle::CAST), ("episode", RowStyle::EPISODE), ("profiles", RowStyle::PROFILES)] {
            let sizes = [
                (8, held_walk::<8>(80.0, 30, &sty)),
                (12, held_walk::<12>(80.0, 30, &sty)),
                (16, held_walk::<16>(80.0, 30, &sty)),
                (24, held_walk::<24>(80.0, 30, &sty)),
            ];
            eprintln!("{name}: pool size -> (worst on-screen error, visible set-downs) at 80 cells/s over 30: {sizes:?}; bound {VISIBLE}");
            let (error, set_down) = sizes.iter().find(|(n, _)| *n == POP_CELLS).expect("POP_CELLS is a measured size").1;
            assert_eq!(set_down, 0, "{name}: a pool of {POP_CELLS} set a visible cell down");
            assert!(error <= VISIBLE, "{name}: a pool of {POP_CELLS} differs by {error} on screen (bound {VISIBLE})");
            // at the base repeat rate (8 a second) it is exact everywhere
            assert_eq!(held_walk::<POP_CELLS>(8.0, 30, &sty), (0.0, 0), "{name}");
        }
    }

    /// Hold Right on a row of `n` cells for at most `ms`, frame by frame as the loop does it (the
    /// pacing, the pending steps and the readiness check are the loop's own), then release and let the
    /// row settle. Answers the cell reached, when it was reached, the frames on which the focused cell
    /// was off screen, and the row.
    fn hold_right(n: usize, ms: u32, sty: &RowStyle) -> (usize, u32, usize, CardRow) {
        use crate::ui::{focus, hold, screen::Placed};
        let screen = Rect::new(0.0, 0.0, SCR_W, SCR_H);
        let placed = |i: usize, row: &CardRow| {
            let rect = tile_rect(i, sty.margin_x, sty.w + sty.gap, row.scroll_x(), 400.0, (sty.w, sty.h));
            Placed { rect, rest_rect: rect, clip: screen, index: Some(i as u32) }
        };
        let mut row = CardRow::new();
        let (mut pacer, mut pending) = (hold::Pacer::IDLE, hold::GridPending::IDLE);
        let (mut at, mut reached, mut hidden, mut before) = (0, 0, 0, None);
        for frame in 1.. {
            let held = (frame as f32 * DT * 1000.0) as u32;
            if held > ms || at + 1 == n { break }
            pending.add(pacer.due(true, held));
            let drawn = placed(at, &row);
            let still = before == Some((at, drawn.rect.x.to_bits()));
            before = Some((at, drawn.rect.x.to_bits()));
            if pending.take(focus::card_step_ready(still, Some(drawn), Some(Some(placed(at + 1, &row))), screen)) {
                at += 1;
                reached = held;
            }
            hold::set_shelf_pace(if held < hold::FIRST_REPEAT_MS { 0 } else { hold::steps_per_s(true, held) });
            row.update(n, Some(at), sty, DT);
            hidden += usize::from(!focus::shown(&placed(at, &row), screen));
        }
        hold::set_shelf_pace(0);
        for _ in 0..240 {
            row.update(n, Some(at), sty, DT);
        }
        (at, reached, hidden, row)
    }

    /// **The hold's acceleration sets the speed of a shelf, not its scroll.** Held to the end of 300
    /// cells, focus stays on screen on every frame and arrives within a second of the time the
    /// tiers alone would take.
    #[test]
    fn a_held_key_crosses_a_long_shelf_at_the_speed_of_its_tiers() {
        let _serial = nj_base::testlock::serial();
        let tiers = (0..).find(|&ms| crate::ui::hold::owed(true, ms) >= 299).unwrap();
        for (name, sty) in [("home", RowStyle::HOME), ("cast", RowStyle::CAST), ("episode", RowStyle::EPISODE)] {
            let (at, reached, hidden, _) = hold_right(300, 60_000, &sty);
            assert_eq!((at, hidden), (299, 0), "{name}: cell reached, frames with it off screen");
            assert!(reached <= tiers + 1000, "{name}: {reached} ms, the tiers take {tiers} ms");
        }
    }

    /// **A released shelf rests where single presses to the same cell leave it**, whatever the speed
    /// it was released at.
    #[test]
    fn a_released_shelf_rests_where_single_presses_leave_it() {
        let _serial = nj_base::testlock::serial();
        for (name, sty) in [("home", RowStyle::HOME), ("cast", RowStyle::CAST), ("episode", RowStyle::EPISODE)] {
            for ms in [300, 900, 3000, 5000, 9000] {
                let (at, _, _, held) = hold_right(300, ms, &sty);
                let mut pressed = CardRow::new();
                for cell in 0..=at {
                    for _ in 0..240 {
                        pressed.update(300, Some(cell), &sty, DT);
                    }
                }
                let off = (held.scroll_x() - pressed.scroll_x()).abs();
                assert!(off < 0.5, "{name}: held {ms} ms to cell {at}, rests {off} px away");
            }
        }
    }

    /// **Every row style leaves the pool room for every cell it can show**, plus four landing off
    /// screen — so a visible cell always has a slot, at any scroll. `max_visible_cells` is checked
    /// against the cells actually counted on screen over a sweep of scrolls.
    #[test]
    fn the_pool_holds_every_cell_a_row_can_show() {
        for (name, sty) in [("home", RowStyle::HOME), ("cast", RowStyle::CAST), ("episode", RowStyle::EPISODE),
            ("profiles", RowStyle::PROFILES), ("poster grid", crate::ui::poster_grid::STYLE)] {
            let most = max_visible_cells(&sty);
            for k in 0..400 {
                let scroll = k as f32 * 7.3;
                let shown = (0..200).filter(|&i| cell_on_screen(i, scroll, &sty)).count();
                assert!(shown <= most, "{name}: {shown} cells on screen at scroll {scroll}, bound {most}");
            }
            assert!(most + 4 <= POP_CELLS, "{name}: {most} visible cells leave the pool of {POP_CELLS} under four spare slots");
        }
    }

    /// **A cell's scale is pure arithmetic on its index.** It depends on nothing but the pool, so a
    /// cell far off screen answers its rest scale, and a settled focused cell is within a pixel of the
    /// focus scale its spring target is placed at, past the 24th cell too.
    #[test]
    fn a_settled_pop_is_within_a_pixel_of_its_spring_target_at_any_index() {
        for (sty, n) in [(RowStyle::HOME, 24usize), (RowStyle::CAST, 60)] {
            for focus in [0, 3, n - 1] {
                let mut row = CardRow::new();
                for _ in 0..240 {
                    row.update(n, Some(focus), &sty, DT);
                }
                let off = (row.scale(focus) - sty.focus_scale).abs() * sty.w.max(sty.h);
                assert!(off < 1.0, "cell {focus} rests {off}px from its spring target");
                assert_eq!(row.scale(focus + 1000), 1.0, "a cell far off screen answers its rest scale");
            }
        }
    }

    // ---- item 10: the focused title marquee -------------------------------------------------

    /// A run that already fits the budget never moves and never reports — the case that must cost
    /// the idle present gate nothing.
    #[test]
    fn a_title_that_fits_the_budget_never_moves() {
        assert_eq!(marquee_x(0.0, 100.0, 300.0), 0.0);
        assert_eq!(marquee_x(50_000.0, 100.0, 300.0), 0.0);
        assert!(!marquee_moving(0.0, 100.0, 300.0));
        assert!(!marquee_moving(50_000.0, 100.0, 300.0));
    }

    /// An over-wide run sits at rest for the whole hold beat: `t_ms < MARQUEE_HOLD_MS` must read
    /// zero offset and report no motion, so a title lands and holds still long enough to start
    /// reading before anything moves.
    #[test]
    fn an_overflowing_title_rests_before_it_glides() {
        let (w, budget) = (500.0, 300.0);
        assert_eq!(marquee_x(0.0, w, budget), 0.0);
        assert_eq!(marquee_x(MARQUEE_HOLD_MS - 1.0, w, budget), 0.0);
        assert!(!marquee_moving(0.0, w, budget));
        assert!(!marquee_moving(MARQUEE_HOLD_MS - 1.0, w, budget));
    }

    /// Past the hold beat it glides at the documented speed and reports motion — and the offset is
    /// monotone through the glide (no snap-back mid-cycle).
    #[test]
    fn an_overflowing_title_glides_at_the_documented_speed_and_reports_motion() {
        let (w, budget) = (500.0, 300.0);
        assert!(marquee_moving(MARQUEE_HOLD_MS + 1.0, w, budget));
        let a = marquee_x(MARQUEE_HOLD_MS + 100.0, w, budget);
        let b = marquee_x(MARQUEE_HOLD_MS + 600.0, w, budget);
        assert!(b > a, "the run must keep moving left through the glide");
        // 500ms of glide at 40px/s = 20px
        assert!((b - a - 20.0).abs() < 0.01, "got {} vs expected 20", b - a);
    }

    /// The cycle LOOPS: a full period (hold + the whole glide) must land back at the rest offset,
    /// exactly like the first cycle did — a marquee that drifted cycle to cycle would slowly
    /// desync its two drawn copies from the clip window.
    #[test]
    fn the_marquee_loops_cleanly() {
        let (w, budget) = (500.0, 300.0);
        let travel = w + MARQUEE_GAP;
        let glide_ms = travel / MARQUEE_SPEED * 1000.0;
        let period = MARQUEE_HOLD_MS + glide_ms;
        assert_eq!(marquee_x(period, w, budget), marquee_x(0.0, w, budget));
        assert_eq!(
            marquee_x(period + 50.0, w, budget),
            marquee_x(50.0, w, budget)
        );
        // just before the wrap the run has travelled (almost) the full distance
        let just_before = marquee_x(period - 0.001, w, budget);
        assert!(
            (just_before - travel).abs() < 0.1,
            "got {just_before} vs travel {travel}"
        );
    }

    /// [`marquee_clock`] restarts at zero the instant the focused text changes, and keeps
    /// advancing by real elapsed time (read off [`nj_machine::idle::now_ms`]) while it stays the
    /// same. `frame_begin` stands in for the real frame loop's own per-frame call, advancing the
    /// same clock `title_marquee` reads in production — nothing about `marquee_clock` itself is
    /// untestable now that it reads an absolute snapshot instead of summing a `dt` of its own.
    #[test]
    fn the_marquee_clock_restarts_when_the_focused_text_changes() {
        MARQUEE_KEY.with(|k| k.borrow_mut().clear());
        nj_machine::idle::frame_begin(0.0);
        assert_eq!(marquee_clock("Alpha"), 0.0, "first sight of a title starts at 0");
        nj_machine::idle::frame_begin(1.0 / 60.0);
        let t1 = marquee_clock("Alpha");
        assert!(t1 > 0.0, "the clock must advance while the title holds focus");
        nj_machine::idle::frame_begin(1.0 / 60.0);
        let t2 = marquee_clock("Alpha");
        assert!(t2 > t1, "and keep advancing frame over frame");
        assert_eq!(
            marquee_clock("Beta"),
            0.0,
            "a different focused title restarts the clock at 0"
        );
    }

    // ---- the glyph variant shares the marquee's clock and budget arithmetic -----------------

    /// A plain title gives up nothing to a glyph it does not have.
    #[test]
    fn a_plain_title_has_no_glyph_lead() {
        assert_eq!(glyph_lead(theme::size::LABEL, false), 0.0);
    }

    /// A glyph-led title's window is narrower by exactly the icon's size plus its gap — the same
    /// number [`title_marquee`]'s fitting and overflow branches both
    /// read, pinned once here instead of through a draw.
    #[test]
    fn a_glyph_led_title_gives_up_the_icon_plus_its_gap() {
        let sz = theme::size::LABEL;
        let lead = glyph_lead(sz, true);
        assert!(lead > 0.0, "a glyph must cost the window something");
        assert_eq!(lead, play_icon_size(sz) + PLAY_ICON_GAP);
    }

    /// The whole point of item 10 §b: a title that fits the PLAIN budget can still overflow the
    /// GLYPH-reduced one, so a Continue-Watching name that is merely long enough to have needed
    /// eliding before now marquees instead — the defect the owner reported ("the text does not
    /// animate" on a long Continue Watching title).
    #[test]
    fn a_title_that_fits_the_plain_budget_can_overflow_the_glyph_budget() {
        let sz = theme::size::LABEL;
        let lead = glyph_lead(sz, true);
        let full_budget = 300.0;
        let glyph_budget = full_budget - lead;
        let w = full_budget - lead * 0.5; // fits the plain window, not the glyph-reduced one
        assert!(w <= full_budget, "sanity: fits the plain budget");
        assert!(
            w > glyph_budget,
            "sanity: must overflow the glyph-reduced budget for this test to mean anything"
        );
        assert!(!marquee_moving(0.0, w, full_budget), "plain: still resting, not overflowing");
        assert!(
            marquee_moving(MARQUEE_HOLD_MS + 1.0, w, glyph_budget),
            "glyph: the same run overflows the narrower window and must glide"
        );
    }

    // ---- word-wrap is gone: the focused title is always exactly one line ---------------------

    /// [`TileLabel::height`] no longer varies with the row style at all — a shelf of long titles
    /// marquees in place rather than growing its label band, so every row in the app reserves the
    /// same fixed height for the same `caption` choice.
    #[test]
    fn the_label_height_is_fixed_regardless_of_row_style() {
        assert_eq!(TileLabel::height(true), UNDER_LABEL_H);
        assert!(TileLabel::height(false) < TileLabel::height(true));
    }

    /// [`TileLabel::own_height`] agrees with the free function for a label that carries whatever
    /// it carries.
    #[test]
    fn a_label_s_own_height_matches_its_caption() {
        let with_caption = TileLabel::titled("Title", "Caption");
        let without = TileLabel::title("Title");
        assert_eq!(with_caption.own_height(), TileLabel::height(true));
        assert_eq!(without.own_height(), TileLabel::height(false));
    }

    // ---- The collapsing label band -------------------------------------------------------------

    /// The two endpoints and the rung the collapsed one is derived from. `under_band(1)` has to be
    /// `UNDER_LABEL_H` exactly or a focused shelf is not the geometry every clearance test in the
    /// app was written against; `under_band(0)` has to leave the design system's REGION gap between
    /// a poster's bottom edge and the next section's heading, which is the claim
    /// [`LABEL_BAND_COLLAPSED`] makes and the only reason it is a subtraction.
    #[test]
    fn a_collapsed_shelf_still_leaves_the_region_gap_before_the_next_heading() {
        assert_eq!(under_band(1.0), UNDER_LABEL_H);
        assert_eq!(under_band(0.0), LABEL_BAND_COLLAPSED);
        // clamped, so a spring's overshoot (there is none here — it is critically damped — or a
        // caller's stray value) can never make a shelf taller than its focused self
        assert_eq!(under_band(1.4), UNDER_LABEL_H);
        assert_eq!(under_band(-0.2), LABEL_BAND_COLLAPSED);

        // a collapsed shelf: card bottom → the next section's heading cap top
        use crate::ui::consts::{CARD_DY, CARD_H, TITLE_DY, UNDER_LABEL_AIR};
        let pitch = ROW_PITCH_FIXED + under_band(0.0);
        let card_bottom = CARD_DY + CARD_H;
        let next_heading = pitch - TITLE_DY;
        assert_eq!(
            next_heading - card_bottom,
            crate::ui::theme::space::LG,
            "an unfocused shelf owes its neighbour one region gap and nothing more"
        );
        // …and that gap is exactly what the block's own trailing air grew into
        assert_eq!(
            LABEL_BAND_COLLAPSED + UNDER_LABEL_AIR,
            crate::ui::theme::space::LG
        );
    }

    /// The document is 74px shorter per unfocused shelf, and [`settled_top`] is the closed form of
    /// the running sum `Grid::layout` and `library::Layout` accumulate. One shelf open, always —
    /// so the whole column shifts by exactly [`BAND_OPEN`] at the shelves BELOW the focus and by
    /// nothing at all at the ones above it.
    #[test]
    fn only_the_shelves_below_the_focus_move_when_focus_walks_the_column() {
        let fixed = ROW_PITCH_FIXED;
        let collapsed = fixed + LABEL_BAND_COLLAPSED;
        assert_eq!(BAND_OPEN, UNDER_LABEL_H - LABEL_BAND_COLLAPSED);

        // focus on shelf 1 of 4
        for r in 0..=1 {
            assert_eq!(settled_top(r, Some(1), fixed), r as f32 * collapsed);
        }
        for r in 2..=4 {
            assert_eq!(
                settled_top(r, Some(1), fixed),
                r as f32 * collapsed + BAND_OPEN
            );
        }
        // walking 1 → 2 moves shelf 2 by nothing and shelf 3 by nothing: the open band simply
        // changes owner, and only the shelf BETWEEN the two ends moves
        assert_eq!(settled_top(2, Some(2), fixed), 2.0 * collapsed);
        assert_eq!(
            settled_top(3, Some(1), fixed),
            settled_top(3, Some(2), fixed)
        );
        // and with nothing focused at all the column is uniformly collapsed
        assert_eq!(settled_top(3, None, fixed), 3.0 * collapsed);
        // the old geometry is the degenerate case: every shelf open is `ROW_PITCH` apart
        assert_eq!(fixed + under_band(1.0), crate::ui::consts::ROW_PITCH);
    }

    /// **The animator obligation** (`ui/CLAUDE.md`): the band must report to the frame gate while it
    /// is travelling and stop reporting once it has arrived. An over-reporting one costs the whole
    /// present-gate saving with every `fps_floor` in the suite still green, so the REST half is the
    /// one that is only ever caught here.
    #[test]
    fn the_label_band_reports_while_it_opens_and_goes_quiet_once_it_has() {
        let _g = nj_base::testlock::serial();
        let mut row = CardRow::new();
        let sty = RowStyle::HOME;

        // opening: the very first step has to be seen by the gate
        let (_, moved) = nj_machine::idle::scoped_motion(|| {
            row.update(6, Some(0), &sty, 1.0 / 60.0);
        });
        assert!(moved, "an opening band must wake the present gate");
        assert!(row.band_expand() > 0.0);

        // …and it arrives
        for _ in 0..240 {
            row.update(6, Some(0), &sty, 1.0 / 60.0);
        }
        assert!((row.under_band() - UNDER_LABEL_H).abs() < 0.5);
        let (_, still) = nj_machine::idle::scoped_motion(|| {
            row.update(6, Some(0), &sty, 1.0 / 60.0);
        });
        assert!(!still, "a settled open band must not keep the panel awake");

        // and the same on the way back down
        for _ in 0..240 {
            row.update(6, None, &sty, 1.0 / 60.0);
        }
        assert!((row.under_band() - LABEL_BAND_COLLAPSED).abs() < 0.5);
        let (_, still) = nj_machine::idle::scoped_motion(|| {
            row.update(6, None, &sty, 1.0 / 60.0);
        });
        assert!(!still, "a settled collapsed band must not keep the panel awake");
    }
    /// The focused label's alignment and width are decided ONCE per focus move, not re-decided on
    /// every frame of the scroll glide. Moving right onto a tile that needs the row to scroll, the
    /// tile starts off to the right and glides left; judged against its LIVE screen position the
    /// block flipped between "centred" and "leading edge" (and re-sized, re-eliding the caption
    /// and flipping the title into its marquee) part-way through, which read as the label jumping.
    #[test]
    fn a_label_block_keeps_its_placement_through_the_scroll_glide() {
        for sty in [RowStyle::HOME, RowStyle::EPISODE] {
            let n = 14;
            let pitch = sty.w + sty.gap;
            for from in 0..n - 1 {
                let mut row = CardRow::new();
                for _ in 0..600 {
                    row.update(n, Some(from), &sty, 1.0 / 60.0);
                }
                let to = from + 1;
                let rect = Rect::new(sty.margin_x + to as f32 * pitch, 300.0, sty.w, sty.h);
                let mut seen = Vec::new();
                for _ in 0..120 {
                    row.update(n, Some(to), &sty, 1.0 / 60.0);
                    let p = Painter::root().translate(-row.scroll_x(), 0.0);
                    let at = place_label(p, rect, &sty, under_budget(&sty), row.settle_lag(n, to, &sty));
                    seen.push((at.centred, at.w));
                }
                let settled = *seen.last().unwrap();
                assert!(
                    seen.iter().all(|s| *s == settled),
                    "{}x{} → col {to}: placement changed mid-glide: {seen:?}",
                    sty.w, sty.h,
                );
            }
        }
    }
}

#[cfg(test)]
mod exact_rest_regressions {
    use super::*;
    #[test]
    fn a_released_card_lands_exactly_while_the_row_keeps_focus() {
        let dt = 1.0 / 60.0;
        for style in [RowStyle::HOME, RowStyle::EPISODE, RowStyle::CAST] {
            let mut row = CardRow::new();
            for _ in 0..60 { row.update(12, Some(3), &style, dt); }
            assert!(row.scale(3) > 1.0);
            for _ in 0..120 { row.update(12, Some(4), &style, dt); }
            assert_eq!(row.scale(3), 1.0, "a released cell must leave the focus shader exactly");
        }
    }

    /// Settings → Show titles for the length of a test (per test thread, see [`always_titles`]).
    struct TitlesOn;
    impl TitlesOn {
        fn new() -> Self {
            set_always_titles(true);
            TitlesOn
        }
    }
    impl Drop for TitlesOn {
        fn drop(&mut self) {
            set_always_titles(false);
        }
    }

    /// With every poster captioned every shelf holds the whole label band: focus moving onto a
    /// shelf moves nothing beneath it, and the focused caption is on screen from the first frame.
    #[test]
    fn with_every_poster_captioned_no_shelf_opens_or_closes() {
        let _on = TitlesOn::new();
        assert_eq!(under_band(0.0), UNDER_LABEL_H);
        assert_eq!(under_band(1.0), UNDER_LABEL_H);
        assert_eq!(band_open(), 0.0);
        assert_eq!(band_reveal(0.0), 1.0, "nothing to wait for: the room is already there");
        for r in 0..6 {
            assert_eq!(settled_top(r, None, ROW_PITCH_FIXED), settled_top(r, Some(0), ROW_PITCH_FIXED));
        }
        assert_eq!(settled_top(1, None, ROW_PITCH_FIXED), crate::ui::consts::ROW_PITCH);
        let mut row = CardRow::new();
        for _ in 0..90 { row.update(12, Some(3), &RowStyle::HOME, 1.0 / 60.0); }
        assert_eq!(row.under_band(), UNDER_LABEL_H);
    }

    /// Each title keeps inside its own card, less [`RESTING_TITLE_PAD`] a side — an unfocused one
    /// elided, the focused one's block exactly as wide (it marquees inside that width) — so two
    /// neighbours' titles never touch.
    #[test]
    fn with_every_poster_captioned_each_title_keeps_inside_its_own_card() {
        use nj_machine::machine::Measure;
        let _on = TitlesOn::new();
        let measure = &nj_base::fontcov::advances::ShippedMeasure;
        let sty = RowStyle::HOME;
        let long = "Wallace & Gromit: The Curse of the Were-Rabbit";
        for x in [MARGIN_X, 700.0, SCR_W - MARGIN_X - CARD_W] {
            let rect = Rect::new(x, 300.0, sty.w, sty.h);
            for title in [long, "Up"] {
                let drawn = crate::ui::draw_census::capture_runs(|| {
                    resting_title(Painter::recording(), rect, 1.0, &sty, title, measure)
                });
                assert_eq!(drawn.len(), 1);
                let run = &drawn[0];
                let w = measure.width_str(&run.text, run.size, run.bold);
                assert!(run.at.x >= rect.x + RESTING_TITLE_PAD - 0.01, "{title} at {x}");
                assert!(run.at.x + w <= rect.x + rect.w - RESTING_TITLE_PAD + 0.01, "{title} at {x}");
                assert!((run.at.x + w * 0.5 - rect.cx()).abs() < 0.5, "centred on its card");
                assert_eq!(run.text != title, title == long, "only the long title is elided");
            }
            let at = place_label(Painter::root(), rect, &sty, under_budget(&sty), 0.0);
            assert!(at.centred);
            assert!(at.x >= rect.x + RESTING_TITLE_PAD - 0.01);
            assert!(at.x + at.w <= rect.x + rect.w - RESTING_TITLE_PAD + 0.01);
        }
    }

    /// Off (the default), nothing changes: no title under an unfocused tile, the focused label may
    /// reach into its neighbours, and an unfocused shelf closes its band.
    #[test]
    fn with_titles_off_only_the_focused_tile_is_captioned() {
        let measure = &nj_base::fontcov::advances::ShippedMeasure;
        let sty = RowStyle::HOME;
        let rect = Rect::new(700.0, 300.0, sty.w, sty.h);
        let drawn = crate::ui::draw_census::capture_runs(|| {
            resting_title(Painter::recording(), rect, 1.0, &sty, "Up", measure)
        });
        assert!(drawn.is_empty());
        assert!(under_budget(&sty) > sty.w);
        assert_eq!(under_band(0.0), LABEL_BAND_COLLAPSED);
        assert_eq!(band_open(), BAND_OPEN);
    }
}
