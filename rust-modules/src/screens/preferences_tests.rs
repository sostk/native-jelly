//! The field-list pages. The choice list's own transaction tests live beside it
//! (`preferences/picker_tests.rs`); this file also owns the fixtures both share.
use super::*;
use crate::jf::preferences::PreferenceRequest;
use crate::ui::screen::Enter;
use nj_machine::machine::{FocusRead, InputOwner, InstanceId, PressRead, Stamped, Tick};
use nj_machine::present::Present;
use crate::ui::fixture::FixtureMeasure;

pub(super) fn context(focus: u32) -> Cx<'static, InnerHost> {
    static MEASURE: FixtureMeasure = FixtureMeasure;
    Cx { views: crate::stores::browse::DirectoryView::empty_for_test(), tick: Tick::default(),
        measure: &MEASURE, press: PressRead::default(),
        focus: FocusRead { current: Some(FocusKey { entry: EntryId(0), elem: focus }), ..Default::default() },
        owner: InputOwner::Entry(EntryId(0)) }
}
/// Step `page` with `ev` and return what it emitted.
pub(super) fn drive<M: Machine<InnerHost, Ev = ScreenEvent<InnerHost>>>(page: &mut M, ev: ScreenEvent<InnerHost>, focus: u32) -> Vec<Stamped<InnerHost>> {
    let mut out = Vec::new(); let mut present = Present::new();
    page.step(&ev, &context(focus), &mut Effects::new(&mut out, MachineId::Instance(InstanceId(0)), &mut present));
    out
}
pub(super) fn tick() -> ScreenEvent<InnerHost> { ScreenEvent::Tick(Tick { ms: 16, dt_us: 16_000 }) }
pub(super) fn preference_commands(emitted: &[Stamped<InnerHost>]) -> usize {
    emitted.iter().filter(|e| matches!(&e.fx, Fx::App(AppFx::Preferences(_)))).count()
}
pub(super) fn popped(emitted: &[Stamped<InnerHost>]) -> bool {
    emitted.iter().any(|e| matches!(&e.fx, Fx::Nav(nj_machine::machine::NavOp::Pop)))
}
pub(super) fn pushed(emitted: &[Stamped<InnerHost>]) -> Vec<SettingsPage> {
    emitted.iter().filter_map(|e| match &e.fx { Fx::Nav(nj_machine::machine::NavOp::Push(p)) => Some(*p), _ => None }).collect()
}

/// A live Jellyfin sign-in with a synthetic (request, snapshot) pair, restoring the previous
/// sign-in on drop. The caller holds `testlock::serial()`. `generation` is part of the user id, so
/// [`Account::go_stale`] can move the sign-in on.
pub(super) struct Account {
    pub request: PreferenceRequest,
    pub snapshot: PreferenceSnapshot,
    user_id: String,
    /// The sign-ins this account made, newest last; each restores the one before it when dropped.
    sign_ins: std::cell::RefCell<Vec<crate::jf::preferences::LiveSignInForTest>>,
}
const ACCOUNT_SERVER: &str = "http://10.0.0.2:8096";
impl Account {
    pub fn new(user: &str, generation: u32, prefs: AudioPreferences) -> Self {
        let user_id = format!("{user}-{generation}");
        let signed_in = crate::jf::preferences::LiveSignInForTest::new(ACCOUNT_SERVER, &user_id);
        let (request, snapshot) = PreferenceRequest::fixture_for_test(ACCOUNT_SERVER, &user_id, prefs);
        Self { request, snapshot, user_id, sign_ins: std::cell::RefCell::new(vec![signed_in]) }
    }
    /// A fresh receipt body for the same identity, carrying `prefs`.
    pub fn reply(&self, prefs: AudioPreferences) -> AccountPreferenceReply {
        let (request, snapshot) = PreferenceRequest::fixture_for_test(ACCOUNT_SERVER, &self.user_id, prefs);
        AccountPreferenceReply { request: Some(request), outcome: Ok(snapshot) }
    }
    /// Another user signs in: every request captured before is now stale.
    pub fn go_stale(&self) {
        let next = crate::jf::preferences::LiveSignInForTest::new(ACCOUNT_SERVER, &format!("{}-next", self.user_id));
        self.sign_ins.borrow_mut().push(next);
    }
}
impl Drop for Account {
    /// Newest first, so the sign-in before this account is the one left live.
    fn drop(&mut self) {
        while self.sign_ins.borrow_mut().pop().is_some() {}
    }
}
/// An Audio & Subtitles field list that has loaded `account`'s snapshot (and published it).
pub(super) fn loaded_audio_page(account: &Account) -> PreferencesPage {
    let mut page = PreferencesPage::new(EntryId(0), Kind::AudioSubtitles);
    page.txn.request = Some(account.request.clone());
    page.txn.snapshot = Some(account.snapshot.clone());
    page.txn.publish();
    page.rebuild(None);
    page
}

