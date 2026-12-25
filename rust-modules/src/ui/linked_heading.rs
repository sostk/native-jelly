//! A linked shelf heading: one measured run and focus contract. It is a bare card-row heading at
//! rest and becomes a filled control face on focus. The face is taller than the text, so the rows
//! around the heading give way to it as they do to a popped card ([`room`]). The component owns no
//! application or Plex type.

use super::card_row;
use super::consts::{CARD_DY, GAP, ROW_GAP};
use super::icons::{self, Icon};
use nj_machine::machine::{FocusKey, FocusRead, GroupId, Host, Measure};
use super::screen::{
    Activate, AxisMask, Dir, DrawFrame, EdgeRule, ElemKind, GroupKind, GroupSpec, Hover, Link,
    Seat, Stop,
};
use super::theme;
use super::widgets::{self, ControlGround};
use super::{Painter, Rect, ACCENT, ACCENT_INK};

const FACE_H: f32 = 60.0;
const SIDE_PAD: f32 = theme::space::MD;
const CHEVRON_SIZE: f32 = 24.0;
const CHEVRON_GAP: f32 = theme::space::SM;
const CHEVRON_INK: (f32, f32) = icons::ink_x(Icon::Chevron);
const CHEVRON_BEARING_L: f32 = CHEVRON_SIZE * CHEVRON_INK.0;
const CHEVRON_BEARING_R: f32 = CHEVRON_SIZE * (1.0 - CHEVRON_INK.1);

/// The height of the title's capitals.
fn cap_h() -> f32 {
    let (top, bottom) = nj_gfx::text::text_cap_band(theme::size::HEADLINE, 1);
    bottom - top
}

/// How far the whole face reaches over the title's capitals, and under them.
fn reach() -> f32 {
    (FACE_H * widgets::CTRL_FOCUS_SCALE - cap_h()) * 0.5
}

/// **What the heading takes above and below while its face is `open`** (0..1), for
/// [`card_row::give_way`]: the face then has [`GAP`] to the row above and to its own cards. It grows by
/// the same `open`, so neither distance is ever smaller.
pub(crate) fn room(open: f32) -> (f32, f32) {
    ((reach() + GAP - ROW_GAP).max(0.0) * open, (reach() + GAP - CARD_DY).max(0.0) * open)
}

#[derive(Clone, Debug)]
pub(crate) struct LinkedMeasure {
    run_w: f32,
    face_w: f32,
    /// The annotation as drawn: its member count, empty when unknown.
    note: String,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LinkedHeading<'a> {
    title: &'a str,
    /// How many members the linked collection holds — the "· N" the heading carries after its
    /// title (`Collections.dc.html` D1/E1). 0 draws no count.
    total: usize,
}

impl<'a> LinkedHeading<'a> {
    pub(crate) const HEIGHT: f32 = FACE_H;

    pub(crate) const fn heading(title: &'a str) -> Self {
        Self { title, total: 0 }
    }

    /// The linked collection's member count, drawn after the title.
    pub(crate) const fn total(mut self, total: usize) -> Self {
        self.total = total;
        self
    }

    /// The annotation: the count, or nothing when it is unknown.
    fn note(&self) -> String {
        match self.total {
            0 => String::new(),
            n => n.to_string(),
        }
    }

    pub(crate) fn measure(&self, measure: &dyn Measure) -> LinkedMeasure {
        let note = self.note();
        let run_w = card_row::heading_flow(self.title, &note, |s, _, size, bold, _| {
            measure.width_str(s, size, bold != 0)
        });
        LinkedMeasure {
            note,
            run_w,
            face_w: 2.0 * SIDE_PAD + run_w + CHEVRON_GAP + CHEVRON_SIZE
                - CHEVRON_BEARING_L
                - CHEVRON_BEARING_R,
        }
    }

    /// `x`/`y` are the title's resting left and cap top, as [`card_row::draw_heading`]'s: the face centres
    /// on the cap band and starts one side-padding rung to the left.
    ///
    /// The face grows out of the text (D1b/E1): its PADDING grows while the text, set at the fixed
    /// size rungs, keeps its width, so the air after the chevron is the air before the title. At `open` 1
    /// it is the whole face, which is also what the pointer and the focus take the heading to be.
    pub(crate) fn face_rect(&self, x: f32, y: f32, open: f32, m: &LinkedMeasure) -> Rect {
        let (reach, pad) = (reach() * open, SIDE_PAD * widgets::CTRL_FOCUS_SCALE * open);
        Rect::new(
            x - SIDE_PAD * open,
            y - reach,
            m.face_w + 2.0 * (pad - SIDE_PAD),
            cap_h() + 2.0 * reach,
        )
    }

