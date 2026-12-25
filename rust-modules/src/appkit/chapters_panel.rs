//! In-player Chapters strip: a horizontal row of chapter cards (thumbnail + name + timestamp) over
//! the transport, opened from the HUD's Chapters tab. LEFT/RIGHT pick a chapter, OK seeks to its
//! start. Card layout mirrors the detail-page episode picker; modal wiring mirrors info_panel.
//!
//! Data comes from the PLAYING leaf (`metadata::playing_chapters`, loaded with `?includeChapters=1`
//! on the same fetch the track store already makes), never from `metadata::current()` — the same
//! identity rule `appkit/track_menu.rs` and `appkit/skip_pill.rs` state. Reading `current()` is what made
//! the Chapters tab vanish for every episode started from a show detail page: `current()` is then
//! the SHOW, and a show container carries no `Chapter[]`.
#![allow(dead_code)]
use crate::metadata;
use crate::ui::card_row::{self, CardAt, CardRow, Face, LabelPlace, RowStyle, Shelf, TileLabel};
use crate::ui::consts::SCR_W;
use crate::ui::frame::Budget;
use crate::ui::geom::IndexElem;
use nj_machine::machine::{Cx, EntryId, FocusKey, GroupId, Host};
use crate::ui::screen::{
    Activate, At, AxisMask, Dir, DrawFrame, EdgeRule, ElemKind, Focusable, GroupKind, GroupSpec,
    Hover, Part, Placed, Seat, Step, Stop,
};
use crate::ui::theme;
use crate::ui::widgets::Art;
use crate::ui::{Painter, Rect};
use std::ffi::CString;
use std::os::raw::c_int;

/// The top of the stills: their names and times fit above the tabs.
const TOP: f32 = 684.0;
/// From the capitals of a name to the line of its time.
const TIME_DY: f32 = 28.0;
/// A chapter's still. Its name and time are always under it.
const STYLE: RowStyle = RowStyle { radius: 10.0, text_h: 0.0, ..RowStyle::sized(288.0, 162.0) };
/// Focus rim on the selected chapter. The card family's resting sheen ([`theme::CARD_SHEEN`] .22 /
/// 1px) washes out over the hardware video plane the same way an unkeyed control's edge did — pure
/// white and a thicker stroke are what keep "which chapter" readable from the couch while scrolling.
/// Colour is the unkeyed focus edge ([`theme::CONTROL_RIM_FOCUS_UNKEYED`]); width is deliberately a
/// step over that control's 1.25 so a 288-wide still reads as selected, not merely edged.
const CH_FOCUS_RING_W: f32 = 2.5;

/// The strip's whole state, owned by the container that mounts this panel — the modal PHASE and
/// the appear spring belong to `ui::containers::modal::ModalStack` now, not to this struct; `draw`
/// takes the appear fraction as a parameter instead of stepping its own `Popover`.
pub(crate) struct ChaptersState {
    sel: c_int,
    row: CardRow,
}

impl ChaptersState {
    /// focus the chapter that contains the current playhead
    pub(crate) fn new(meta: metadata::MetadataView<'_>) -> Self {
        let pos_ms = crate::player::playpos_ns() / 1_000_000;
        let sel = chapters(meta)
            .iter()
            .rposition(|c| c.start_ms <= pos_ms)
            .unwrap_or(0) as c_int;
        let mut row = CardRow::new();
        row.restore_scroll((sel as f32 - 1.0) * STYLE.pitch(), chapters(meta).len(), &STYLE);
        ChaptersState { sel, row }
    }

