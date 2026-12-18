//! Language persistence is install-wide; selection must not change this launch's locale.
use super::*;
use super::test_support::*;
use nj_platform::i18n::Preference;
use crate::ui::form::FormId;
use nj_machine::machine::{Edge, InputEvent, InputKind, Source};
use nj_machine::present::Present;

fn activate(page: &mut LanguagePage, row: u32) -> Vec<Stamped<InnerHost>> {
    let mut out = Vec::new();
    let mut present = Present::new();
    let mut fx = Effects::new(&mut out, MachineId::Instance(InstanceId(0)), &mut present);
    page.activate(row, &mut fx);
    out
}

/// The focus element of a language's row — an identity, never its position.
fn lang(preference: Preference) -> u32 { LangId::Choice(preference).key().0 }
fn contribute() -> u32 { LangId::Contribute.key().0 }

struct SavedLanguage(Preference);
impl SavedLanguage {
    fn new(value: Preference) -> Self { Self(nj_platform::i18n::saved_preference_for_test(value)) }
}
impl Drop for SavedLanguage {
    fn drop(&mut self) { nj_platform::i18n::saved_preference_for_test(self.0); }
}

fn save_request(effects: Vec<Stamped<InnerHost>>) -> (Preference, std::sync::mpsc::Sender<bool>) {
    let mut requests = effects.into_iter().filter_map(|event| match event.fx {
        Fx::App(AppFx::Preferences(super::super::registry::PreferenceCmd::Language { language, reply })) => Some((language, reply)),
        _ => None,
    });
    let request = requests.next().expect("language save is an asynchronous application command");
    assert!(requests.next().is_none(), "one activation submits one save");
    request
}

#[test]
fn language_selection_waits_for_durable_receipt_and_keeps_running_locale() {
    let _guard = nj_base::testlock::serial();
    let _saved = SavedLanguage::new(Preference::System);
    let running = nj_platform::i18n::current().language().tag();
    let mut page = LanguagePage::new(EntryId(0));
    let before = page.state.hash();
    let (requested, reply) = save_request(activate(&mut page, lang(Preference::Be)));
    assert_eq!(requested, Preference::Be);
    assert!(page.state.busy);
    assert_eq!(page.state.selected, Preference::System, "queue admission is not durable success");
    assert_ne!(page.state.hash(), before, "pending saves belong to replay state");
    assert!(!poll(&mut page).0, "waiting never blocks the frame thread");
    assert!(activate(&mut page, lang(Preference::Es)).is_empty(), "repeated saves are suppressed until the receipt");
    reply.send(true).unwrap();
    assert!(poll(&mut page).0);
    assert_eq!(page.state.selected, Preference::Be);
    assert!(!page.state.busy && !page.state.failed);
    assert_eq!(nj_platform::i18n::current().language().tag(), running);
    assert_eq!(page.pending(), Preference::Be != nj_platform::i18n::current().preference());
}

#[test]
fn choosing_system_default_saves_the_preference_instead_of_resolved_language() {
    let _guard = nj_base::testlock::serial();
    let _saved = SavedLanguage::new(Preference::Be);
    let mut page = LanguagePage::new(EntryId(0));
    let (requested, reply) = save_request(activate(&mut page, lang(Preference::System)));
    assert_eq!(requested, Preference::System);
    assert_eq!(page.state.selected, Preference::Be);
    reply.send(true).unwrap();
    assert!(poll(&mut page).0);
    assert_eq!(page.state.selected, Preference::System);
}

#[test]
fn language_entry_seats_the_engine_on_the_saved_preference() {
    let _guard = nj_base::testlock::serial();
    let _session = scratch_session("language-saved-seat");
    for preference in LANGUAGES.iter().copied() {
        let _saved = SavedLanguage::new(preference);
        let entry = EntryId(7);
        let mut surface = RouteSurface::new(
            entry, InstanceId(0), Family::Settings, SettingsPage::Language, crate::catalog_fetch::HubsSnapshot::empty_for_test().view(),
        );
        let effects = step(&mut surface, ScreenEvent::Mount, None);
        let mut engine = crate::ui::focus::FocusEngine::new();
        let owner = nj_machine::machine::InputOwner::Entry(entry);
        // The modal lifecycle seats its generic group before draining queued mount effects.
        // Merely remembering another row after this does not move the current focus.
        engine.enter(owner, &surface, FocusTarget::ContainerGroup(GroupId(0)), None, &cx(None));
        for effect in effects {
            match effect.fx {
                Fx::Remember { group, elem } => engine.remember_projected(entry, group, elem),
                Fx::Deliver(_, Delivery::Screen(ScreenEvent::Enter(Enter::Fresh { focus }))) => {
                    engine.enter(owner, &surface, focus, None, &cx(None));
                }
                _ => {}
            }
        }
        assert_eq!(engine.read(owner).current.map(|key| key.elem), Some(lang(preference)),
            "the first OK must address the saved language, {preference:?}");
    }
}

