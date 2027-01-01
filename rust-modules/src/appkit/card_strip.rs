//! **The card strip over the transport**: one horizontal row of cards (a 16:9 picture over two
//! lines of text) that the player's overlays open from the row under the transport. LEFT/RIGHT move,
//! the focused card stays in the second slot, and OK is the owner's. What a card shows is handed in
//! ([`StripCard`]): the Chapters strip (`appkit/chapters_panel.rs`), the Channels strip
//! (`appkit/channels_panel.rs`) and the Episodes strip (`appkit/episodes_panel.rs`) are its users.
#![allow(dead_code)]
use crate::ui::consts::{MARGIN_X, SCR_W};
use crate::ui::frame::Budget;
use crate::ui::geom::IndexElem;
use nj_machine::machine::{Cx, EntryId, FocusKey, GroupId, Host};
use crate::ui::screen::{
    Activate, At, AxisMask, Dir, DrawFrame, EdgeRule, ElemKind, Focusable, GroupKind, GroupSpec,
    Hover, Part, Placed, Seat, Step, Stop,
};
use crate::ui::theme;
use crate::ui::widgets::{self, Art, PosterMark};
use crate::ui::{Painter, Rect, Spring};
use std::ffi::CString;
use std::os::raw::c_int;

const CARD_W: f32 = 288.0;
const CARD_H: f32 = 162.0; // 16:9 still
const CARD_GAP: f32 = 24.0;
const CARD_TOP: f32 = 684.0; // thumbnail top — name/time fit above the tabs (SCR_H-128)
const CARD_RAD: f32 = 10.0;
/// Focus rim on the selected chapter. The card family's resting sheen ([`theme::CARD_SHEEN`] .22 /
/// 1px) washes out over the hardware video plane the same way an unkeyed control's edge did — pure
/// white and a thicker stroke are what keep "which card" readable from the couch while scrolling.
/// Colour is the unkeyed focus edge ([`theme::CONTROL_RIM_FOCUS_UNKEYED`]); width is deliberately a
/// step over that control's 1.25 so a 288-wide still reads as selected, not merely edged.
const FOCUS_RING_W: f32 = 2.5;
use crate::ui::widgets::CARD_FOCUS_SCALE;
/// The disc that marks the card of what plays now, and its distance from the card's corner.
const MARK_D: f32 = 36.0;
const MARK_INSET: f32 = 10.0;

/// What one card shows: its picture, and the two lines under it.
pub(crate) struct StripCard<'a> {
    pub(crate) art: Art<'a>,
    pub(crate) title: String,
    pub(crate) detail: String,
    /// The card is what plays now; it wears a mark in its corner.
    pub(crate) marked: bool,
    /// Whether the viewer has watched it, and how much of it, on the picture as on the title's page.
    pub(crate) seen: PosterMark,
    pub(crate) progress: Option<f32>,
}

/// The strip's whole state, owned by the container that mounts the panel — the modal PHASE and
/// the appear spring belong to `ui::containers::modal::ModalStack`, not to this struct; `draw`
/// takes the appear fraction as a parameter.
pub(crate) struct CardStripState {
    sel: c_int,
    scroll: Spring, // horizontal scroll offset (px)
    scale: Spring,  // focused-card pop (springs 1.0 → FOCUS_SCALE on each move)
}

impl CardStripState {
    /// Open on card `sel`, already scrolled to it.
    pub(crate) fn at(sel: usize) -> Self {
        let sel = sel as c_int;
        Self {
            sel,
            scroll: Spring::at(scroll_target(sel)),
            scale: Spring::at(1.0), // pop in
        }
    }

    /// The highlighted card, for the focus probe (`crate::focusprobe`). The strip's LEFT/RIGHT
    /// moves this and nothing else, so the fingerprint is blind to it without a reader.
    pub(crate) fn sel(&self) -> c_int {
        self.sel
    }

    /// **Write back the engine's own focus cursor** (restructure phase 12): the Row group
    /// [`CardStripPart`] answers is the source of geometry, but the ENGINE owns the current
    /// element (§7.3 step 5) — the owner's `step` is the only place that mutates in response to a
    /// `FocusMoved`, and this is `screens::player::overlay::PlayerOverlayScreen::step`'s write.
    /// Re-pops the card on an actual change.
    pub(crate) fn set_sel(&mut self, i: c_int) {
        if i != self.sel {
            self.scale.jump(1.0); // re-pop the newly-focused card
        }
        self.sel = i;
    }