    /// Where the text starts: the focused face keeps its left edge, so the text makes room for the padding.
    fn content_x(x: f32, open: f32) -> f32 {
        x + SIDE_PAD * (widgets::CTRL_FOCUS_SCALE - 1.0) * open
    }

    pub(crate) fn draw(
        &self,
        p: Painter,
        x: f32,
        y: f32,
        open: f32,
        m: &LinkedMeasure,
    ) {
        let text_x = Self::content_x(x, open);
        // While the face is hardly larger than the text it fades in with its ink, as the text under a card
        // goes when its room closes: a face of the text's own size would be a bar behind it.
        let shown = 1.0 - card_row::label_reveal(1.0 - open);
        if shown < 1.0 {
            self.run(p, text_x, y, false, m);
        }
        if shown > 0.0 {
            let p = p.alpha(shown);
            widgets::draw_control_face(p, self.face_rect(x, y, open, m), ACCENT, true, ControlGround::Keyed);
            self.run(p, text_x, y, true, m);
        }
    }

    /// The title, its count and the chevron from `content_x` on, in the ink of the face or of the page.
    fn run(&self, p: Painter, content_x: f32, y: f32, on_face: bool, m: &LinkedMeasure) {
        card_row::heading_flow(self.title, &m.note, |s, dx, size, bold, ink| {
            draw_cap(p, s, content_x + dx, y, size, bold != 0,
                if on_face { ACCENT_INK } else { ink })
        });
        let mut rx = content_x + m.run_w;
        rx += CHEVRON_GAP - CHEVRON_BEARING_L;
        icons::draw(
            p,
            Icon::Chevron,
            Rect::new(
                rx,
                y + (cap_h() - CHEVRON_SIZE) * 0.5,
                CHEVRON_SIZE,
                CHEVRON_SIZE,
            ),
            if on_face { ACCENT_INK } else { theme::TEXT_TERTIARY },
        );
    }

    /// Register after the row's tile stops so an overlapping heading wins pointer z-order.
    pub(crate) fn stop<H: Host>(
        &self,
        frame: &mut DrawFrame<'_, '_, H>,
        rect: Rect,
        key: FocusKey<H::Elem>,
    ) {
        frame.stop(
            frame.painter,
            Stop {
                key,
                rect,
                rest_rect: rect,
                clip: Rect::FULL,
                hover: Hover::Focus,
                activate: Activate::Direct,
            },
        );
    }
}

fn draw_cap(
    p: Painter,
    text: &str,
    x: f32,
    cap_y: f32,
    size: i32,
    bold: bool,
    ink: [f32; 4],
) -> f32 {
    let Ok(text) = std::ffi::CString::new(text) else {
        return 0.0;
    };
    p.text(
        text.as_ptr(),
        x,
        nj_gfx::text::baseline_y(size, i32::from(bold), theme::size::HEADLINE, 1,
            cap_y - nj_gfx::text::text_cap_band(theme::size::HEADLINE, 1).0),
        size,
        ink,
        0,
        i32::from(bold),
    )
}

pub(crate) fn group_spec(id: GroupId, rect: Rect) -> GroupSpec {
    GroupSpec {
        id,
        kind: GroupKind::Row { wrap: false },
        seat: Seat::First,
        reachable: AxisMask::VERTICAL,
        edge: [
            EdgeRule::Geometric,
            EdgeRule::Geometric,
            EdgeRule::Stop,
            EdgeRule::Stop,
        ],
        extent: rect,
        len: 1,
        elem: ElemKind::Bare,
    }
}

pub(crate) const fn links(heading: GroupId, shelf: GroupId) -> [Link; 2] {
    [
        Link {
            from: shelf,
            dir: Dir::Up,
            to: heading,
        },
        Link {
            from: heading,
            dir: Dir::Down,
            to: shelf,
        },
    ]
}