#[test]
fn failed_or_disconnected_language_save_keeps_confirmed_selection_and_can_retry() {
    let _guard = nj_base::testlock::serial();
    let _saved = SavedLanguage::new(Preference::En);
    for disconnected in [false, true] {
        let mut page = LanguagePage::new(EntryId(0));
        let (_, reply) = save_request(activate(&mut page, lang(Preference::Es)));
        if !disconnected { reply.send(false).unwrap(); }
        drop(reply);
        assert!(poll(&mut page).0);
        assert_eq!(page.state.selected, Preference::En);
        assert!(page.state.failed && !page.state.busy);
        let (preference, reply) = save_request(activate(&mut page, lang(Preference::Es)));
        assert_eq!(preference, Preference::Es);
        assert!(page.state.busy && !page.state.failed);
        reply.send(true).unwrap();
        assert!(poll(&mut page).0);
        assert_eq!(page.state.selected, Preference::Es);
    }
}

#[test]
fn contribution_is_focusable_and_right_opens_the_guide() {
    let _guard = nj_base::testlock::serial();
    let _session = scratch_session("language-contribution");
    let mut page = LanguagePage::new(EntryId(0));
    let key = FocusKey { entry: EntryId(0), elem: contribute() };
    let cx = cx(Some(key));
    assert!(<LanguagePage as Focusable<InnerHost>>::place(&page, &key.elem, &cx, At::SpringTarget).is_some());
    assert!(matches!(<LanguagePage as Focusable<InnerHost>>::neighbour(&page,
        FocusKey { entry: key.entry, elem: lang(Preference::PtBr) }, Dir::Down, &cx), Step::Move(next) if next == key));
    let mut out = Vec::new();
    let mut present = Present::new();
    let mut fx = Effects::new(&mut out, MachineId::Instance(InstanceId(0)), &mut present);
    page.step(&ScreenEvent::Input(InputEvent { at: Tick::default(), source: Source::Sdl,
        kind: InputKind::Key { key: Key::Right, sym: 0, wcode: 0, edge: Edge::Down, at_edge: true } }), &cx, &mut fx);
    assert!(out.iter().any(|effect| matches!(effect.fx, Fx::Nav(NavOp::Push(SettingsPage::Contribute)))));
    assert!(crate::ui::qr::QrCode::new(nj_platform::i18n::CONTRIBUTE_URL).is_ok());
}

#[test]
fn signed_out_settings_reaches_language_and_back_restores_it_after_contribution() {
    let _guard = nj_base::testlock::serial();
    let _session = scratch_session("language-back");
    let mut surface = RouteSurface::new(EntryId(0), InstanceId(0), Family::Settings, SettingsPage::Root, crate::catalog_fetch::HubsSnapshot::empty_for_test().view());
    step(&mut surface, ScreenEvent::Mount, None);
    step(&mut surface, ScreenEvent::Activate(root_key(RootId::Language)), None);
    assert_eq!(surface.inner.top().unwrap().arg, SettingsPage::Language);
    settle(&mut surface);
    let contribution = FocusKey { entry: EntryId(0), elem: contribute() };
    step(&mut surface, ScreenEvent::Activate(contribute()), Some(contribution));
    assert_eq!(surface.inner.top().unwrap().arg, SettingsPage::Contribute);
    settle(&mut surface);
    let effects = step(&mut surface, back_key(), None);
    assert_eq!(surface.inner.top().unwrap().arg, SettingsPage::Language);
    assert!(effects.iter().any(|effect| matches!(effect.fx,
        Fx::Deliver(_, Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
            focus: FocusTarget::Elem(key),
        }))) if key == contribution)), "Back restores the contribution row, not the initial language seat");
}

fn poll(page: &mut LanguagePage) -> (bool, Vec<Stamped<InnerHost>>) {
    let mut out = Vec::new();
    let mut present = Present::new();
    let mut fx = Effects::new(&mut out, MachineId::Instance(InstanceId(0)), &mut present);
    let landed = page.poll_save(&mut fx);
    (landed, out)
}

