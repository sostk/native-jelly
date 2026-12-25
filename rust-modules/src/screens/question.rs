//! **A yes/no question over Settings**, as a surface of its own on the container's `ModalStack`
//! (`AppArg::Question`, presented as `Style::Alert`).
//!
//! A page asks with `AppFx::Ask` and goes on; the surface that asked gets `AppMsg::Answered` when
//! the person has chosen. While the question is up it owns input, so the page behind it keeps its
//! cursor and has nothing to refuse. The words of each [`Question`] are here ([`words`]), and what
//! an answer does is the asking page's.
//!
//! The dim is this screen's own (`scrim` answers `NONE`): Settings replaces the page, and the
//! container paints its dims in the page pass, which does not run then.

use std::borrow::Cow;
use std::ffi::CStr;

use nj_machine::machine::{
    Canon, Cx, Delivery, Edge, Effects, EntryId, FocusKey, Fx, GroupId, Handled, InputEvent,
    InputKind, Key, LogicalState, Machine, MachineId, Measure, NavOp,
};
use nj_platform::i18n::msg;

use crate::screens::registry::{word, AppLike, AppMsg, Question, QuestionArg};
use crate::ui::decision_alert::{Answers, Choice, DecisionAlert, Tone};
use crate::ui::frame::Budget;
use crate::ui::screen::{
    Activate, At, AxisMask, Dir, DrawFrame, EdgeRule, ElemKind, FocusSource, Focusable, GroupKind,
    GroupSpec, HitSource, Hover, Placed, RenderStrategy, Screen, ScreenEvent, Scrim, Seat, Step,
    Stop,
};
use crate::ui::{Painter, Rect};

/// The fields [`QuestionScreen::write`] canonicalises, for the recorder's shape pin (§5.4).
pub(crate) const SHAPE: &str =
    "QuestionScreen{arg:QuestionArg{host:u32,question:u8},yes:bool,scroll_target_bits:u32,answered:bool}";

/// The two answers' focus elements.
const NO: u32 = 0;
const YES: u32 = 1;
const ANSWERS: GroupId = GroupId(0);

struct Words {
    title: &'static CStr,
    body: &'static str,
    no: &'static CStr,
    yes: &'static CStr,
    tone: Tone,
}

fn words(question: Question) -> Words {
    match question {
        Question::Restart => Words {
            title: msg::settings_language_restart_question_c(),
            body: msg::settings_language_restart_body(),
            no: msg::settings_language_restart_later_c(),
            yes: msg::settings_language_restart_now_c(),
            tone: Tone::Neutral,
        },
        Question::DeleteLocalData => Words {
            title: msg::settings_consent_delete_question_c(),
            body: msg::settings_consent_delete_scope(),
            no: msg::settings_cancel_c(),
            yes: msg::settings_delete_c(),
            tone: Tone::Destructive,
        },
        Question::ForceDirectPlay => Words {
            title: msg::settings_playback_force_question_c(),
            body: msg::settings_playback_force_body(),
            no: msg::settings_cancel_c(),
            yes: msg::settings_playback_enable_force_c(),
            tone: Tone::Neutral,
        },
        Question::InstallHbr => Words {
            title: msg::settings_playback_hbr_support_question_c(),
            body: msg::settings_playback_hbr_support_body(),
            no: msg::settings_cancel_c(),
            yes: msg::settings_playback_hbr_support_confirm_c(),
            tone: Tone::Neutral,
        },
    }
}

pub(crate) struct QuestionScreen {
    entry: EntryId,
    arg: QuestionArg,
    alert: DecisionAlert,
    /// An answer has been given. The surface leaves at the end of the frame, or stays without answers
    /// while the data is deleted; an OK that was already on its way must not answer a second time.
    answered: bool,
}

impl QuestionScreen {
    pub(crate) fn new(entry: EntryId, arg: QuestionArg) -> Self {
        let words = words(arg.question);
        let mut alert = DecisionAlert::for_surface();
        alert.set_tone(words.tone);
        alert.open_with_body(words.title, words.body);
        Self { entry, arg, alert, answered: false }
    }

    /// Report the answer to the surface that asked, and leave. A confirmed deletion stays instead: it
    /// tells the servers first, which can take seconds, so the card says that it runs until the loop
    /// drops every surface with the data (`app::run::finish_local_erasure`).
    fn answer<H: AppLike>(&mut self, yes: bool, fx: &mut Effects<'_, H>) {
        if self.answered {
            return;
        }
        self.answered = true;
        fx.push(Fx::Deliver(
            MachineId::Instance(self.arg.host),
            Delivery::Screen(ScreenEvent::App(AppMsg::Answered { question: self.arg.question, yes })),
        ));
        if yes && self.arg.question == Question::DeleteLocalData {
            self.alert.reconcile_card(msg::settings_consent_deleting_c(), Vec::new(), Answers::None);
        } else {
            fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
        }
        fx.invalidate(nj_machine::present::Provenance::Input);
    }

    fn key(&self, elem: u32) -> FocusKey<u32> {
        FocusKey { entry: self.entry, elem }
    }