/// Select the linked-heading seat only for a DOWN entry from `heading_elem`. All other doors keep
/// the shelf's existing policy, including ordinary row-to-row vertical projection.
pub(crate) fn shelf_seat<K: Copy + Eq>(
    focus: &FocusRead<K>,
    heading_elem: K,
    shelf: GroupId,
    otherwise: Seat,
) -> Seat {
    if focus.current.is_some_and(|key| key.elem == heading_elem) {
        if focus.remembered(shelf).is_some() {
            Seat::RememberedFirst
        } else {
            Seat::First
        }
    } else {
        otherwise
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::fixture::{FixtureHost, FixtureMeasure, FixtureView, FixtureViews};
    use crate::ui::focus::{
        tree::{key, split, Tree},
        FocusEngine, Outcome,
    };
    use nj_machine::machine::{Cx, EntryId, InputOwner, PressRead, Tick};
    use crate::ui::screen::By;

    const ENTRY: EntryId = EntryId(1);
    const OWNER: InputOwner = InputOwner::Entry(ENTRY);
    const HEADING: GroupId = GroupId(1);
    const SHELF: GroupId = GroupId(2);

    fn cx<'a>(
        measure: &'a FixtureMeasure,
        view: &'a FixtureView,
        focus: FocusRead<u32>,
    ) -> Cx<'a, FixtureHost> {
        Cx {
            views: FixtureViews { store: view },
            tick: Tick::default(),
            measure,
            press: PressRead::default(),
            focus,
            owner: OWNER,
        }
    }

    /// The title stands at the margin with its capitals from `y` down, and the face grows around them.
    #[test]
    fn heading_geometry_uses_the_drawn_cap_band_and_keeps_the_title_at_96() {
        let measure = FixtureMeasure;
        let heading = LinkedHeading::heading("Title").total(12);
        let m = heading.measure(&measure);
        let (x, y) = (super::super::consts::MARGIN_X, 200.0);
        let rest = heading.face_rect(x, y, 0.0, &m);
        let whole = heading.face_rect(x, y, 1.0, &m);
        assert_eq!((rest.x, rest.y, LinkedHeading::content_x(x, 0.0)), (96.0, y, 96.0));
        assert!((rest.h - cap_h()).abs() < 0.01, "nothing of the face at rest");
        assert_eq!(whole.x, 72.0);
        assert!((whole.h - FACE_H * widgets::CTRL_FOCUS_SCALE).abs() < 0.01);
        assert!((whole.cy() - rest.cy()).abs() < 0.01);
    }

    /// **Issue 16, D1b/E1: the face is even on its content**: the same air before the title as after the
    /// chevron, at every point of its growth, and the side padding at the focused size in the end.
    #[test]
    fn a_focused_heading_pill_has_equal_air_either_side() {
        let h = LinkedHeading::heading("Starfall Saga Collection").total(12);
        let m = h.measure(&FixtureMeasure);
        let x = super::super::consts::MARGIN_X;
        for step in 0..=10 {
            let open = step as f32 / 10.0;
            let face = h.face_rect(x, 300.0, open, &m);
            let lead = LinkedHeading::content_x(x, open) - face.x;
            let ink_right = LinkedHeading::content_x(x, open) + m.run_w + CHEVRON_GAP - CHEVRON_BEARING_L
                + CHEVRON_SIZE - CHEVRON_BEARING_R;
            let trail = face.x + face.w - ink_right;
            assert!((lead - trail).abs() < 0.01, "at {open}: {lead} before the text, {trail} after the chevron");
            assert!((lead - SIDE_PAD * widgets::CTRL_FOCUS_SCALE * open).abs() < 0.01, "at {open}: {lead}");
        }
    }

    /// The face reaches as far as the room it is given, less what already is there beyond [`GAP`].
    #[test]
    fn the_room_leaves_the_gap_on_both_sides_of_the_face() {
        for step in 0..=10 {
            let open = step as f32 / 10.0;
            let (up, down) = room(open);
            assert!(CARD_DY + down - reach() * open >= GAP - 0.01, "under it at {open}");
            assert!(ROW_GAP + up - reach() * open >= GAP - 0.01, "over it at {open}");
        }
        assert!((ROW_GAP + room(1.0).0 - reach() - GAP).abs() < 0.01);
        assert!((CARD_DY + room(1.0).1 - reach() - GAP).abs() < 0.01);
    }

    /// D1/E1: "Starfall Saga Collection · 12 ›" — the count rides after the title, and a zero count
    /// draws none.
    #[test]
    fn a_heading_carries_its_collections_count() {
        let measure = FixtureMeasure;
        let plain = LinkedHeading::heading("Saga").measure(&measure);
        let counted = LinkedHeading::heading("Saga").total(12);
        assert_eq!(counted.measure(&measure).note, "12");
        assert!(counted.measure(&measure).run_w > plain.run_w);
        assert_eq!(LinkedHeading::heading("Saga").total(0).measure(&measure).note, "");
    }

    #[test]
    fn linked_heading_round_trip_restores_the_last_shelf_tile() {
        let measure = FixtureMeasure;
        let view = FixtureView::default();
        let mut tree = Tree::new(ENTRY);
        let heading = tree.row(HEADING.0, 1, 96.0, 100.0, 260.0, 60.0, 280.0);
        heading.spec = group_spec(HEADING, heading.spec.extent);
        tree.row(SHELF.0, 5, 96.0, 220.0, 200.0, 300.0, 220.0);
        let pair = links(HEADING, SHELF);
        let mut engine = FocusEngine::new();
        engine.set(OWNER, key(ENTRY, SHELF.0, 4), Some(SHELF), By::Restore);
        let context = cx(&measure, &view, engine.read(OWNER));
        let Outcome::Moved { to, .. } = engine.move_dir(OWNER, &tree, &pair, Dir::Up, &context)
        else {
            panic!("UP from the last tile must reach the heading");
        };
        assert_eq!(split(to.elem), (HEADING.0, 0));

        let focus = engine.read(OWNER);
        let context = cx(&measure, &view, focus.clone());
        assert!(matches!(
            engine.move_dir(OWNER, &tree, &pair, Dir::Left, &context),
            Outcome::Nothing
        ));
        assert!(matches!(
            engine.move_dir(OWNER, &tree, &pair, Dir::Right, &context),
            Outcome::Nothing
        ));
        tree.groups
            .iter_mut()
            .find(|g| g.spec.id == SHELF)
            .unwrap()
            .spec
            .seat = shelf_seat(&focus, key(ENTRY, HEADING.0, 0).elem, SHELF, Seat::Nearest);
        let context = cx(&measure, &view, focus);
        let Outcome::Moved { to, .. } = engine.move_dir(OWNER, &tree, &pair, Dir::Down, &context)
        else {
            panic!("DOWN from the heading must return to the shelf");
        };
        assert_eq!(split(to.elem), (SHELF.0, 4));
    }

    #[test]
    fn shelf_without_a_heading_keeps_vertical_projection() {
        let measure = FixtureMeasure;
        let view = FixtureView::default();
        let mut tree = Tree::new(ENTRY);
        tree.row(2, 5, 96.0, 220.0, 200.0, 300.0, 220.0);
        tree.row(3, 5, 96.0, 600.0, 200.0, 300.0, 220.0);
        let mut engine = FocusEngine::new();
        engine.set(OWNER, key(ENTRY, 3, 4), Some(GroupId(3)), By::Restore);
        let focus = engine.read(OWNER);
        tree.groups[0].spec.seat = shelf_seat(&focus, 1000, GroupId(2), Seat::Nearest);
        let context = cx(&measure, &view, focus);
        let Outcome::Moved { to, .. } = engine.move_dir(OWNER, &tree, &[], Dir::Up, &context)
        else {
            panic!("ordinary shelf UP must still move geometrically");
        };
        assert_eq!(split(to.elem), (2, 4));
    }

    #[test]
    fn heading_without_shelf_memory_falls_back_to_the_first_tile() {
        let measure = FixtureMeasure;
        let view = FixtureView::default();
        let mut tree = Tree::new(ENTRY);
        let heading = tree.row(HEADING.0, 1, 96.0, 100.0, 260.0, 60.0, 280.0);
        heading.spec = group_spec(HEADING, heading.spec.extent);
        tree.row(SHELF.0, 5, 500.0, 220.0, 200.0, 300.0, 220.0);
        let pair = links(HEADING, SHELF);
        let mut engine = FocusEngine::new();
        engine.set(OWNER, key(ENTRY, HEADING.0, 0), Some(HEADING), By::Restore);
        let focus = engine.read(OWNER);
        tree.groups.iter_mut().find(|g| g.spec.id == SHELF).unwrap().spec.seat =
            shelf_seat(&focus, key(ENTRY, HEADING.0, 0).elem, SHELF, Seat::Nearest);
        let context = cx(&measure, &view, focus);
        let Outcome::Moved { to, .. } = engine.move_dir(OWNER, &tree, &pair, Dir::Down, &context)
        else {
            panic!("DOWN from a fresh heading must enter its shelf");
        };
        assert_eq!(split(to.elem), (SHELF.0, 0));
    }
}