    /// The strip as this frame places it; `press` is the live press on the selected still.
    fn cards(&self, count: usize, press: f32) -> Shelf<'_> {
        Shelf::new(&self.row, STYLE, count, TOP, usize::try_from(self.sel).ok(), press)
    }

    /// The highlighted chapter, for the focus probe (`crate::focusprobe`). The strip's LEFT/RIGHT
    /// arm in `app.rs` moves this and nothing else, so the fingerprint is blind to it without a
    /// reader.
    pub(crate) fn sel(&self) -> c_int {
        self.sel
    }

    /// **Write back the engine's own focus cursor** (restructure phase 12): the Row group
    /// [`ChaptersPart`] answers is the source of geometry, but the ENGINE owns the current
    /// element (§7.3 step 5) — the owner's `step` is the only place that mutates in response to a
    /// `FocusMoved`, and this is `screens::player::overlay::PlayerOverlayScreen::step`'s write.
    pub(crate) fn set_sel(&mut self, i: c_int) {
        self.sel = i;
    }

    /// seek target (nanoseconds) for the focused chapter, or -1 if none.
    pub(crate) fn on_ok(&self, meta: metadata::MetadataView<'_>) -> i64 {
        let s = self.sel;
        chapters(meta)
            .get(s.max(0) as usize)
            .map(|c| c.start_ms * 1_000_000)
            .unwrap_or(-1)
    }

    pub(crate) fn update(&mut self, dt: f32, meta: metadata::MetadataView<'_>) {
        // The store this indexes belongs to the PLAYING item and a new play retires it, so re-clamp
        // rather than spring the scroll toward a slot that no longer exists (which culls every card
        // and leaves an empty panel). `on_ok`/`draw` are `.get()`-based, so this is about the strip
        // staying coherent, not about safety.
        let sel = self.sel.min((n(meta) - 1).max(0));
        self.sel = sel;
        self.row.update(chapters(meta).len(), usize::try_from(sel).ok(), &STYLE, dt);
    }

    pub(crate) fn draw(
        &mut self,
        ps: &crate::route::PlaybackSession,
        appear: f32,
        press: f32,
        measure: &dyn nj_machine::machine::Measure,
        meta: metadata::MetadataView<'_>,
    ) {
        let chs = chapters(meta);
        if chs.is_empty() {
            return;
        }
        // reproduces exactly what `Popover::painter(0.0, 20.0)` (no scrim + `content_painter(20.0)`)
        // used to draw.
        let p = crate::ui::Painter::root()
            .alpha(appear)
            .translate(0.0, crate::ui::popover::Popover::RISE * (1.0 - appear));
        let sid = crate::route::item_sid(crate::route::cur_sid(ps)).raw();
        let face = |i: usize| chs.get(i).map(|ch| Face {
            art: Art::Thumb { sid, key: &ch.thumb, res: (480, 270) }, resume: None,
        });
        self.cards(chs.len(), press).draw(p, measure, face, |_| TileLabel::default(), |p, i, at, focused| caption(p, &chs[i], at, focused, measure));
    }
}

/// The rim of the selected still, and the name and time under every one.
fn caption(p: Painter, ch: &metadata::Chapter, at: &CardAt, focused: bool, measure: &dyn nj_machine::machine::Measure) {
    if focused {
        // Full strength whenever focused — the pop already animates the geometry; fading the rim with
        // it would blank the selection mark on every LEFT/RIGHT.
        p.rring(at.rect(), STYLE.radius, CH_FOCUS_RING_W, theme::CONTROL_RIM_FOCUS_UNKEYED);
    }
    let (x, y) = (at.stands().x, at.rest.y + STYLE.text_top());
    let name = if ch.title.trim().is_empty() {
        nj_platform::i18n::msg::widgets_chapters_number(ch.index as i64)
    } else {
        ch.title.clone()
    };
    card_row::draw_name(p, &name, LabelPlace::from(x, STYLE.w), y, theme::size::LABEL, focused, measure);
    // SECONDARY and not the dim TERTIARY: it is drawn straight over the video, where the dim grey
    // washes out even up close. The name still leads by size and weight.
    if let Ok(time) = CString::new(crate::ui::fmt::clock(ch.start_ms)) {
        p.text(time.as_ptr(), x, y + TIME_DY, theme::size::CAPTION, theme::TEXT_SECONDARY, 0, 0);
    }
}