    fn rect(&self, elem: u32, measure: &dyn Measure) -> Rect {
        let (no, yes) = self.alert.frames(measure);
        if elem == YES { yes } else { no }
    }
}

impl<H: AppLike> Machine<H> for QuestionScreen {
    type Ev = ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                self.alert.update(t.dt());
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                self.alert.set_choice(if to.elem == YES { Choice::Destructive } else { Choice::Cancel });
                fx.invalidate(nj_machine::present::Provenance::Input);
                Handled::Yes
            }
            ScreenEvent::PressCommit(_) => {
                if let Some(elem @ (NO | YES)) = cx.focus.current.map(|k| k.elem) {
                    self.answer(elem == YES, fx);
                }
                Handled::Yes
            }
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { .. }, .. }) if self.answered => Handled::Yes,
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { key, edge, .. }, .. }) => match key {
                Key::Back => {
                    if *edge == Edge::Down {
                        self.answer(false, fx);
                    }
                    Handled::Yes
                }
                // UP and DOWN read a body taller than the panel; the answers sit side by side
                Key::Up | Key::Down => {
                    if *edge != Edge::Up {
                        self.alert.scroll_by(cx.measure, if *key == Key::Up { -1 } else { 1 });
                        fx.invalidate(nj_machine::present::Provenance::Input);
                    }
                    Handled::Yes
                }
                _ => Handled::No,
            },
            _ => Handled::No,
        }
    }
}

impl<H: AppLike> Focusable<H> for QuestionScreen {
    fn groups(&self, cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        out.push(GroupSpec {
            id: ANSWERS,
            kind: GroupKind::Row { wrap: false },
            seat: Seat::First,
            reachable: AxisMask::BOTH,
            edge: [EdgeRule::Stop; 4],
            extent: self.rect(NO, cx.measure).union(self.rect(YES, cx.measure)),
            len: 2,
            elem: ElemKind::Control,
        });
    }
    fn group_of(&self, elem: &u32, _cx: &Cx<'_, H>) -> Option<GroupId> {
        matches!(*elem, NO | YES).then_some(ANSWERS)
    }
    fn neighbour(&self, key: FocusKey<u32>, dir: Dir, _cx: &Cx<'_, H>) -> Step<u32> {
        match (key.elem, dir) {
            (NO, Dir::Right) => Step::Move(self.key(YES)),
            (YES, Dir::Left) => Step::Move(self.key(NO)),
            _ => Step::Edge,
        }
    }
    fn place(&self, elem: &u32, cx: &Cx<'_, H>, _at: At) -> Option<Placed> {
        matches!(*elem, NO | YES).then(|| {
            let rect = self.rect(*elem, cx.measure);
            Placed { rect, rest_rect: rect, clip: Rect::FULL, index: Some(*elem) }
        })
    }
    fn reconcile(&self, want: FocusKey<u32>, _cx: &Cx<'_, H>) -> FocusKey<u32> {
        match want.elem {
            NO | YES => want,
            _ => self.key(if self.alert.choice() == Choice::Destructive { YES } else { NO }),
        }
    }
    /// A question opens on its "no" answer, so an OK held down since the row never says yes.
    fn seat(&self, _g: GroupId, _from: Placed, _cx: &Cx<'_, H>) -> FocusKey<u32> {
        self.key(NO)
    }
}

impl LogicalState for QuestionScreen {
    fn write(&self, c: &mut Canon) {
        self.arg.write(c);
        c.bool(self.alert.choice() == Choice::Destructive)
            .u32(self.alert.scroll_target_bits())
            .bool(self.answered);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!(
            "question {:?} yes={} answered={}",
            self.arg.question,
            self.alert.choice() == Choice::Destructive,
            self.answered
        ));
    }
}

impl<H: AppLike> Screen<H> for QuestionScreen {
    fn name(&self) -> &'static str {
        word::QUESTION
    }
    fn state(&self) -> &dyn LogicalState {
        self
    }
    fn crumb(&self, _cx: &Cx<'_, H>) -> Option<Cow<'_, str>> {
        None
    }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, H>) {}
    fn scrim(&self) -> Scrim {
        Scrim::NONE
    }
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        let words = words(self.arg.question);
        self.alert.set_appear(f.page_alpha);
        self.alert.draw_scrim();
        self.alert.draw(words.no, words.yes, f.measure);
        // The stops are the answers at rest, so a click counts once the panel has arrived there.
        if !self.alert.settled() || self.answered {
            return;
        }
        for elem in [NO, YES] {
            let rect = self.rect(elem, f.measure);
            f.stop(
                Painter::root(),
                Stop {
                    key: self.key(elem),
                    rect,
                    rest_rect: rect,
                    clip: Rect::FULL,
                    hover: Hover::Focus,
                    activate: Activate::Press,
                },
            );
        }
    }
    fn render(&self) -> RenderStrategy {
        RenderStrategy::Page
    }
    fn focus_source(&self) -> FocusSource {
        FocusSource::Engine
    }
    fn hit_source(&self) -> HitSource {
        HitSource::Engine
    }
}

#[cfg(test)]
#[path = "question_tests.rs"]
mod tests;