#[test]
fn account_constructor_is_inert_and_first_enter_emits_one_load_effect() {
    let _serial = nj_base::testlock::serial();
    let mut page = PreferencesPage::new(EntryId(0), Kind::AudioSubtitles);
    assert!(page.txn.pending.is_none());
    assert!(page.txn.request.is_none());
    assert!(page.state.io.status.is_empty());
    let mut emitted = drive(&mut page, ScreenEvent::Enter(Enter::Fresh { focus: FocusTarget::ContainerGroup(GroupId(0)) }), 0);
    emitted.extend(drive(&mut page, tick(), 0));
    assert!(page.state.io.busy);
    assert!(page.txn.request.is_none(), "the screen never captures live credentials");
    assert_eq!(emitted.iter().filter(|event| matches!(&event.fx,
        Fx::App(AppFx::Preferences(PreferenceCmd::Load { .. })))).count(), 1);
}

#[test]
fn both_language_pickers_offer_the_servers_languages_and_an_empty_preference() {
    let prefs = AudioPreferences { cultures: std::sync::Arc::new(vec![
        crate::jf::preferences::Culture { code: "eng".into(), name: "English".into() },
        crate::jf::preferences::Culture { code: "fre".into(), name: "French".into() },
    ]), ..Default::default() };
    for field in [PickerKind::AudioLanguage, PickerKind::SubtitleLanguage] {
        let options = field_options(field, Quality::Original, DirectPlayMode::Auto, Some(&prefs));
        assert_eq!(options, vec![
            (nj_platform::i18n::msg::settings_audio_no_preference().to_string(), Value::Language(String::new())),
            ("English".to_string(), Value::Language("eng".into())),
            ("French".to_string(), Value::Language("fre".into())),
        ]);
    }
}

/// The server's languages follow "No preference" in the UI language's name order, the order the
/// subtitle download languages use, whatever order the server listed them in.
#[test]
fn language_pickers_list_the_servers_languages_in_name_order() {
    let culture = |code: &str, name: &str| crate::jf::preferences::Culture { code: code.into(), name: name.into() };
    let prefs = AudioPreferences { cultures: std::sync::Arc::new(vec![
        culture("zul", "Zulu"), culture("ewe", "Éwé"), culture("eng", "English"),
    ]), ..Default::default() };
    let options = field_options(PickerKind::AudioLanguage, Quality::Original, DirectPlayMode::Auto, Some(&prefs));
    let names: Vec<&str> = options.iter().skip(1).map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["English", "Éwé", "Zulu"]);
}

/// A stored code the server no longer lists still shows, so the checked row is never missing.
#[test]
fn a_stored_language_the_server_does_not_list_is_still_offered() {
    let prefs = AudioPreferences { audio_language: Some("tlh".into()), ..Default::default() };
    let options = field_options(PickerKind::AudioLanguage, Quality::Original, DirectPlayMode::Auto, Some(&prefs));
    assert_eq!(options.last().unwrap().1, Value::Language("tlh".into()));
}

