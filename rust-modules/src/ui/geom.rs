//! `Focusable` for the widgets (restructure spec §7.1, phase 3a): geometry IS `Focusable::place`.
//!
//! Each widget answers the query protocol through a small VIEW over its live state plus the
//! frame arguments its draw takes — [`Table`] over a `TableView`, [`TabRow`] over the shared top
//! strip's drawn pills, and [`Document`] over a `DocumentReader` — built by the screen for the
//! frame, exactly as it builds the draw call. A row of cards is `card_row::Shelf`. The rule that
//! makes these honest is that the DRAW reads the same formula: `TableView::row_frame` is what `row_rect`/`hit_row` walk. A host test per widget pins the two
//! against each other, so a change to a draw's geometry that forgets `place` fails here.
//!
//! Elements are INDICES here (`IndexElem`): the engine (3b) maps a screen's `ElemKey` onto them.
//! `seat` takes no source index yet (the `from` tie-break of `column_near_x` is the engine's to
//! supply); it projects the source centre onto the lattice with the projected index as its own
//! tie-break, which is stable for every non-tie and the engine's job for the tie.

#![allow(dead_code)] // phase 3a: the screens compose through these from 3b (the engine) and 5b on

use nj_machine::machine::{Cx, EntryId, FocusKey, GroupId, Host};
use super::screen::{At, AxisMask, Dir, EdgeRule, ElemKind, Focusable, GroupKind, GroupSpec, Placed, Seat, Step};
use super::Rect;

/// An element key that is an INDEX into a widget's items. `u32` is one (the fixture host); the
/// application's `ElemKey` implements it for its `Slot`/`Item` variants in 3b.
pub trait IndexElem: Copy {
    fn index(self) -> Option<u32>;
    fn of_index(i: u32) -> Self;
}

impl IndexElem for u32 {
    fn index(self) -> Option<u32> {
        Some(self)
    }
    fn of_index(i: u32) -> Self {
        i
    }
}

fn key<K: IndexElem>(entry: EntryId, i: usize) -> FocusKey<K> {
    FocusKey {
        entry,
        elem: K::of_index(i as u32),
    }
}

fn step_index<K: IndexElem>(entry: EntryId, k: FocusKey<K>, dir: Dir, n: usize, axis_h: bool) -> Step<K> {
    let Some(i) = k.elem.index() else {
        return Step::Edge;
    };
    let i = i as usize;
    let (back, fwd) = if axis_h {
        (Dir::Left, Dir::Right)
    } else {
        (Dir::Up, Dir::Down)
    };
    if dir == back && i > 0 {
        Step::Move(key(entry, i - 1))
    } else if dir == fwd && i + 1 < n {
        Step::Move(key(entry, i + 1))
    } else {
        Step::Edge
    }
}

fn clamp_index<K: IndexElem>(entry: EntryId, want: FocusKey<K>, n: usize) -> FocusKey<K> {
    let i = want.elem.index().unwrap_or(0) as usize;
    key(entry, i.min(n.saturating_sub(1)))
}

/// A `TableView` in its frame: a `Column` group whose rows skip the separators, as `move_sel`
/// does; `place` is `TableView::row_frame`, the walk `row_rect` and `hit_row` share.
pub struct Table<'a> {
    pub table: &'a super::table::TableView,
    pub frame: Rect,
    pub group: GroupId,
    pub entry: EntryId,
}

impl<H: Host> Focusable<H> for Table<'_>
where
    H::Elem: IndexElem,
{
    fn groups(&self, _cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        out.push(GroupSpec {
            id: self.group,
            kind: GroupKind::Column,
            seat: Seat::Remembered,
            reachable: AxisMask::BOTH,
            edge: [EdgeRule::Geometric; 4],
            extent: self.frame,
            len: self.table.n_rows().max(0) as usize,
            elem: ElemKind::Control,
        });
    }
    fn group_of(&self, key: &H::Elem, _cx: &Cx<'_, H>) -> Option<GroupId> {
        (key.index()? < self.table.n_rows().max(0) as u32).then_some(self.group)
    }
    fn neighbour(&self, k: FocusKey<H::Elem>, dir: Dir, _cx: &Cx<'_, H>) -> Step<H::Elem> {
        let Some(i) = k.elem.index() else {
            return Step::Edge;
        };
        let delta = match dir {
            Dir::Up => -1,
            Dir::Down => 1,
            _ => return Step::Edge,
        };
        match self.table.next_selectable(i as i32, delta) {
            Some(j) => Step::Move(key(self.entry, j as usize)),
            None => Step::Edge,
        }
    }
    fn place(&self, key: &H::Elem, _cx: &Cx<'_, H>, _at: At) -> Option<Placed> {
        let i = key.index()?;
        let r = self.table.row_frame(self.frame, i as i32)?;
        Some(Placed {
            rect: r,
            rest_rect: r,
            clip: self.frame,
            index: Some(i),
        })
    }
    fn reconcile(&self, want: FocusKey<H::Elem>, _cx: &Cx<'_, H>) -> FocusKey<H::Elem> {
        let i = want.elem.index().unwrap_or(0) as i32;
        key(self.entry, self.table.settle(i).max(0) as usize)
    }
    fn seat(&self, _g: GroupId, from: Placed, _cx: &Cx<'_, H>) -> FocusKey<H::Elem> {
        let cy = from.rect.y + from.rect.h * 0.5;
        let mut best = (f32::MAX, 0i32);
        for i in 0..self.table.n_rows() {
            if let Some(r) = self.table.row_frame(self.frame, i) {
                if self.table.next_selectable(i, 0) != Some(i) {
                    continue;
                }
                let d = (r.y + r.h * 0.5 - cy).abs();
                if d < best.0 {
                    best = (d, i);
                }
            }
        }
        key(self.entry, best.1.max(0) as usize)
    }
}