    /// Step the springs over `count` cards; `probes` name them for `ui::anim::probe` (scroll, scale).
    pub(crate) fn update(&mut self, dt: f32, count: usize, probes: [&'static str; 2]) {
        // What the strip indexes can be replaced under it (a new play), so re-clamp rather than
        // spring the scroll toward a slot that no longer exists (which culls every card and leaves
        // an empty panel). The readers are `.get()`-based, so this is about the strip staying
        // coherent, not about safety.
        let sel = self.sel.min((count as c_int - 1).max(0));
        self.sel = sel;
        let sctgt = scroll_target(sel);
        self.scroll.step(sctgt, 220.0, dt);
        crate::ui::anim::probe(probes[0], self.scroll.pos, self.scroll.vel, sctgt, dt);
        self.scale.step(CARD_FOCUS_SCALE, 300.0, dt);
        crate::ui::anim::probe(probes[1], self.scale.pos, self.scale.vel, CARD_FOCUS_SCALE, dt);
    }

    /// Draw `count` cards; `card` is asked only for the ones in view, so only those load a picture.
    pub(crate) fn draw<'a>(
        &self,
        appear: f32,
        measure: &dyn nj_machine::machine::Measure,
        count: usize,
        mut card: impl FnMut(usize) -> StripCard<'a>,
    ) {
        let scroll = self.scroll.pos;
        let scale = self.scale.pos;
        // reproduces exactly what `Popover::painter(0.0, 20.0)` (no scrim + `content_painter(20.0)`)
        // used to draw, translated further by the strip's own horizontal scroll.
        let p = crate::ui::Painter::root()
            .alpha(appear)
            .translate(0.0, crate::ui::popover::Popover::RISE * (1.0 - appear))
            .translate(-scroll, 0.0);

        // the second line uses SECONDARY (not the dim TERTIARY): it's drawn straight over the video,
        // where the dim grey washed out even up close. SECONDARY matches the (readable) title grey;
        // the title still leads by size (LABEL vs CAPTION) + bold.
        let dimc = theme::TEXT_SECONDARY;
        for i in in_view(count, scroll) {
            let x = MARGIN_X + i as f32 * (CARD_W + CARD_GAP);
            let shown = card(i);
            let focused = i as c_int == self.sel;
            let frame = Rect::new(x, CARD_TOP, CARD_W, CARD_H);
            let pop = if focused { crate::ui::widgets::pop_factor(scale, CARD_FOCUS_SCALE) } else { 0.0 };
            crate::ui::widgets::card(p, frame, shown.art, CARD_RAD, focused, scale, pop);
            let drawn = if focused { frame.scaled(scale) } else { frame };
            if shown.seen != PosterMark::None {
                widgets::art_scrim(p, drawn, CARD_RAD, widgets::STILL_SCRIM_H_1, widgets::STILL_SCRIM_A);
            }
            if shown.seen == PosterMark::Watched {
                widgets::still_line(p, drawn, shown.seen, "", "", false, false, measure);
            }
            if let Some(frac) = shown.progress {
                // the rim takes the edge of the focused card, so its bar stands on the rim
                let rim = if focused { FOCUS_RING_W } else { 0.0 };
                widgets::progress_bar(p, drawn, CARD_RAD, 5.0 + rim, frac);
            }
            if focused {
                // Same scaled frame `card()` draws into, so the rim rides the focus pop rather than
                // lagging a resting box. Full strength whenever focused — the pop already animates the
                // geometry; fading the rim with it would blank the selection mark on every LEFT/RIGHT.
                p.rring(drawn, CARD_RAD, FOCUS_RING_W, theme::CONTROL_RIM_FOCUS_UNKEYED);
            }
            if shown.marked {
                let disc = Rect::new(drawn.x + MARK_INSET, drawn.y + MARK_INSET, MARK_D, MARK_D);
                p.rrect(disc, MARK_D * 0.5, MARK_D * 0.5, theme::ACCENT);
                crate::ui::icons::draw(p, crate::ui::icons::Icon::Play, disc.inset(MARK_D * 0.25), theme::INK_ON_ACCENT);
            }
            // the two lines beneath the card
            let ty = CARD_TOP + CARD_H + 26.0;
            let titc = if focused { theme::TEXT_PRIMARY } else { theme::TEXT_SECONDARY };
            let fit = |text: &str, sz: c_int, bold: bool| {
                CString::new(nj_gfx::text::elide_by(text, CARD_W, false, |t| measure.width_str(t, sz, bold))).ok()
            };
            if let Some(tc) = fit(&shown.title, theme::size::LABEL, true) {
                p.text(tc.as_ptr(), x, ty, theme::size::LABEL, titc, 0, 1);
            }
            if let Some(sc) = fit(&shown.detail, theme::size::CAPTION, false) {
                p.text(sc.as_ptr(), x, ty + 34.0, theme::size::CAPTION, dimc, 0, 0);
            }
        }
    }
}

