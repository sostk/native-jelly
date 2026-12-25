use super::*;
use crate::ui::widgets::{CtlPop, K_DISC_UNFURL};
use crate::ui::Spring;

const DT: f32 = 1.0 / 60.0;
const FIXED: f32 = 1000.0;

/// A line's motion: the pops, and how far each control is open. Two of the four open with the focus, to
/// labels of different lengths and at a rate of their own, as a title's round buttons do.
struct Motion { pop: CtlPop<4>, open: [Spring; 4] }

impl Motion {
    fn new() -> Self { Self { pop: CtlPop::new(), open: [Spring::at(0.0); 4] } }
    fn step(&mut self, focus: Option<usize>) {
        self.pop.step(focus, DT);
        for (i, open) in self.open.iter_mut().enumerate() { open.step(f32::from(focus == Some(i)), K_DISC_UNFURL, DT); }
    }
    fn settled(focus: Option<usize>) -> Self {
        let mut motion = Self::new();
        for _ in 0..180 { motion.step(focus); }
        motion
    }
}

/// The kinds of line there are: both ways, held at each kind of edge, controls of different sizes, and ones
/// that open while they have the focus.
fn lines(motion: &Motion) -> Vec<ControlLine<4>> {
    let opens = |i: usize, by: f32| 60.0 + by * motion.open[i].pos.clamp(0.0, 1.0);
    let sizes = [(200.0, 60.0), (opens(1, 260.0), 60.0), (opens(2, 90.0), 60.0), (90.0, 40.0)];
    let mut out = Vec::new();
    for way in [Way::Row, Way::Column] {
        for edge in [Edge::Start(96.0), Edge::End(FIXED), Edge::Middle(700.0), Edge::After(FIXED, 28.0), Edge::Before(FIXED, 28.0)] {
            let (x, y) = if way == Way::Row { (edge, Edge::Start(500.0)) } else { (Edge::Before(FIXED, 28.0), edge) };
            for n in 1..=4 {
                out.push(ControlLine { way, x, y, gap: 16.0, widest: 320.0, sizes, n, pops: motion.pop.pops(0.0) });
            }
        }
    }
    out
}

fn along(way: Way, r: Rect) -> (f32, f32) {
    match way { Way::Row => (r.x, r.x + r.w), Way::Column => (r.y, r.y + r.h) }
}

/// Walks the focus over the controls, also turned round after a few frames.
fn walk(mut each: impl FnMut(&Motion, Option<usize>)) {
    let mut motion = Motion::new();
    for (focus, frames) in [(Some(0), 60), (Some(1), 60), (Some(2), 3), (Some(1), 3), (Some(2), 60), (Some(3), 60), (Some(1), 60), (Some(0), 5), (None, 60)] {
        for _ in 0..frames {
            motion.step(focus);
            each(&motion, focus);
        }
    }
}

/// **A move of the focus moves only the two controls it is between and what stands between them.** What is
/// outside keeps its place in the line on every frame, and each one between goes one way only.
#[test]
fn a_move_leaves_everything_outside_it_where_it_is() {
    for from in 0..4 {
        for to in (0..4).filter(|&to| to != from) {
            let mut motion = Motion::settled(Some(from));
            let aside = |motion: &Motion| -> Vec<Vec<f32>> {
                lines(motion).iter().filter(|line| line.n == 4).map(|line| (0..4)
                    .map(|i| along(line.way, line.stands(i)).0 - along(line.way, line.rest(i)).0).collect()).collect()
            };
            let (first, mut last) = (aside(&motion), aside(&motion));
            for frame in 0..90 {
                motion.step(Some(to));
                let now = aside(&motion);
                for (kind, line) in now.iter().enumerate() {
                    for (i, &x) in line.iter().enumerate() {
                        let what = format!("line {kind}, control {i}, from {from} to {to}, frame {frame}");
                        if i < from.min(to) || i > from.max(to) {
                            assert!((x - first[kind][i]).abs() < 0.02, "{what}: {} to {x}", first[kind][i]);
                        } else {
                            assert!((x - last[kind][i]) * (to as f32 - from as f32) < 0.02, "{what} turns back: {} to {x}", last[kind][i]);
                        }
                    }
                }
                last = now;
            }
            // Nothing before the line's first two controls changes its place on the page either.
            if from.min(to) > 0 {
                let place = |motion: &Motion| lines(motion)[3].face(0).x;
                assert!((place(&motion) - place(&Motion::settled(Some(from)))).abs() < 0.02);
            }
        }
    }
}