/// Every field row is a `Nav` item onto its own picker page — the list pushes through the family's
/// one activation path and keeps no submenu of its own.
#[test]
fn every_field_row_pushes_its_picker_and_nothing_else() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("pref-field-rows-push");
    let account = Account::new("pref-field-rows", 11, AudioPreferences::default());
    let mut playback = PreferencesPage::new(EntryId(0), Kind::Playback);
    let mut audio = loaded_audio_page(&account);
    for (page, fields) in [
        (&mut playback, vec![PickerKind::Quality, PickerKind::DirectPlay, PickerKind::SubtitleSize, PickerKind::SubtitlePosition, PickerKind::SubtitleFont, PickerKind::PlayerTitle, PickerKind::NextEpisode, PickerKind::StillWatching, PickerKind::SkipInterval]),
        (&mut audio, vec![PickerKind::AudioLanguage, PickerKind::SubtitleMode, PickerKind::SubtitleLanguage, PickerKind::DefaultAudioTrack]),
    ] {
        for field in fields {
            let key = RowId::Field(field).key().0;
            let emitted = drive(page, ScreenEvent::Activate(key), key);
            assert_eq!(pushed(&emitted), vec![SettingsPage::Picker(field)], "{field:?}");
            assert_eq!(preference_commands(&emitted), 0);
        }
    }
}

/// After a picker's durable write the list's own rows show the new value: the picker publishes the
/// confirmed snapshot and the list adopts it when it is returned to.
#[test]
fn the_field_list_shows_the_value_a_picker_committed_after_the_pop() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("pref-parent-refresh");
    let account = Account::new("pref-parent-refresh", 12, AudioPreferences { subtitle_mode: crate::jf::preferences::SubtitleMode::None, ..Default::default() });
    let mut parent = loaded_audio_page(&account);
    let mode_row = parent.form.index_of(&RowId::Field(PickerKind::SubtitleMode)).unwrap();
    assert_eq!(parent.state.values[mode_row], nj_platform::i18n::msg::settings_audio_manual());
    let mut picker = PickerPage::new(EntryId(0), PickerKind::SubtitleMode);
    let emitted = drive(&mut picker, ScreenEvent::Activate(2), 2);
    let Some(Fx::App(AppFx::Preferences(PreferenceCmd::Save { reply, .. }))) = emitted.into_iter().map(|e| e.fx).find(|f| matches!(f, Fx::App(AppFx::Preferences(_)))) else {
        panic!("choosing Always must save");
    };
    reply.send(account.reply(AudioPreferences { subtitle_mode: crate::jf::preferences::SubtitleMode::Always, ..Default::default() })).unwrap();
    assert!(popped(&drive(&mut picker, tick(), 2)), "the durable receipt pops the picker");
    // The page beneath is re-entered by the pop.
    drive(&mut parent, ScreenEvent::Enter(Enter::Fresh { focus: FocusTarget::FirstInGroup(GroupId(0)) }), 0);
    assert_eq!(parent.state.values[mode_row], nj_platform::i18n::msg::settings_audio_always(),
        "the list's readout is the committed value, with no reload");
}

/// The local fields have no snapshot to publish: the list re-reads the session values on its tick.
#[test]
fn the_field_list_rereads_a_local_value_a_picker_committed() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("pref-parent-local");
    let previous = crate::route::quality();
    crate::route::restore_quality(Quality::Original);
    let mut parent = PreferencesPage::new(EntryId(0), Kind::Playback);
    let before = parent.state.values[0].clone();
    crate::route::restore_quality(Quality::P480);
    drive(&mut parent, tick(), 0);
    assert_ne!(parent.state.values[0], before);
    assert_eq!(parent.state.values[0], Quality::P480.label());
    crate::route::restore_quality(previous);
}

