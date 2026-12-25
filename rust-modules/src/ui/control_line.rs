//! **A row or a column of controls**: the one component every line of buttons is placed, drawn and pointed
//! at through, as [`Shelf`](super::card_row::Shelf) is for cards.
//!
//! **A move of the focus moves only the two controls it is between and what stands between them.
//! Everything outside stands still.** One thing is excepted: a control that opens to a label with the focus
//! gets wider, and what is behind it moves on by just that, one way.
//!
//! A focused control grows by [`CTRL_FOCUS_SCALE`]. It stands still, and the others of its line give way by
//! the rule of the cards ([`give_way`]), so two controls are never closer than [`ControlLine::gap`]. Each
//! takes what the widest of the line does, in proportion to how far it has popped: while one closes by what
//! the other opens, the two together take the same on every frame. Beside a narrower one there is a little
//! more air than the gap. What a control takes never follows its own width, which can change with the focus
//! (a title's round buttons open to a label): that moved the first button of a row while the focus went
//! from one of the others to the next.
//!
//! What stands beside the line and cannot move is named by an [`Edge`]: the line then leaves the room to grow
//! while it rests.
//!
//! A line is a value built for one frame from the sizes and the pops of that frame. It keeps nothing.

use super::card_row::give_way;
use super::screen::{Activate, At, Hover, Placed, Stop};
use super::theme;
use super::widgets::{Button, Pops, CTRL_FOCUS_SCALE};
use super::Rect;
use nj_machine::machine::FocusKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way { Row, Column }

/// Where a line lies across the page or down it.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Edge {
    /// It starts, ends or has its middle here. A focused control reaches over it.
    Start(f32),
    End(f32),
    Middle(f32),
    /// Something that cannot move ends here, or starts here: the line stays the distance from it with the
    /// focus on any control.
    After(f32, f32),
    Before(f32, f32),
}

impl Edge {
    /// The start of a line `size` long, of which `room` can reach over either end.
    fn start(self, size: f32, room: f32) -> f32 {
        match self {
            Edge::Start(at) => at,
            Edge::End(at) => at - size,
            Edge::Middle(at) => at - size * 0.5,
            Edge::After(at, distance) => at + distance + room,
            Edge::Before(at, distance) => at - distance - room - size,
        }
    }
}

/// What a control `size` long takes on each side at `scale`.
fn grown(size: f32, scale: f32) -> f32 { size * (scale - 1.0) * 0.5 }

#[derive(Clone, Copy)]
pub(crate) struct ControlLine<const N: usize> {
    pub way: Way,
    pub x: Edge,
    pub y: Edge,
    pub gap: f32,
    /// How long a control of this line can get along it, for a line whose controls open with the focus; 0
    /// where every control keeps its size.
    pub widest: f32,
    /// Width and height of each control on this frame; the first `n` are there. A control that is lower than
    /// the line stands in its middle.
    pub sizes: [(f32, f32); N],
    pub n: usize,
    pub pops: Pops<N>,
}

impl<const N: usize> ControlLine<N> {
    /// Size `i` along the line and across it.
    fn size(&self, i: usize) -> (f32, f32) {
        let (w, h) = self.sizes[i];
        match self.way { Way::Row => (w, h), Way::Column => (h, w) }
    }

    /// The length that says how much each control takes when it pops.
    fn longest(&self) -> f32 { (0..self.n).map(|i| self.size(i).0).fold(self.widest, f32::max) }

    /// The line at rest, along and across: where it starts, how long it is, and how far a control reaches
    /// over either end when it grows or is pushed by the one that does.
    fn frame(&self) -> [(f32, f32, f32); 2] {
        let (mut long, mut thick) = (self.gap * self.n.saturating_sub(1) as f32, 0.0f32);
        for i in 0..self.n {
            let (along, across) = self.size(i);
            long += along;
            thick = thick.max(across);
        }
        let longest = self.longest();
        let (along, across) = match self.way { Way::Row => (self.x, self.y), Way::Column => (self.y, self.x) };
        [(along, long, longest), (across, thick, thick)].map(|(edge, size, largest)| {
            let room = grown(largest, CTRL_FOCUS_SCALE);
            (edge.start(size, room), size, room)
        })
    }

    fn at(&self, i: usize, aside: f32) -> Rect {
        let [(start, ..), (side, thick, _)] = self.frame();
        let (long, across) = self.size(i);
        let along = start + aside + (0..i).map(|j| self.size(j).0 + self.gap).sum::<f32>();
        let across_at = side + (thick - across) * 0.5;
        match self.way {
            Way::Row => Rect::new(along, across_at, long, across),
            Way::Column => Rect::new(across_at, along, across, long),
        }
    }

    /// Control `i` where the page put it, which is where it stands with the focus.
    pub(crate) fn rest(&self, i: usize) -> Rect { self.at(i, 0.0) }

    /// Control `i` on this frame, out of the way of the ones that are popped. It is drawn here at
    /// [`scale`](Self::scale).
    pub(crate) fn stands(&self, i: usize) -> Rect {
        let longest = self.longest();
        self.at(i, give_way(i, (0..self.n).map(|j| {
            let takes = grown(longest, self.pops.grown[j]);
            (j, takes, takes)
        })))
    }

    /// The scale control `i` is drawn at about its centre, a press included.
    pub(crate) fn scale(&self, i: usize) -> f32 { self.pops.scale[i] }

    /// What the pointer and the focus take control `i` to be: what is drawn, less the dip of a press.
    pub(crate) fn face(&self, i: usize) -> Rect { self.stands(i).scaled(self.pops.grown[i]) }

    /// All the line covers with the focus on any of its controls, for what is laid out beside it.
    pub(crate) fn reach(&self) -> Rect {
        let [(along, long, over), (across, thick, side)] = self.frame();
        let (a, b) = ((along - over, long + 2.0 * over), (across - side, thick + 2.0 * side));
        match self.way { Way::Row => Rect::new(a.0, b.0, a.1, b.1), Way::Column => Rect::new(b.0, a.0, b.1, a.1) }
    }

    /// Control `i` as a button.
    pub(crate) fn button(&self, i: usize, label: &std::ffi::CStr) -> Button {
        Button::new(label.as_ptr(), theme::size::BODY, self.stands(i)).scale(self.scale(i))
    }

    pub(crate) fn placed(&self, i: usize, at: At, clip: Rect) -> Placed {
        let rect = match at { At::Drawn => self.face(i), At::SpringTarget => self.rest(i) };
        Placed { rect, rest_rect: self.rest(i), clip, index: Some(i as u32) }
    }

    pub(crate) fn stop<K>(&self, i: usize, key: FocusKey<K>, activate: Activate, clip: Rect) -> Stop<K> {
        Stop { key, rect: self.face(i), rest_rect: self.rest(i), clip, hover: Hover::Focus, activate }
    }
}

#[cfg(test)]
#[path = "control_line_tests.rs"]
mod tests;
