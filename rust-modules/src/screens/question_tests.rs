//! Tests for the question surface: what each answer reports, that it is reported once, and that
//! reading a long body answers nothing. That the page behind gets no input is the container's, and
//! is graded on a real tree in `app/surface_navigation_tests.rs`.

use super::*;
use crate::screens::registry::AppFx;
use crate::ui::fixture::{FixtureArg, FixtureInit, FixtureMeasure};
use nj_machine::machine::{FocusRead, Host, InputOwner, InstanceId, PressId, PressRead, Source, Stamped, Tick};
use nj_machine::present::Present;

struct TestHost;
impl Host for TestHost {
    type Arg = FixtureArg;
    type Fx = AppFx;
    type Msg = AppMsg;
    type Elem = u32;
    type Views<'a> = ();
    type Init = FixtureInit;
    type Memory = ();
}

const ENTRY: EntryId = EntryId(7);
const HOST: InstanceId = InstanceId(3);
const ALL: [Question; 4] =
    [Question::Restart, Question::DeleteLocalData, Question::ForceDirectPlay, Question::InstallHbr];

fn asked(question: Question) -> QuestionScreen {
    QuestionScreen::new(ENTRY, QuestionArg { host: HOST, question })
}

fn cx(measure: &dyn Measure, elem: u32) -> Cx<'_, TestHost> {
    Cx {
        views: (),
        tick: Tick::default(),
        measure,
        press: PressRead::default(),
        focus: FocusRead { current: Some(FocusKey { entry: ENTRY, elem }), ..Default::default() },
        owner: InputOwner::Entry(ENTRY),
    }
}

fn step(screen: &mut QuestionScreen, ev: ScreenEvent<TestHost>, measure: &dyn Measure, elem: u32) -> Vec<Stamped<TestHost>> {
    let mut out = Vec::new();
    let mut present = Present::new();
    let mut fx = Effects::new(&mut out, MachineId::Instance(InstanceId(9)), &mut present);
    assert_eq!(Machine::<TestHost>::step(screen, &ev, &cx(measure, elem), &mut fx), Handled::Yes);
    out
}

fn key(key: Key) -> ScreenEvent<TestHost> {
    ScreenEvent::Input(InputEvent {
        at: Tick::default(),
        source: Source::Script,
        kind: InputKind::Key { key, sym: 0, wcode: 0, edge: Edge::Down, at_edge: false, held_ms: 0 },
    })
}

/// The answers reported to the surface that asked.
fn answers(out: &[Stamped<TestHost>]) -> Vec<(Question, bool)> {
    out.iter().filter_map(|s| match &s.fx {
        Fx::Deliver(
            MachineId::Instance(HOST),
            Delivery::Screen(ScreenEvent::App(AppMsg::Answered { question, yes })),
        ) => Some((*question, *yes)),
        _ => None,
    }).collect()
}

fn dismissed(out: &[Stamped<TestHost>]) -> bool {
    out.iter().any(|s| matches!(s.fx, Fx::Nav(NavOp::Dismiss(ENTRY))))
}

#[test]
fn each_answer_is_reported_to_the_surface_that_asked_and_closes_the_question() {
    let _serial = nj_base::testlock::serial();
    for question in ALL {
        for (elem, yes) in [(NO, false), (YES, true)] {
            let out = step(&mut asked(question), ScreenEvent::PressCommit(PressId(0)), &FixtureMeasure, elem);
            assert_eq!(answers(&out), [(question, yes)]);
            assert_eq!(dismissed(&out), !(yes && question == Question::DeleteLocalData));
        }
        let out = step(&mut asked(question), key(Key::Back), &FixtureMeasure, YES);
        assert_eq!(answers(&out), [(question, false)], "BACK is a no, whichever answer has the focus");
        assert!(dismissed(&out));
    }
}

#[test]
fn a_question_opens_on_no_and_right_reaches_yes() {
    let _serial = nj_base::testlock::serial();
    let screen = asked(Question::DeleteLocalData);
    let c = cx(&FixtureMeasure, NO);
    let place = |elem| Focusable::<TestHost>::place(&screen, &elem, &c, At::Drawn).expect("the answers have geometry");
    let no = Focusable::<TestHost>::seat(&screen, ANSWERS, place(YES), &c);
    assert_eq!(no.elem, NO, "never on the answer that deletes");
    assert!(matches!(Focusable::<TestHost>::neighbour(&screen, no, Dir::Right, &c), Step::Move(k) if k.elem == YES));
    assert!(place(NO).rect.x < place(YES).rect.x);
}