fn chapters<'a>(meta: metadata::MetadataView<'a>) -> &'a [metadata::Chapter] {
    meta.playing_chapters()
}
fn n(meta: metadata::MetadataView<'_>) -> c_int {
    chapters(meta).len() as c_int
}
/// whether the PLAYING item has chapters — drives showing/hiding the Chapters tab
pub(crate) fn has_chapters(meta: metadata::MetadataView<'_>) -> bool {
    n(meta) > 0
}
/// how many chapters the PLAYING item has — what the owning screen reads from its host's metadata
/// view and hands to [`ChaptersPart::count`], so this widget never names the host's trait
pub(crate) fn chapter_count(meta: metadata::MetadataView<'_>) -> usize {
    n(meta) as usize
}

/// The strip's own clip — every card's stop is bounded to it, matching the cull test
/// [`ChaptersState::draw`] runs per card (`crate::ui::on_axis`).
fn strip_extent() -> Rect {
    Rect::new(0.0, TOP, SCR_W, STYLE.h)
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
/// group over the chapter cards, built fresh by `screens::player::overlay::PlayerOverlayScreen`
/// each frame from a `&ChaptersState` — the same borrowed-view shape `ui::table_screen::TablePart`
/// uses for a table, so the strip answers the same
/// [`Focusable`]/[`Part`] query protocol every other screen does.
///
/// **`state` is a SHARED reference** — every [`Focusable`] method here is a pure read (`&self`),
/// and the owning screen's own `Focusable` impl only ever has `&self` too (§7.1: "the engine never
/// mutates a screen"), so a mutable field would make this type unconstructable from there. The
/// actual paint (`ChaptersState::draw`) stays a direct call on the owned `Panel` from
/// `PlayerOverlayScreen::draw`'s `&mut self`; [`Part::draw`] below only registers stops.
pub(crate) struct ChaptersPart<'a> {
    pub(crate) state: &'a ChaptersState,
    pub(crate) entry: EntryId,
    pub(crate) group: GroupId,
    /// the playing leaf's chapter count for THIS query, read by the owner from its host's metadata
    /// view ([`chapter_count`]) — passed in so the part is generic over any [`Host`], not over the
    /// application's `MetadataLike` (which lives in `screens::registry`, a layer above this one)
    pub(crate) count: usize,
}