#[test]
fn two_controls_are_never_closer_than_the_gap_and_the_focused_one_stands_still() {
    walk(|motion, focus| for line in lines(motion) {
        for i in 1..line.n {
            let (a, b) = (along(line.way, line.face(i - 1)), along(line.way, line.face(i)));
            assert!(b.0 - a.1 >= line.gap - 0.01, "{:?} with {} controls, {focus:?}: {a:?} {b:?}", line.way, line.n);
        }
    });
    for line in lines(&Motion::settled(Some(1))).into_iter().filter(|line| line.n > 1) {
        let (at, rest) = (line.stands(1), line.rest(1));
        assert!((at.x - rest.x).abs() < 0.01 && (at.y - rest.y).abs() < 0.01);
    }
}

#[test]
fn no_control_comes_closer_to_what_cannot_move() {
    walk(|motion, _| for line in lines(motion) {
        for (edge, of) in [(line.x, Way::Row), (line.y, Way::Column)] {
            for i in 0..line.n {
                let (start, end) = along(of, line.face(i));
                match edge {
                    Edge::After(at, distance) => assert!(start - at >= distance - 0.01, "{start} after {at}"),
                    Edge::Before(at, distance) => assert!(at - end >= distance - 0.01, "{end} before {at}"),
                    _ => {}
                }
            }
        }
    });
}

/// Every page with a line of controls draws it by [`CtlPop`]: it asks for frames as long as a control grows or
/// shrinks, and for none once they stand.
#[test]
fn a_pop_asks_for_frames_while_it_moves_and_for_none_at_rest() {
    let mut pop = CtlPop::<3>::new();
    for focus in [Some(0), Some(2), None] {
        let (_, moving) = nj_machine::idle::scoped_motion(|| pop.step(focus, DT));
        assert!(moving, "a pop that starts must not freeze on its first frame");
        for _ in 0..180 { pop.step(focus, DT); }
        let (_, moving) = nj_machine::idle::scoped_motion(|| pop.step(focus, DT));
        assert!(!moving, "a settled pop must let the page rest, {focus:?}");
    }
}

/// The pointer goes to another control and rests on any point of it: the focus moves there once, although
/// the control moves back to its place for it.
#[test]
fn a_pointer_on_another_control_moves_the_focus_there_once() {
    for (kind, first) in lines(&Motion::new()).iter().enumerate() {
        for from in 0..first.n {
            for to in (0..first.n).filter(|&to| to != from) {
                for tenth in 0..20 {
                    // the pointer opens no control
                    let mut motion = Motion::new();
                    for _ in 0..60 { motion.pop.step(Some(from), DT); }
                    let target = lines(&motion)[kind].face(to);
                    let (x, y) = (target.x + target.w * (tenth as f32 + 0.5) / 20.0, target.y + target.h * (tenth as f32 + 0.5) / 20.0);
                    let (mut focus, mut moves) = (from, 0);
                    for _ in 0..60 {
                        let line = lines(&motion)[kind];
                        let under = (0..line.n).find(|&i| {
                            let r = line.face(i);
                            x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
                        });
                        if let Some(i) = under.filter(|&i| i != focus) { focus = i; moves += 1; }
                        motion.pop.step(Some(focus), DT);
                    }
                    assert_eq!((focus, moves), (to, 1), "{:?} {kind}, from {from}, {tenth} twentieths in", first.way);
                }
            }
        }
    }
}