/// The top of the row, the focused card's pop included.
pub(crate) fn top() -> f32 {
    CARD_TOP - CARD_H * (CARD_FOCUS_SCALE - 1.0) * 0.5
}

/// The cards of `count` that are on screen at `scroll` (the shared cull primitive), found from the scroll and
/// not by a walk over all of them.
fn in_view(count: usize, scroll: f32) -> impl Iterator<Item = usize> {
    let shown = move |i: &usize| crate::ui::on_axis(card_rect(*i, scroll).x, CARD_W, SCR_W, 0.0);
    let first = ((scroll - MARGIN_X) / (CARD_W + CARD_GAP)).max(0.0) as usize;
    (first..count).skip_while(move |i| !shown(i)).take_while(shown)
}

fn scroll_target(sel: c_int) -> f32 {
    // pin the focused card to the 2nd slot (like the episode picker)
    if sel > 1 {
        (sel as f32 - 1.0) * (CARD_W + CARD_GAP)
    } else {
        0.0
    }
}

/// A card's on-screen rect at `scroll` — the same formula [`CardStripState::draw`] paints at
/// (`MARGIN_X + i*(CARD_W+CARD_GAP)`, translated by `-scroll`, exactly as the draw's own painter
/// cascade does), so a stop registered from it lands on the pixel the card was drawn at.
fn card_rect(i: usize, scroll: f32) -> Rect {
    Rect::new(MARGIN_X + i as f32 * (CARD_W + CARD_GAP) - scroll, CARD_TOP, CARD_W, CARD_H)
}

/// The strip's own clip — every card's stop is bounded to it, matching the cull test
/// [`CardStripState::draw`] runs per card (`crate::ui::on_axis`).
fn strip_extent() -> Rect {
    Rect::new(0.0, CARD_TOP, SCR_W, CARD_H)
}

fn step_index<K: IndexElem>(entry: EntryId, k: FocusKey<K>, dir: Dir, n: usize) -> Step<K> {
    let Some(i) = k.elem.index() else {
        return Step::Edge;
    };
    let i = i as usize;
    match dir {
        Dir::Left if i > 0 => Step::Move(FocusKey { entry, elem: K::of_index(i as u32 - 1) }),
        Dir::Right if i + 1 < n => Step::Move(FocusKey { entry, elem: K::of_index(i as u32 + 1) }),
        _ => Step::Edge,
    }
}

fn clamp_index<K: IndexElem>(entry: EntryId, want: FocusKey<K>, n: usize) -> FocusKey<K> {
    let i = want.elem.index().unwrap_or(0) as usize;
    FocusKey {
        entry,
        elem: K::of_index(i.min(n.saturating_sub(1)) as u32),
    }
}

/// **The Engine-shaped view of this strip** (restructure phase 12): one horizontal `Row` focus
/// group over the cards, built fresh by `screens::player::overlay::PlayerOverlayScreen`
/// each frame from a `&CardStripState` — the same borrowed-view shape `ui::table_screen::TablePart`
/// and `ui::geom::Shelf` use for every other list-shaped component, so the strip answers the same
/// [`Focusable`]/[`Part`] query protocol every other screen does.
///
/// **`state` is a SHARED reference** — every [`Focusable`] method here is a pure read (`&self`),
/// and the owning screen's own `Focusable` impl only ever has `&self` too (§7.1: "the engine never
/// mutates a screen"), so a mutable field would make this type unconstructable from there. The
/// actual paint (`CardStripState::draw`) stays a direct call on the owned `Panel` from
/// `PlayerOverlayScreen::draw`'s `&mut self`; [`Part::draw`] below only registers stops.
pub(crate) struct CardStripPart<'a> {
    pub(crate) state: &'a CardStripState,
    pub(crate) entry: EntryId,
    pub(crate) group: GroupId,
    /// how many cards there are for THIS query, read by the owner from its host's views — passed
    /// in so the part is generic over any [`Host`], not over the application's traits (which live
    /// in `screens::registry`, a layer above this one)
    pub(crate) count: usize,
}