/// The shared top strip's pills as DRAWN (their recorded rects): a `Row` group the container
/// contributes above the page's (spec §6.2). Until the pills come from `Cx`, the rects are read
/// off the last draw (`StripRender::pill_rects`, owned by `app::bridge::Bridge`).
pub struct TabRow<'a> {
    pub rects: &'a [Rect],
    pub group: GroupId,
    pub entry: EntryId,
}

impl<H: Host> Focusable<H> for TabRow<'_>
where
    H::Elem: IndexElem,
{
    fn groups(&self, _cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        let extent = self
            .rects
            .iter()
            .fold(None::<Rect>, |acc, r| Some(acc.map_or(*r, |a| a.union(*r))))
            .unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
        out.push(GroupSpec {
            id: self.group,
            kind: GroupKind::Row { wrap: false },
            seat: Seat::Nearest,
            reachable: AxisMask::VERTICAL,
            edge: [EdgeRule::Geometric; 4],
            extent,
            len: self.rects.len(),
            elem: ElemKind::Control,
        });
    }
    fn group_of(&self, key: &H::Elem, _cx: &Cx<'_, H>) -> Option<GroupId> {
        ((key.index()? as usize) < self.rects.len()).then_some(self.group)
    }
    fn neighbour(&self, k: FocusKey<H::Elem>, dir: Dir, _cx: &Cx<'_, H>) -> Step<H::Elem> {
        step_index(self.entry, k, dir, self.rects.len(), true)
    }
    fn place(&self, key: &H::Elem, _cx: &Cx<'_, H>, _at: At) -> Option<Placed> {
        let i = key.index()?;
        let r = *self.rects.get(i as usize)?;
        Some(Placed {
            rect: r,
            rest_rect: r,
            clip: Rect::FULL,
            index: Some(i),
        })
    }
    fn reconcile(&self, want: FocusKey<H::Elem>, _cx: &Cx<'_, H>) -> FocusKey<H::Elem> {
        clamp_index(self.entry, want, self.rects.len())
    }
    fn seat(&self, _g: GroupId, from: Placed, _cx: &Cx<'_, H>) -> FocusKey<H::Elem> {
        let cx_ = from.rect.x + from.rect.w * 0.5;
        let mut best = (f32::MAX, 0usize);
        for (i, r) in self.rects.iter().enumerate() {
            let d = (r.x + r.w * 0.5 - cx_).abs();
            if d < best.0 {
                best = (d, i);
            }
        }
        key(self.entry, best.1)
    }
}

/// A `DocumentReader` in its frame: a `Document` group of ONE element that scrolls inside and
/// leaves only at its ends (spec §7.3 step 2).
pub struct Document<'a> {
    pub reader: &'a super::document_reader::DocumentReader,
    pub frame: Rect,
    pub group: GroupId,
    pub entry: EntryId,
}