/// A Size/Position pick made anywhere (the player's Style pages publish the live value before
/// their write lands) shows in the list's cached read-outs on its next tick.
#[test]
fn the_field_list_rereads_a_subtitle_look_picked_elsewhere() {
    let _serial = nj_base::testlock::serial();
    let _session = crate::catalog::session::TempSession::new("pref-parent-look");
    let (size, position) = (crate::route::subtitle_size(), crate::route::subtitle_position());
    crate::route::restore_subtitle_size(crate::route::SubtitleSize::Medium);
    crate::route::restore_subtitle_position(crate::route::SubtitlePosition::Low);
    let mut parent = PreferencesPage::new(EntryId(0), Kind::Playback);
    let size_row = parent.form.index_of(&RowId::Field(PickerKind::SubtitleSize)).unwrap();
    let position_row = parent.form.index_of(&RowId::Field(PickerKind::SubtitlePosition)).unwrap();
    assert_eq!(parent.state.values[size_row], nj_platform::i18n::msg::settings_playback_subtitle_size_medium());

    crate::route::restore_subtitle_size(crate::route::SubtitleSize::Large);
    crate::route::restore_subtitle_position(crate::route::SubtitlePosition::High);
    drive(&mut parent, tick(), 0);
    assert_eq!(parent.state.values[size_row], nj_platform::i18n::msg::settings_playback_subtitle_size_large());
    assert_eq!(parent.state.values[position_row], nj_platform::i18n::msg::settings_playback_subtitle_position_high());
    crate::route::restore_subtitle_size(size);
    crate::route::restore_subtitle_position(position);
}

/// Every field belongs to exactly the page whose list shows it: the Audio & Subtitles page lists
/// its four account fields and nothing else, the Playback page the six local ones, so a picker's
/// `kind()` (its crumb, its copy, whether it loads the Jellyfin user preferences) can never disagree with the
/// list that opened it.
#[test]
fn every_field_reports_the_page_whose_list_shows_it() {
    let prefs = AudioPreferences::default();
    for kind in [Kind::Playback, Kind::AudioSubtitles, Kind::AdvancedAudio] {
        let inputs = FieldListInputs { kind, quality: Quality::Original, direct_play: DirectPlayMode::Auto,
            prefs: Some(&prefs), busy: false, show_retry: false, hbr_row: true, hbr_installed: false };
        for &field in fields_of(&inputs) {
            assert_eq!(field.kind(), kind, "{field:?} is listed by {kind:?}");
        }
    }
    let audio = FieldListInputs { kind: Kind::AudioSubtitles, quality: Quality::Original, direct_play: DirectPlayMode::Auto,
        prefs: Some(&prefs), busy: false, show_retry: false, hbr_row: true, hbr_installed: false };
    assert_eq!(fields_of(&audio), &[PickerKind::AudioLanguage, PickerKind::SubtitleMode, PickerKind::SubtitleLanguage, PickerKind::DefaultAudioTrack]);
}

/// The breadcrumb names the page Back returns to, so Audio output's is Video & playback.
#[test]
fn the_breadcrumb_names_the_page_back_returns_to() {
    let _serial = nj_base::testlock::serial();
    let root = nj_platform::i18n::msg::settings_title();
    for (kind, parent) in [(Kind::Playback, root), (Kind::AudioSubtitles, root), (Kind::AdvancedAudio, Kind::Playback.title())] {
        let page = PreferencesPage::new(EntryId(0), kind);
        assert_eq!(page.view().header.crumb, Some(parent), "{kind:?}, over the title");
        assert_eq!(page.crumb(&context(0)).as_deref(), Some(parent), "{kind:?}");
    }
}

/// The HBR Plugin row is offered only where LG's liblxa is (`hbr_row`), last on Audio output;
/// without it the list is exactly what it was.
#[test]
fn the_hbr_row_shows_only_when_offered() {
    let playback = |hbr_row| FieldListInputs { kind: Kind::AdvancedAudio, quality: Quality::Original, direct_play: DirectPlayMode::Auto,
        prefs: None, busy: false, show_retry: false, hbr_row, hbr_installed: false };
    assert_eq!(fields_of(&playback(true)).last(), Some(&PickerKind::HbrSupport));
    assert!(!fields_of(&playback(false)).contains(&PickerKind::HbrSupport));
    assert_eq!(fields_of(&playback(true)).len(), fields_of(&playback(false)).len() + 1);
}