impl<H: Host> Focusable<H> for CardStripPart<'_>
where
    H::Elem: IndexElem,
{
    fn groups(&self, _cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        let nn = self.count;
        if nn == 0 {
            return;
        }
        out.push(GroupSpec {
            id: self.group,
            kind: GroupKind::Row { wrap: false },
            seat: Seat::Nearest,
            reachable: AxisMask::HORIZONTAL,
            // UP is swallowed (no group above, as the old ladder's `_ => {}` left it); DOWN drops
            // focus back onto the HUD tabs, which only the owning screen can do —
            // `overlay.rs`'s `Key::Down => … FocusTabs`.
            edge: [EdgeRule::Stop, EdgeRule::Screen, EdgeRule::Stop, EdgeRule::Stop],
            extent: strip_extent(),
            len: nn,
            elem: ElemKind::Card,
        });
    }
    fn group_of(&self, key: &H::Elem, _cx: &Cx<'_, H>) -> Option<GroupId> {
        ((key.index()? as usize) < self.count).then_some(self.group)
    }
    fn neighbour(&self, key: FocusKey<H::Elem>, dir: Dir, _cx: &Cx<'_, H>) -> Step<H::Elem> {
        step_index(self.entry, key, dir, self.count)
    }
    fn place(&self, key: &H::Elem, _cx: &Cx<'_, H>, _at: At) -> Option<Placed> {
        let i = key.index()? as usize;
        if i >= self.count {
            return None;
        }
        let rect = card_rect(i, self.state.scroll.pos);
        Some(Placed {
            rect,
            rest_rect: rect,
            clip: strip_extent(),
            index: Some(i as u32),
        })
    }
    fn reconcile(&self, want: FocusKey<H::Elem>, _cx: &Cx<'_, H>) -> FocusKey<H::Elem> {
        clamp_index(self.entry, want, self.count)
    }
    fn seat(&self, _g: GroupId, _from: Placed, _cx: &Cx<'_, H>) -> FocusKey<H::Elem> {
        FocusKey {
            entry: self.entry,
            elem: H::Elem::of_index(self.state.sel.max(0) as u32),
        }
    }
}

impl<H: Host> Part<H> for CardStripPart<'_>
where
    H::Elem: IndexElem,
{
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, H>) {}
    /// Registers the stop of every card in view (§7.6); the strip's own paint happens directly on the owned
    /// `CardStripState` from `PlayerOverlayScreen::draw` (see the struct doc above).
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>, _rect: Rect) {
        // Every card in view is a stop (rule 11: hover parks, a click activates) — registered in ROOT
        // space because `card_rect` already resolves the strip's own scroll offset, exactly as
        // `TablePart::draw` registers a table's already-absolute row rects.
        let p = Painter::root();
        for i in in_view(self.count, self.state.scroll.pos) {
            f.stop(
                p,
                Stop {
                    key: FocusKey {
                        entry: self.entry,
                        elem: H::Elem::of_index(i as u32),
                    },
                    rect: card_rect(i, self.state.scroll.pos),
                    rest_rect: card_rect(i, self.state.scroll.pos),
                    clip: strip_extent(),
                    hover: Hover::Focus,
                    activate: Activate::Direct,
                },
            );
        }
    }
}

#[cfg(test)]
mod focus_tests {
    use super::*;
    use nj_machine::machine::{FocusRead, InputOwner, PressRead, Tick};

    struct HostFixture;
    impl Host for HostFixture {
        type Arg = crate::ui::fixture::FixtureArg;
        type Fx = crate::ui::fixture::FixtureFx;
        type Msg = crate::ui::fixture::FixtureMsg;
        type Elem = u32;
        type Views<'a> = ();
        type Init = crate::ui::fixture::FixtureInit;
        type Memory = ();
    }