impl<H: Host> Focusable<H> for Document<'_>
where
    H::Elem: IndexElem,
{
    fn groups(&self, _cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        out.push(GroupSpec {
            id: self.group,
            kind: GroupKind::Document,
            seat: Seat::First,
            reachable: AxisMask::BOTH,
            edge: [EdgeRule::Geometric; 4],
            extent: self.frame,
            len: 1,
            elem: ElemKind::Control,
        });
    }
    fn group_of(&self, key: &H::Elem, _cx: &Cx<'_, H>) -> Option<GroupId> {
        (key.index()? == 0).then_some(self.group)
    }
    fn neighbour(&self, k: FocusKey<H::Elem>, dir: Dir, _cx: &Cx<'_, H>) -> Step<H::Elem> {
        // A move INSIDE the document is a scroll the owner performs on `FocusMoved`; the key
        // stays the document's one element. At an end, the direction leaves.
        match dir {
            Dir::Up if !self.reader.at_top() => Step::Move(k),
            Dir::Down if !self.reader.at_end() => Step::Move(k),
            _ => Step::Edge,
        }
    }
    fn place(&self, key: &H::Elem, _cx: &Cx<'_, H>, _at: At) -> Option<Placed> {
        (key.index()? == 0).then_some(Placed {
            rect: self.frame,
            rest_rect: self.frame,
            clip: self.frame,
            index: Some(0),
        })
    }
    fn reconcile(&self, _want: FocusKey<H::Elem>, _cx: &Cx<'_, H>) -> FocusKey<H::Elem> {
        key(self.entry, 0)
    }
    fn seat(&self, _g: GroupId, _from: Placed, _cx: &Cx<'_, H>) -> FocusKey<H::Elem> {
        key(self.entry, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::fixture::{FixtureHost, FixtureMeasure, FixtureView, FixtureViews};
    use nj_machine::machine::{FocusRead, InputOwner, PressRead, Tick};

    fn cx<'a>(m: &'a FixtureMeasure, v: &'a FixtureView) -> Cx<'a, FixtureHost> {
        Cx {
            views: FixtureViews { store: v },
            tick: Tick::default(),
            measure: m,
            press: PressRead::default(),
            focus: FocusRead::default(),
            owner: InputOwner::Entry(EntryId(0)),
        }
    }

    const E: EntryId = EntryId(3);

    #[test]
    fn table_ownership_rejects_foreign_full_u32_keys() {
        use crate::ui::table::{Row, Section, TableView};
        let (m, v) = (FixtureMeasure, FixtureView::default());
        let c = cx(&m, &v);
        let mut rows = TableView::new();
        rows.set_sections(vec![Section::new("").row(Row::new("a")).row(Row::new("b"))], 0, false);
        let table = Table { table: &rows, frame: Rect::FULL, group: GroupId(0), entry: E };
        for k in [2, 0x4000_0000, 0x8000_0000, u32::MAX] {
            assert_eq!(Focusable::<FixtureHost>::group_of(&table, &k, &c), None, "foreign key {k}");
        }
        assert_eq!(Focusable::<FixtureHost>::group_of(&table, &1, &c), Some(GroupId(0)));
    }

    /// A table's `place` is the walk `row_rect` shares; separators are stepped over.
    #[test]
    fn a_table_places_rows_by_the_one_walk_and_skips_separators() {
        use crate::ui::table::{Row, Section, TableView};
        let m = FixtureMeasure;
        let v = FixtureView::default();
        let cx = cx(&m, &v);
        let mut t = TableView::new();
        t.set_sections(
            vec![Section::new("").row(Row::new("a")).row(Row::separator()).row(Row::new("b")).row(Row::new("c"))],
            0,
            false,
        );
        let frame = Rect::new(100.0, 100.0, 600.0, 800.0);
        let table = Table {
            table: &t,
            frame,
            group: GroupId(5),
            entry: E,
        };
        let p0 = Focusable::<FixtureHost>::place(&table, &0u32, &cx, At::Drawn).unwrap();
        assert_eq!(p0.rect.x, t.row_rect(frame, 0).unwrap().x);
        let k0 = FocusKey { entry: E, elem: 0u32 };
        match Focusable::<FixtureHost>::neighbour(&table, k0, Dir::Down, &cx) {
            Step::Move(k) => assert_eq!(k.elem, 2, "the separator at 1 is stepped over"),
            Step::Edge => panic!("down from the first row is a move"),
        }
        let k3 = FocusKey { entry: E, elem: 3u32 };
        assert!(matches!(Focusable::<FixtureHost>::neighbour(&table, k3, Dir::Down, &cx), Step::Edge));
        let sep = FocusKey { entry: E, elem: 1u32 };
        assert_ne!(Focusable::<FixtureHost>::reconcile(&table, sep, &cx).elem, 1, "a separator is never focus");
    }

    /// A document scrolls inside and leaves only at its ends.
    #[test]
    fn a_document_scrolls_inside_and_leaves_at_its_ends() {
        let m = FixtureMeasure;
        let v = FixtureView::default();
        let cx = cx(&m, &v);
        let mut reader = super::super::document_reader::DocumentReader::new();
        let frame = Rect::new(0.0, 0.0, 800.0, 600.0);
        fn doc(r: &super::super::document_reader::DocumentReader, frame: Rect) -> Document<'_> {
            Document {
                reader: r,
                frame,
                group: GroupId(9),
                entry: E,
            }
        }
        let k = FocusKey { entry: E, elem: 0u32 };
        assert!(matches!(Focusable::<FixtureHost>::neighbour(&doc(&reader, frame), k, Dir::Up, &cx), Step::Edge), "at the top, UP leaves");
        assert!(matches!(Focusable::<FixtureHost>::neighbour(&doc(&reader, frame), k, Dir::Down, &cx), Step::Edge), "an empty document has no inside");
        reader.set_extent_for_test(2000.0);
        assert!(matches!(Focusable::<FixtureHost>::neighbour(&doc(&reader, frame), k, Dir::Down, &cx), Step::Move(_)));
        reader.move_by(1000);
        assert!(matches!(Focusable::<FixtureHost>::neighbour(&doc(&reader, frame), k, Dir::Down, &cx), Step::Edge), "at the end, DOWN leaves");
        assert!(matches!(Focusable::<FixtureHost>::neighbour(&doc(&reader, frame), k, Dir::Up, &cx), Step::Move(_)));
    }
}