/// The HBR Plugin page offers Install and Do not install, whatever is installed; the checked one is
/// the current state.
#[test]
fn hbr_options_are_install_and_do_not_install() {
    use nj_platform::i18n::msg;
    assert_eq!(hbr_options(), vec![(msg::settings_audio_hbr_option_install().to_string(), Value::HbrSupport(true)),
        (msg::settings_audio_hbr_option_skip().to_string(), Value::HbrSupport(false))]);
}

#[test]
fn an_hbr_failure_says_why() {
    use crate::player::hbr_support::HbrError;
    use nj_platform::i18n::msg;
    assert_eq!(hbr_failure(&HbrError::NoRoot), msg::settings_playback_hbr_support_no_root());
    assert_eq!(hbr_failure(&HbrError::Download), msg::settings_playback_hbr_support_download_failed());
    assert!(hbr_failure(&HbrError::Refused("kernel 5.4".into())).contains("kernel 5.4"));
}

#[test]
fn the_subtitle_font_picker_offers_inter_then_the_servers_files_and_keeps_an_absent_choice() {
    let _g = nj_base::testlock::serial();
    let values = |choice: &str| -> Vec<String> {
        crate::player::sub_font::options(choice).into_iter().map(|(label, file)| format!("{label}={file}")).collect()
    };
    let inter = format!("{}=", nj_platform::i18n::msg::settings_playback_subtitle_font_default());
    crate::player::sub_font::set_list(&[]);
    assert_eq!(values(""), [inter.clone()]);
    crate::player::sub_font::set_list(&["Noto.Sans.woff2"]);
    assert_eq!(values("gone.ttf"), [inter, "Noto.Sans=Noto.Sans.woff2".into(), "gone=gone.ttf".into()]);
    crate::player::sub_font::set_list(&[]);
}

/// Before the set has answered, the eARC rates panel says nothing about a receiver: no reading is no
/// answer, not "no receiver". A known output that is not a receiver says the setting has no effect.
#[test]
fn an_unknown_sound_output_is_not_read_as_no_receiver() {
    use nj_platform::i18n::msg;
    // Serial: another test publishes a reading.
    let _serial = nj_base::testlock::serial();
    assert!(!nj_platform::devcaps::sound_output::latest().is_known(), "no reading in a host test");
    let none = msg::settings_audio_earc_no_receiver();
    assert!(!field_panel(PickerKind::EarcRates).body.contains(none));
    assert!(!option_panel(PickerKind::EarcRates, "48 kHz", &Value::EarcRate(48_000)).body.contains(none));
    let link = nj_platform::devcaps::sound_output::Link::default();
    assert_eq!(receiver_pcm_text(false, &link).as_deref(), Some(none), "a known output that is not a receiver");
    let arc = msg::settings_audio_earc_plain_arc();
    assert_eq!(receiver_pcm_text(true, &link), None, "a receiver whose link is not read yet: no line, not plain ARC");
    let plain = nj_platform::devcaps::sound_output::Link { earc: Some(false), ..Default::default() };
    assert_eq!(receiver_pcm_text(true, &plain).as_deref(), Some(arc));
}

/// An eARC receiver whose answer names no PCM format: the panel says so, and no rates.
#[test]
fn a_receiver_that_names_no_pcm_format_is_not_given_one() {
    use nj_platform::devcaps::sound_output::{Link, Sad};
    use nj_platform::i18n::msg;
    let link = |sads| Link { earc: Some(true), sads, ..Default::default() };
    let sad = |format: &str, channels, rates| Sad { format: format.into(), channels, rates };
    for sads in [vec![], vec![sad("DTS", 6, 0x04)]] {
        assert_eq!(receiver_pcm_text(true, &link(sads)).as_deref(), Some(msg::settings_audio_earc_receiver_unknown()));
    }
    assert_eq!(receiver_pcm_text(true, &link(vec![sad("PCM", 2, 0x04)])), Some(msg::settings_audio_earc_receiver(2, "48")));
}