impl<H: Host> Focusable<H> for ChaptersPart<'_>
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
            // A held key waits for a card to come into view, and a still is one.
            elem: ElemKind::Card,
        });
    }
    fn group_of(&self, key: &H::Elem, _cx: &Cx<'_, H>) -> Option<GroupId> {
        ((key.index()? as usize) < self.count).then_some(self.group)
    }
    fn neighbour(&self, key: FocusKey<H::Elem>, dir: Dir, _cx: &Cx<'_, H>) -> Step<H::Elem> {
        step_index(self.entry, key, dir, self.count)
    }
    fn place(&self, key: &H::Elem, _cx: &Cx<'_, H>, at: At) -> Option<Placed> {
        let i = key.index()? as usize;
        if i >= self.count {
            return None;
        }
        Some(self.state.cards(self.count, 1.0).placed(i, at, strip_extent()))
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

impl<H: Host> Part<H> for ChaptersPart<'_>
where
    H::Elem: IndexElem,
{
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, H>) {}
    /// Registers every card's stop (§7.6); the strip's own paint happens directly on the owned
    /// `ChaptersState` from `PlayerOverlayScreen::draw` (see the struct doc above).
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>, _rect: Rect) {
        // Every card is a stop (rule 11: hover parks, a click activates), in ROOT space, where the strip
        // places its cards.
        let p = Painter::root();
        let shelf = self.state.cards(self.count, 1.0);
        for i in shelf.on_screen() {
            let placed = shelf.placed(i, At::Drawn, strip_extent());
            f.stop(
                p,
                Stop {
                    key: FocusKey {
                        entry: self.entry,
                        elem: H::Elem::of_index(i as u32),
                    },
                    rect: placed.rect,
                    rest_rect: placed.rest_rect,
                    clip: strip_extent(),
                    hover: Hover::Focus,
                    activate: Activate::Press,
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

    thread_local! {
        static TEST_METADATA: std::cell::UnsafeCell<crate::stores::metadata::MetadataStore> =
            std::cell::UnsafeCell::new(crate::stores::metadata::MetadataStore::default());
    }
    fn test_store() -> &'static mut crate::stores::metadata::MetadataStore {
        TEST_METADATA.with(|cell| unsafe { &mut *cell.get() })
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
    /// clamped at both ends, matching [`ChaptersState::move_focus`]'s clamp exactly (no wrap).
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

    /// A cursor past the end of a shorter (replaced) chapter list settles onto the last card,
    /// mirroring [`ChaptersState::update`]'s own re-clamp of `sel`.
    #[test]
    fn an_out_of_range_cursor_clamps_to_the_last_card() {
        let e = EntryId(9);
        let got = clamp_index::<u32>(e, FocusKey { entry: e, elem: 99 }, 5);
        assert_eq!(got.elem, 4);
        assert_eq!(clamp_index::<u32>(e, FocusKey { entry: e, elem: 0 }, 0).elem, 0);
    }

    /// `Focusable::place`/`group_of`/`reconcile` agree with the pure helpers above through the
    /// real trait dispatch, over `HostFixture` — the same shape the already-converted screens are
    /// host-tested with (`ItemMenuScreen`'s `HostFixture`/`with_cx`).
    #[test]
    fn the_focusable_impl_dispatches_to_the_same_pure_geometry() {
        let e = EntryId(3);
        let st = ChaptersState { sel: 1, row: CardRow::new() };
        let part = ChaptersPart { state: &st, entry: e, group: GroupId(0), count: chapter_count(test_store().view()) };
        with_cx(e, |cx| {
            let placed = <ChaptersPart as Focusable<HostFixture>>::place(&part, &0u32, cx, At::Drawn);
            if let Some(placed) = placed {
                let want = st.cards(1, 1.0).at(0).rect();
                assert_eq!((placed.rect.x, placed.rect.y), (want.x, want.y));
            }
            assert_eq!(
                <ChaptersPart as Focusable<HostFixture>>::group_of(&part, &0u32, cx),
                (n(test_store().view()) > 0).then_some(GroupId(0))
            );
        });
    }

    /// Hold RIGHT along more chapters than the screen has room for, at the real rate of a held key, frame
    /// by frame as the loop does it: only a group of cards waits for the row to bring the next one in.
    #[test]
    fn a_held_key_never_takes_the_selection_off_the_screen() {
        use crate::ui::{focus, hold};
        let (e, n, view) = (EntryId(3), 60usize, Rect::new(0.0, 0.0, SCR_W, crate::ui::consts::SCR_H));
        let mut state = ChaptersState { sel: 0, row: CardRow::new() };
        fn part(state: &ChaptersState) -> ChaptersPart<'_> {
            ChaptersPart { state, entry: EntryId(3), group: GroupId(0), count: 60 }
        }
        let place = |state: &ChaptersState, i: i32| with_cx(e, |cx|
            <ChaptersPart as Focusable<HostFixture>>::place(&part(state), &(i as u32), cx, At::Drawn).unwrap());
        let mut groups = Vec::new();
        with_cx(e, |cx| <ChaptersPart as Focusable<HostFixture>>::groups(&part(&state), cx, &mut groups));
        let (mut pacer, mut pending, mut before) = (hold::Pacer::IDLE, hold::GridPending::IDLE, None);
        for frame in 1..1200 {
            let held = (frame as f32 * 1000.0 / 60.0) as u32;
            pending.add(pacer.due(true, held));
            let drawn = place(&state, state.sel);
            let still = before == Some((state.sel, drawn.rect.x.to_bits()));
            before = Some((state.sel, drawn.rect.x.to_bits()));
            let next = state.sel + 1;
            if next < n as i32 {
                let ready = !focus::scrolls_cards(&groups[0])
                    || focus::card_step_ready(still, Some(drawn), Some(Some(place(&state, next))), view);
                if pending.take(ready) { state.set_sel(next); }
            }
            state.row.update(n, Some(state.sel as usize), &STYLE, 1.0 / 60.0);
            assert!(focus::shown(&place(&state, state.sel), view), "chapter {} is off the screen at {held} ms", state.sel);
        }
        assert_eq!(state.sel, n as i32 - 1, "the hold reaches the last chapter");
    }
}