fn press(page: &mut LanguagePage, ev: ScreenEvent<InnerHost>, elem: u32) -> Vec<Stamped<InnerHost>> {
    let mut out = Vec::new();
    let mut present = Present::new();
    let mut fx = Effects::new(&mut out, MachineId::Instance(InstanceId(0)), &mut present);
    page.step(&ev, &cx(Some(FocusKey { entry: EntryId(0), elem })), &mut fx);
    out
}

fn restart_requested(effects: &[Stamped<InnerHost>]) -> bool {
    effects.iter().any(|e| matches!(e.fx, Fx::App(AppFx::Loop(super::super::registry::LoopReq::Restart))))
}

/// A language that differs from the running one and from `but`.
fn another_language(but: Preference) -> Preference {
    let running = nj_platform::i18n::current().preference();
    [Preference::Be, Preference::Es, Preference::Ru].into_iter().find(|p| *p != running && *p != but).unwrap()
}

/// A page whose saved pick (a language other than the running one) has just landed.
fn page_with_restart_offer() -> (LanguagePage, Vec<Stamped<InnerHost>>) {
    let mut page = LanguagePage::new(EntryId(0));
    let target = another_language(page.state.selected);
    let (_, reply) = save_request(activate(&mut page, lang(target)));
    assert!(!page.alert.is_open(), "queue admission is not a saved language");
    reply.send(true).unwrap();
    let (landed, effects) = poll(&mut page);
    assert!(landed);
    (page, effects)
}

#[test]
fn a_saved_language_change_offers_to_restart() {
    let _guard = nj_base::testlock::serial();
    let _saved = SavedLanguage::new(nj_platform::i18n::current().preference());
    let (page, effects) = page_with_restart_offer();
    assert!(page.alert.is_open(), "the receipt of a different language asks about restarting");
    assert!(page.state.restart_offered);
    assert!(effects.iter().any(|e| matches!(e.fx, Fx::Deliver(_, Delivery::Screen(ScreenEvent::Enter(
        Enter::Fresh { focus: FocusTarget::ContainerGroup(g) }))) if g == ALERT_GROUP)), "focus moves to the alert");
    assert!(!restart_requested(&effects), "the offer itself restarts nothing");
}

#[test]
fn saving_the_running_language_or_failing_offers_nothing() {
    let _guard = nj_base::testlock::serial();
    let running = nj_platform::i18n::current().preference();
    let _saved = SavedLanguage::new(another_language(running));
    let mut page = LanguagePage::new(EntryId(0));
    let (_, reply) = save_request(activate(&mut page, lang(running)));
    reply.send(true).unwrap();
    let (landed, effects) = poll(&mut page);
    assert!(landed && !page.alert.is_open() && effects.is_empty(), "back to the running language: nothing to restart for");
    let (_, reply) = save_request(activate(&mut page, lang(another_language(running))));
    reply.send(false).unwrap();
    let (landed, _) = poll(&mut page);
    assert!(landed && page.state.failed && !page.alert.is_open(), "an unsaved pick offers no restart");
}

#[test]
fn restart_now_requests_a_restart() {
    let _guard = nj_base::testlock::serial();
    let _saved = SavedLanguage::new(nj_platform::i18n::current().preference());
    let (mut page, _) = page_with_restart_offer();
    let effects = press(&mut page, ScreenEvent::PressCommit(nj_machine::machine::PressId(1)), super::super::registry::ALERT + 1);
    assert!(restart_requested(&effects));
    assert!(!page.alert.is_open() && !page.state.restart_offered);
}

#[test]
fn later_or_back_dismisses_without_restarting() {
    let _guard = nj_base::testlock::serial();
    let _saved = SavedLanguage::new(nj_platform::i18n::current().preference());
    for ev in [ScreenEvent::PressCommit(nj_machine::machine::PressId(1)), back_key()] {
        let (mut page, _) = page_with_restart_offer();
        let effects = press(&mut page, ev, super::super::registry::ALERT);
        assert!(!restart_requested(&effects));
        assert!(!page.alert.is_open() && !page.state.restart_offered);
        assert!(page.pending(), "the change still applies at the next start");
        assert!(effects.iter().any(|e| matches!(e.fx, Fx::Deliver(_, Delivery::Screen(ScreenEvent::Enter(
            Enter::Fresh { focus: FocusTarget::Elem(_) }))))), "focus returns to the list");
    }
}