/// The key hints are the panel's own line, not appended to its text.
#[test]
fn the_key_hints_are_their_own_line() {
    use nj_platform::i18n::msg;
    let rate = option_panel(PickerKind::EarcRates, "48 kHz", &Value::EarcRate(48_000));
    assert_eq!(rate.keys, [msg::settings_audio_earc_key_tick(), msg::settings_audio_earc_key_back()],
        "two hints, each a whole line");
    assert!(rate.keys.iter().all(|k| !k.contains("  ") && !rate.body.contains(k.as_str())));
    assert!(!crate::player::es_carrier::hbr_available(), "no plugin in a host test");
    let install = option_panel(PickerKind::HbrSupport, "Install", &Value::HbrSupport(true));
    assert_eq!(install.keys, [msg::settings_audio_hbr_key_install()]);
    assert_eq!(install.body, msg::settings_audio_hbr_panel_install());
    let skip = option_panel(PickerKind::HbrSupport, "Do not install", &Value::HbrSupport(false));
    assert!(skip.keys.is_empty(), "nothing to remove");
    assert!(option_panel(PickerKind::AudioDts, "System", &Value::AudioRoute(nj_platform::devcaps::AudioRow::Dts,
        nj_platform::devcaps::AudioRoute::DecodeOnTv)).keys.is_empty());
}

/// Only Homebrew Channel's "not rooted" greys *Install* out; with no answer yet it can be tried, and
/// the panel says nothing of the condition.
#[test]
fn install_is_greyed_out_only_on_a_tv_known_not_to_be_rooted() {
    assert_eq!([Some(true), Some(false), None].map(|root| root_condition(false, root)), [Some(true), Some(false), None]);
    assert_eq!([Some(false), None].map(|root| root_condition(true, root)), [Some(true); 2], "installed: it was rooted");
    // A host test never asks Homebrew Channel.
    assert!(crate::player::hbr_support::root().is_none());
    assert!(option_unavailable(&Value::HbrSupport(true)).is_none());
    assert!(option_panel(PickerKind::HbrSupport, "Install", &Value::HbrSupport(true)).group.is_none());
}

/// The GStreamer bitstream option on the TrueHD, DTS and DTS-HD rows tells the user to set the
/// TV's Digital Sound Output to Pass Through, after what the route needs; PCM via GStreamer, which
/// the TV may mix, does not.
#[test]
fn the_gstreamer_bitstream_option_names_the_tvs_digital_sound_output() {
    use nj_platform::devcaps::{AudioRoute, AudioRow};
    use nj_platform::i18n::msg;
    for (field, row) in [(PickerKind::AudioTruehd, AudioRow::Truehd), (PickerKind::AudioDts, AudioRow::Dts), (PickerKind::AudioDtshd, AudioRow::Dtshd)] {
        let panel = option_panel(field, "GStreamer", &Value::AudioRoute(row, AudioRoute::GstPassthrough));
        assert_eq!(panel.body, format!("{}\n{}", msg::settings_audio_panel_gstreamer(), msg::settings_audio_panel_passthrough()), "{field:?}: a paragraph each");
        let pcm = option_panel(field, "PCM via GStreamer", &Value::AudioRoute(row, AudioRoute::GstLpcm));
        assert!(!pcm.body.contains(msg::settings_audio_panel_passthrough()), "{field:?}");
    }
}

/// No spinner and no empty frame where the check is already done; no rows until it is.
#[test]
fn audio_output_has_rows_only_once_the_tv_check_has_finished() {
    use nj_platform::devcaps::readiness;
    let _serial = nj_base::testlock::serial();
    let done = PreferencesPage::new(EntryId(0), Kind::AdvancedAudio);
    assert!(!done.checking() && done.form.table.n_rows() > 0);

    readiness::hold_for_test(true);
    let mut page = PreferencesPage::new(EntryId(0), Kind::AdvancedAudio);
    let other = PreferencesPage::new(EntryId(0), Kind::Playback);
    drive(&mut page, tick(), 0);
    let pending = (page.checking(), page.form.table.n_rows(), other.checking(), other.form.table.n_rows() > 0);
    readiness::hold_for_test(false);
    drive(&mut page, tick(), 0);
    assert_eq!(pending, (true, 0, false, true));
    assert!(!page.checking() && page.form.table.n_rows() > 0);
}