    fn with_cx<R>(entry: EntryId, test: impl FnOnce(&Cx<'_, HostFixture>) -> R) -> R {
        let measure = crate::ui::fixture::FixtureMeasure;
        test(&Cx {
            views: (),
            tick: Tick::default(),
            measure: &measure,
            focus: FocusRead::default(),
            press: PressRead::default(),
            owner: InputOwner::Entry(entry),
        })
    }

    /// **The pure geometric core, independent of the live playing item**: LEFT/RIGHT step by one,
    /// clamped at both ends, matching the strip's no-wrap rule.
    #[test]
    fn left_right_step_by_one_and_clamp_at_both_ends() {
        let e = EntryId(9);
        let step = |i: u32, dir: Dir| match step_index::<u32>(e, FocusKey { entry: e, elem: i }, dir, 5) {
            Step::Move(k) => Some(k.elem),
            Step::Edge => None,
        };
        assert_eq!(step(0, Dir::Right), Some(1));
        assert_eq!(step(4, Dir::Right), None, "the last card does not wrap");
        assert_eq!(step(0, Dir::Left), None, "the first card does not wrap");
        assert_eq!(step(2, Dir::Left), Some(1));
        // Up/Down never move within the strip — they are the screen's own edge handling.
        assert!(matches!(
            step_index::<u32>(e, FocusKey { entry: e, elem: 2 }, Dir::Up, 5),
            Step::Edge
        ));
    }

    /// A cursor past the end of a shorter (replaced) list settles onto the last card,
    /// mirroring [`CardStripState::update`]'s own re-clamp of `sel`.
    #[test]
    fn an_out_of_range_cursor_clamps_to_the_last_card() {
        let e = EntryId(9);
        let got = clamp_index::<u32>(e, FocusKey { entry: e, elem: 99 }, 5);
        assert_eq!(got.elem, 4);
        assert_eq!(clamp_index::<u32>(e, FocusKey { entry: e, elem: 0 }, 0).elem, 0);
    }

    /// A card's placed rect is exactly the strip's own draw formula, so a stop built from it
    /// lands on the pixel the card was painted at.
    #[test]
    fn a_cards_rect_matches_the_draw_formula() {
        let r = card_rect(2, 40.0);
        assert_eq!(r.x, MARGIN_X + 2.0 * (CARD_W + CARD_GAP) - 40.0);
        assert_eq!(r.y, CARD_TOP);
        assert_eq!(r.w, CARD_W);
        assert_eq!(r.h, CARD_H);
    }

    /// `Focusable::place`/`group_of`/`reconcile` agree with the pure helpers above through the
    /// real trait dispatch, over `HostFixture` — the same shape the already-converted screens are
    /// host-tested with (`ItemMenuScreen`'s `HostFixture`/`with_cx`).
    #[test]
    fn the_focusable_impl_dispatches_to_the_same_pure_geometry() {
        let e = EntryId(3);
        let st = CardStripState::at(1);
        let part = CardStripPart { state: &st, entry: e, group: GroupId(0), count: 3 };
        with_cx(e, |cx| {
            let placed = <CardStripPart as Focusable<HostFixture>>::place(&part, &0u32, cx, At::Drawn)
                .expect("the first card is placed");
            let want = card_rect(0, 0.0);
            assert_eq!((placed.rect.x, placed.rect.y), (want.x, want.y));
            assert_eq!(<CardStripPart as Focusable<HostFixture>>::group_of(&part, &0u32, cx), Some(GroupId(0)));
            assert_eq!(<CardStripPart as Focusable<HostFixture>>::group_of(&part, &3u32, cx), None);
        });
    }

    /// A tick and a bar can be read on a light picture too: both stand on the scrim that they have on the
    /// title's page. The rim of the focused card is drawn last, and a card without either has no scrim.
    #[test]
    fn a_tick_and_a_bar_stand_on_a_scrim() {
        // the draw census's names for what `Painter` is asked to draw
        const SCRIM: u64 = 21;
        const BAR: u64 = 2;
        const RIM: u64 = 3;
        let drawn = |seen, progress, sel| {
            let strip = CardStripState::at(sel);
            let card = |_| StripCard { art: Art::Thumb { sid: 0, key: "", res: (480, 270) }, title: String::new(),
                detail: String::new(), marked: false, seen, progress };
            let all = crate::ui::draw_census::capture(|| crate::ui::record_walk(|| strip.draw(1.0, &crate::ui::fixture::FixtureMeasure, 2, card)));
            all.into_iter().filter(|(tag, r)| [SCRIM, BAR, RIM].contains(tag) && r.x < MARGIN_X + CARD_W * 0.5)
                .map(|(tag, _)| tag).collect::<Vec<_>>()
        };
        for (sel, rim) in [(0, vec![RIM]), (1, vec![])] {
            let with = |under: &[u64]| [under, &rim].concat();
            assert_eq!(drawn(PosterMark::None, None, sel), with(&[]));
            assert_eq!(drawn(PosterMark::Watched, None, sel), with(&[SCRIM]), "watched, focus on {sel}");
            assert_eq!(drawn(PosterMark::InProgress, Some(0.5), sel), with(&[SCRIM, BAR, BAR]), "begun, focus on {sel}");
        }
    }

    /// A list of several hundred cards asks for the ones in view only.
    #[test]
    fn a_long_list_draws_only_the_cards_in_view() {
        let shown: Vec<usize> = in_view(600, scroll_target(300)).collect();
        assert!(shown.contains(&300), "{shown:?}");
        assert!(shown.len() <= (SCR_W / (CARD_W + CARD_GAP)) as usize + 2, "{shown:?}");
    }
}