/// The servers are told before the data goes, which can take seconds: the card stays up, says so, and
/// neither BACK, OK, a move nor a late press does anything more.
#[test]
fn a_confirmed_deletion_is_asked_for_once_and_takes_no_more_input() {
    let _serial = nj_base::testlock::serial();
    let mut screen = asked(Question::DeleteLocalData);
    let out = step(&mut screen, ScreenEvent::PressCommit(PressId(0)), &FixtureMeasure, YES);
    assert_eq!(answers(&out), [(Question::DeleteLocalData, true)]);
    assert_eq!(screen.alert.answers(), Answers::None);
    for event in [key(Key::Back), key(Key::Left), key(Key::Right), key(Key::Ok), ScreenEvent::PressCommit(PressId(1))] {
        assert!(step(&mut screen, event, &FixtureMeasure, YES).is_empty());
    }
}

/// An OK armed before BACK commits after it, in the same frame: the surface is not gone yet.
#[test]
fn a_press_that_commits_after_back_says_nothing_more() {
    let _serial = nj_base::testlock::serial();
    let mut screen = asked(Question::DeleteLocalData);
    step(&mut screen, key(Key::Back), &FixtureMeasure, YES);
    let out = step(&mut screen, ScreenEvent::PressCommit(PressId(0)), &FixtureMeasure, YES);
    assert!(out.is_empty(), "the person already said no");
}

/// The words are the question's, and only the one that destroys something looks like it.
#[test]
fn every_question_states_its_consequences_and_only_delete_looks_destructive() {
    let _serial = nj_base::testlock::serial();
    for question in ALL {
        let words = words(question);
        assert!(!words.title.to_bytes().is_empty() && !words.body.is_empty());
        assert_ne!(words.no, words.yes);
        assert_eq!(words.tone == Tone::Destructive, question == Question::DeleteLocalData);
    }
}

/// The container accounts for the surface; the alert inside it counts nothing of its own.
#[test]
fn a_question_takes_no_popover_counter() {
    let _serial = nj_base::testlock::serial();
    let (users, open) = (crate::ui::popover::host_users_for_test(), crate::ui::popover::any_open());
    let mut screen = asked(Question::Restart);
    screen.alert.set_appear(1.0);
    assert!(screen.alert.settled());
    assert_eq!((crate::ui::popover::host_users_for_test(), crate::ui::popover::any_open()), (users, open));
    drop(screen);
    assert_eq!((crate::ui::popover::host_users_for_test(), crate::ui::popover::any_open()), (users, open));
}

/// A body taller than the panel is read with UP and DOWN. That works before any draw, from the
/// measurements of the event itself, so a replay reads the same distance; and it answers nothing.
#[test]
fn reading_a_long_body_replays_from_recorded_measurements_and_answers_nothing() {
    use crate::ui::rec::{Measurements, TableMeasure};
    struct Wide;
    impl Measure for Wide {
        fn width(&self, text: &CStr, size: i32, _bold: bool) -> f32 {
            text.to_string_lossy().chars().count() as f32 * size as f32 * 3.0
        }
        fn cap_h(&self, size: i32) -> f32 { size as f32 * 0.7 }
        fn line_h(&self, size: i32) -> f32 { size as f32 * 1.32 }
    }
    static WIDE: Wide = Wide;
    let _serial = nj_base::testlock::serial();
    let _no_live_font = crate::ui::text_view::ForbidLive::enter();
    let read = |measure: &dyn Measure| {
        let mut screen = asked(Question::DeleteLocalData);
        let before = LogicalState::hash(&screen);
        assert!(step(&mut screen, key(Key::Down), measure, NO).is_empty());
        let down = LogicalState::hash(&screen);
        assert_ne!(down, before);
        assert_eq!(screen.alert.choice(), Choice::Cancel);
        assert!(step(&mut screen, key(Key::Up), measure, NO).is_empty());
        assert_eq!(LogicalState::hash(&screen), before, "the position is the state, not the key count");
        [before, down]
    };
    let recorded = Measurements::record(&WIDE);
    let expected = read(&recorded);
    let table = recorded.drain().unwrap().into_iter().collect::<std::collections::HashMap<_, _>>();
    assert!(!table.is_empty());
    let replay = Measurements::Replay(TableMeasure::new(table));
    assert_eq!(read(&replay), expected);
    replay.drain().expect("every measurement came from the recording");
}
